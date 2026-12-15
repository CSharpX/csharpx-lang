'use strict';

const path = require('node:path');
const { readFile } = require('node:fs/promises');
const execute = require('node:util').promisify(require('node:child_process').execFile);
const { targetFor } = require('./checks');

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

// Read project membership and ProjectReference edges from the compiler. Share
// in-flight requests while typing. Expiry picks up edits made outside the editor.
class ProjectSymbols {
    constructor() {
        this.cache = new Map();
        this.controller = new AbortController();
    }

    async read(file, root, compiler) {
        const { signal } = this.controller;
        try {
            const target = await targetFor(file, root);
            if (signal.aborted) return [];
            let entry = this.cache.get(target);
            if (!entry || entry.compiler !== compiler || entry.expires < Date.now()) {
                entry = { compiler, expires: Date.now() + 5000, rows: query(target, compiler, signal) };
                this.cache.set(target, entry);
            }
            const rows = await entry.rows;
            // Unsaved declarations in this document are authoritative.
            return rows.filter(row => path.relative(file, row.file) !== '');
        } catch {
            // Missing compiler, unsupported command, or incomplete manifest.
            return [];
        }
    }

    dispose() {
        this.controller.abort();
        this.controller = new AbortController();
        this.cache.clear();
    }
}

async function location(symbol, source, file) {
    if (!symbol) return null;
    let line, character;
    if (symbol.offset !== undefined) {
        const prefix = source.slice(0, symbol.offset);
        line = prefix.split('\n').length - 1;
        character = prefix.length - prefix.lastIndexOf('\n') - 1;
    } else {
        file = symbol.file;
        line = symbol.line - 1;
        const text = await readFile(file, 'utf8').catch(() => '');
        const row = text.split(/\r?\n/)[line];
        if (!row) return null;
        // Symbol columns include the UTF-8 BOM. Editor positions omit it.
        const prefix = Buffer.from(row).subarray(0, symbol.column - 1).toString();
        character = (line === 0 ? prefix.replace(/^\uFEFF/, '') : prefix).length;
    }
    const start = { line, character };
    const end = { line, character: character + symbol.name.length };
    return { file, range: { start, end } };
}

module.exports = { ProjectSymbols, location };
