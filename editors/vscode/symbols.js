'use strict';

const path = require('node:path');
const { readFile, readdir } = require('node:fs/promises');
const execute = require('node:util').promisify(require('node:child_process').execFile);
const { targetFor, keyOf, canonicalKey, contains } = require('./checks');
const { maskSource } = require('./lexical');

const standardImplicitUsings = [
    'System', 'System.Collections.Generic', 'System.IO', 'System.Linq',
    'System.Net.Http', 'System.Threading', 'System.Threading.Tasks'
];
const globalUsingPattern = /\bglobal\s+using\s+([@\p{L}_][\p{L}\p{N}_@.]*)\s*;/gu;

async function collectProjectImports(target, documents) {
    if (!target.endsWith('.csxxproj')) return [];
    const imports = new Set();
    const targetKey = keyOf(target);
    let xml;
    for (const doc of documents.values()) {
        if (keyOf(doc.file) === targetKey) { xml = doc.text; break; }
    }
    if (xml === undefined) xml = await readFile(target, 'utf8').catch(() => '');
    if (/<ImplicitUsings>\s*(?:enable|true)\s*<\/ImplicitUsings>/i.test(xml)) {
        for (const ns of standardImplicitUsings) imports.add(ns);
    }
    const projectDir = path.dirname(target);
    const seen = new Set();
    for (const doc of documents.values()) {
        if (!doc.file.endsWith('.csxx') || !contains(projectDir, doc.file)) continue;
        seen.add(keyOf(doc.file));
        const masked = maskSource(doc.text);
        if (masked) for (const m of masked.matchAll(globalUsingPattern)) imports.add(m[1]);
    }
    const entries = await readdir(projectDir, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
        if (!entry.isFile() || !entry.name.endsWith('.csxx')) continue;
        const full = path.join(projectDir, entry.name);
        if (seen.has(keyOf(full))) continue;
        const text = await readFile(full, 'utf8').catch(() => '');
        const masked = maskSource(text);
        if (masked) for (const m of masked.matchAll(globalUsingPattern)) imports.add(m[1]);
    }
    return [...imports];
}

async function query(target, compiler, signal) {
    const { stdout } = await execute(compiler, ['symbols', target], {
        cwd: path.dirname(target), windowsHide: true, timeout: 5000,
        maxBuffer: 8 * 1024 * 1024, signal
    });
    const rows = JSON.parse(stdout);
    return rows.filter(row => ['class', 'interface', 'struct', 'enum', 'delegate', 'field', 'property', 'method', 'constructor'].includes(row.kind)
        && path.isAbsolute(row.file) && row.file.endsWith('.csxx')
        && typeof row.name === 'string' && typeof row.namespace === 'string'
        && typeof row.type === 'string' && Array.isArray(row.typeParams) && Array.isArray(row.params));
}

function cached(map, key, create) {
    const now = Date.now();
    const prior = map.get(key);
    if (prior?.expires > now) return prior.value;
    for (const [name, entry] of map) if (entry.expires <= now) map.delete(name);
    if (map.size >= 64) map.delete(map.keys().next().value);
    const value = create();
    map.set(key, { expires: now + 5000, value });
    return value;
}

// Share one compiler query per project, including concurrent reads. Keep one
// filtered view per query so opening many files does not multiply project size.
class ProjectSymbols {
    constructor() {
        this.targets = new Map();
        this.cache = new Map();
        this.controller = new AbortController();
    }

    async read(file, root, compiler, documents = new Map(), token) {
        const { signal } = this.controller;
        try {
            const target = await cached(this.targets, JSON.stringify([file, root]), () => targetFor(file, root));
            if (signal.aborted || token?.isCancellationRequested) return [];
            const entry = await cached(this.cache, JSON.stringify([target, compiler]), async () => {
                const rows = await query(target, compiler, signal);
                return { rows, files: new Set(rows.map(row => keyOf(row.file))) };
            });
            if (signal.aborted || token?.isCancellationRequested) return [];
            let active = keyOf(file);
            if (!entry.files.has(active) && documents.has(file)) active = await canonicalKey(documents.get(file));
            const overlays = new Map();
            for (const doc of documents.values()) {
                if (!doc.dirty || doc.file === file) continue;
                // The compiler decides which files belong to this project.
                let key = keyOf(doc.file);
                if (!entry.files.has(key)) key = await canonicalKey(doc);
                if (key !== active && entry.files.has(key)) overlays.set(key, doc.declarations());
            }
            const implicitImports = await collectProjectImports(target, documents);
            const implicitKey = implicitImports.join(',');
            const view = entry.view;
            if (view?.active === active && view.implicitKey === implicitKey && view.overlays.size === overlays.size &&
                [...overlays].every(([key, rows]) => view.overlays.get(key) === rows)) return view.rows;
            const rows = entry.rows.filter(row => {
                const key = keyOf(row.file);
                return key !== active && !overlays.has(key);
            });
            for (const declarations of overlays.values()) rows.push(...declarations);
            if (implicitImports.length) rows.implicitImports = implicitImports;
            entry.view = { active, implicitKey, overlays, rows };
            return rows;
        } catch {
            // Missing compiler, unsupported command, or incomplete manifest.
            return [];
        }
    }

    dispose() {
        this.controller.abort();
        this.controller = new AbortController();
        this.targets.clear();
        this.cache.clear();
    }
}

async function location(symbol, source, file, documents) {
    if (!symbol) return null;
    let line, character, declaration;
    if (symbol.offset !== undefined) {
        if (symbol.file) {
            file = symbol.file;
            source = documents?.get(file)?.text;
            if (source === undefined) return null;
        }
        const prefix = source.slice(0, symbol.offset);
        line = prefix.split('\n').length - 1;
        character = prefix.length - prefix.lastIndexOf('\n') - 1;
        declaration = source.slice(symbol.offset);
    } else {
        file = symbol.file;
        line = symbol.line - 1;
        const text = await readFile(file, 'utf8').catch(() => '');
        const row = text.split(/\r?\n/)[line];
        if (!row) return null;
        // Symbol columns include the UTF-8 BOM. Editor positions omit it.
        const bytes = Buffer.from(row);
        const prefix = bytes.subarray(0, symbol.column - 1).toString();
        character = (line === 0 ? prefix.replace(/^\uFEFF/, '') : prefix).length;
        declaration = bytes.subarray(symbol.column - 1).toString();
    }
    const start = { line, character };
    // Generated record methods point at the record name. Select only
    // that identifier even when the method name is much longer.
    const generated = symbol.kind === 'method' && symbol.owner && declaration.startsWith(symbol.owner)
        && !/^[\p{L}\p{N}_]/u.test(declaration.slice(symbol.owner.length));
    const end = { line, character: character + (generated ? symbol.owner : symbol.name).length };
    return { file, range: { start, end } };
}

module.exports = { ProjectSymbols, location };
