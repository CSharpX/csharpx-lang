'use strict';

const { execFile } = require('node:child_process');
const { copyFile, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const execute = require('node:util').promisify(execFile);

function contains(root, file) {
    const relative = path.relative(root, file);
    return relative !== '..' && !relative.startsWith('..' + path.sep) && !path.isAbsolute(relative);
}

const keyOf = file => process.platform === 'win32' ? path.normalize(file).toLowerCase() : path.normalize(file);

// Referenced projects may return canonical paths (e.g. /private/var/...)
// while the open document uses a directory alias (e.g. /var/...).
async function canonicalKey(doc) {
    return doc.canonical ??= realpath(doc.file).then(keyOf, () => keyOf(doc.file));
}

// Search only inside the editor workspace. Standalone files search their own folder.
async function targetFor(file, root) {
    if (file.endsWith('.csxxproj')) return file;
    let dir = path.dirname(file);
    const limit = root && contains(root, file) ? root : dir;
    for (;;) {
        const entries = await readdir(dir, { withFileTypes: true });
        const manifests = entries.filter(e => e.isFile() && e.name.endsWith('.csxxproj'));
        if (manifests.length > 1) throw new Error('Multiple projects found. Open a specific .csxxproj file.');
        if (manifests.length === 1) return path.join(dir, manifests[0].name);
        if (!path.relative(dir, limit) || dir === path.dirname(dir)) return file;
        dir = path.dirname(dir);
    }
}

async function openDocumentFor(file, documents) {
    const direct = documents.get(file);
    if (direct) return direct;
    const key = keyOf(file);
    const canonical = await realpath(file).then(keyOf, () => key);
    for (const doc of documents.values()) {
        if (keyOf(path.basename(doc.file)) !== path.basename(key)) continue;
        const docKey = keyOf(doc.file);
        if (key === docKey || canonical === docKey) return doc;
        const docCanonical = await canonicalKey(doc);
        if (key === docCanonical || canonical === docCanonical) return doc;
    }
}

const ignoredDirs = new Set(['bin', 'obj', 'target', 'node_modules']);

// Discover all manifests and .csxx source files belonging to target and its
// transitive <ProjectReference> graph without crossing into unreferenced subprojects.
async function projectGraph(target, documents = new Map()) {
    if (!target.endsWith('.csxxproj')) {
        return { manifests: [], dirs: [path.dirname(target)], files: target.endsWith('.csxx') ? [target] : [] };
    }
    const queue = [path.resolve(target)];
    const seenManifests = new Set();
    const seenFiles = new Set();
    const manifests = [];
    const dirs = [];
    const files = [];

    async function addFile(full) {
        const key = await realpath(full).then(keyOf, () => keyOf(full));
        if (seenFiles.has(key)) return;
        seenFiles.add(key);
        files.push(full);
    }

    async function walk(current, isRoot) {
        const entries = await readdir(current, { withFileTypes: true }).catch(() => []);
        if (!isRoot && entries.some(e => e.isFile() && e.name.endsWith('.csxxproj'))) return;
        for (const entry of entries) {
            if (entry.isDirectory()) {
                if (entry.name.startsWith('.') || ignoredDirs.has(entry.name)) continue;
                await walk(path.join(current, entry.name), false);
            } else if (entry.isFile() && entry.name.endsWith('.csxx')) {
                await addFile(path.join(current, entry.name));
            }
        }
    }

    while (queue.length) {
        const manifest = queue.shift();
        const key = await realpath(manifest).then(keyOf, () => keyOf(manifest));
        if (seenManifests.has(key)) continue;
        seenManifests.add(key);
        manifests.push(manifest);
        const dir = path.dirname(manifest);
        dirs.push(dir);
        await walk(dir, true);
        for (const doc of documents.values()) {
            if (!doc.file.endsWith('.csxx') || !contains(dir, doc.file)) continue;
            const owner = await targetFor(doc.file, dir).catch(() => '');
            if (keyOf(owner) === keyOf(manifest)) await addFile(doc.file);
        }
        const open = await openDocumentFor(manifest, documents);
        const xml = open ? open.text : await readFile(manifest, 'utf8').catch(() => '');
        for (const match of xml.matchAll(/<ProjectReference\b[^>]*\bInclude\s*=\s*"([^"]+)"/gi)) {
            const rel = match[1].trim().replace(/[\\/]+/g, path.sep);
            if (rel) queue.push(path.resolve(dir, rel));
        }
    }
    return { manifests, dirs, files };
}

function commonBase(paths, initial) {
    let base = initial;
    for (const item of paths) {
        while (!contains(base, item) && base !== path.dirname(base)) base = path.dirname(base);
    }
    return base;
}

// Stage project manifests and sources (overlaying unsaved buffers) into an
// isolated temporary directory so live checks never mutate on-disk user files.
async function stageProject(target, revisions) {
    const rawTemp = await mkdtemp(path.join(os.tmpdir(), 'csxx-live-'));
    const tempDir = await realpath(rawTemp).catch(() => rawTemp);
    const graph = await projectGraph(target, revisions);
    const entries = target.endsWith('.csxxproj') ? [...graph.manifests, ...graph.files] : [target];
    const base = commonBase([target, ...graph.dirs, ...entries.map(f => path.dirname(f))], path.dirname(target));
    const shadowMap = new Map();

    for (const original of entries) {
        const rel = path.relative(base, original);
        const dest = path.join(tempDir, rel);
        if (!contains(tempDir, dest)) continue;
        await mkdir(path.dirname(dest), { recursive: true });
        const doc = await openDocumentFor(original, revisions);
        if (doc) {
            await writeFile(dest, doc.text, 'utf8');
            shadowMap.set(keyOf(dest), doc.file);
        } else {
            await copyFile(original, dest).catch(() => {});
            shadowMap.set(keyOf(dest), original);
        }
    }
    const shadowTarget = path.join(tempDir, path.relative(base, target));
    if (target.endsWith('.csxxproj') && !shadowMap.has(keyOf(shadowTarget))) {
        await mkdir(path.dirname(shadowTarget), { recursive: true });
        const doc = await openDocumentFor(target, revisions);
        if (doc) await writeFile(shadowTarget, doc.text, 'utf8');
        else await copyFile(target, shadowTarget).catch(() => {});
        shadowMap.set(keyOf(shadowTarget), doc?.file || target);
    }
    return { tempDir, rawTemp, base, shadowTarget, shadowMap };
}

async function resolveShadowPath(rawFile, staged) {
    const direct = staged.shadowMap.get(keyOf(rawFile));
    if (direct) return direct;
    const canonical = await realpath(rawFile).then(f => f, () => rawFile);
    const mapped = staged.shadowMap.get(keyOf(canonical));
    if (mapped) return mapped;
    for (const root of [staged.tempDir, staged.rawTemp]) {
        if (contains(root, canonical)) return path.join(staged.base, path.relative(root, canonical));
        if (contains(root, rawFile)) return path.join(staged.base, path.relative(root, rawFile));
    }
    return rawFile;
}

async function diagnostic(error, fallback, documents, liveContext) {
    const text = error.code === 'ENOENT'
        ? 'CSharpX compiler unavailable. Set the compiler path or put csxx on PATH.'
        : (error.stderr || error.message).replace(/^csxx-trace .*\r?\n/gm, '').trim().replace(/^csxx: /, '');
    const location = /^(.*\.csxx(?:proj)?):(\d+):(\d+):\s*(.*)/.exec(text);
    let file = location?.[1] || fallback;
    if (location && liveContext) file = await resolveShadowPath(file, liveContext);
    if (location && !documents.has(file)) {
        const open = await openDocumentFor(file, documents);
        if (open) file = open.file;
    }
    const line = Math.max(0, Number(location?.[2] || 1) - 1);
    const message = location?.[4] || text;
    const match = /^error (CSXX\d+): (.*)/.exec(message);
    let character = 0;
    let width = 1;
    if (location && (liveContext || contains(path.dirname(fallback), file) || documents.has(file))) {
        // Compiler columns count Unicode scalars. LSP and VS Code use UTF-16.
        let source;
        if (liveContext) {
            const doc = liveContext.revisions.get(file);
            if (liveContext.current.get(file) !== doc) return;
            source = doc ? doc.text : await readFile(file, 'utf8').catch(() => '');
        } else {
            source = await readFile(file, 'utf8').catch(() => '');
            const doc = documents.get(file);
            if (doc && source.replace(/^\uFEFF/, '') !== doc.text.replace(/^\uFEFF/, '')) return;
        }
        const chars = Array.from(source.replace(/^\uFEFF/, '').split(/\r?\n/)[line] || '');
        const column = Math.max(0, Number(location[3]) - 1);
        character = chars.slice(0, column).join('').length;
        width = chars[column]?.length || 0;
    }
    const range = { start: { line, character }, end: { line, character: character + width } };
    return { file, issue: { range, severity: 1, source: 'csxx', code: match?.[1], message: match?.[2] || message } };
}

class ProjectChecks {
    constructor(publish, documents = new Map()) {
        this.documents = documents;
        this.diagnostics = new Map();
        this.publish = (file, issues) => {
            const key = keyOf(file);
            if (issues.length) this.diagnostics.set(key, issues);
            else this.diagnostics.delete(key);
            publish(file, issues, documents.get(file)?.version);
        };
        this.open = new Map();
        this.jobs = new Map();
        this.timers = new Map();
        this.sequence = 0;
    }

    diagnosticsFor(file) {
        return file ? (this.diagnostics.get(keyOf(file)) || []) : [];
    }

    clearTimer(file) {
        const timer = this.timers.get(file);
        if (timer !== undefined) {
            clearTimeout(timer);
            this.timers.delete(file);
        }
    }

    schedule(file, root, compiler, delay = 300) {
        this.clearTimer(file);
        const timer = setTimeout(() => {
            this.timers.delete(file);
            this.check(file, root, compiler, true);
        }, delay);
        timer.unref?.();
        this.timers.set(file, timer);
    }

    changed(file) {
        this.clearTimer(file);
        // Supersede even a request still waiting for manifest discovery.
        const state = this.open.get(file);
        if (state?.failed) this.publish(file, []);
        if (state) this.open.set(file, { target: state.target, root: state.root, compiler: state.compiler });
        for (const [target, job] of this.jobs) {
            if (target !== state?.target && job.reported !== file) continue;
            job.controller.abort();
            if (job.reported) this.publish(job.reported, []);
            this.jobs.delete(target);
        }
    }

    refresh(removed) {
        // A watched rename, deletion or external save may affect references
        // across roots. Only restart checks previously enabled by the adapter.
        const previous = [...this.open];
        for (const [file] of previous) this.changed(file);
        for (const [file, state] of previous) {
            if (removed.some(folder => contains(folder, file))) {
                this.close(file);
                continue;
            }
            if (this.documents.get(file)?.dirty) continue;
            this.check(file, state.root, state.compiler);
        }
    }

    async check(file, root, compiler, live = false) {
        this.clearTimer(file);
        if (live && !this.documents.has(file)) return;
        const state = { target: this.open.get(file)?.target, root, compiler, id: ++this.sequence };
        this.open.set(file, state);
        let target;
        try {
            target = await targetFor(file, root);
        } catch (error) {
            const report = await diagnostic(error, file, this.documents);
            if (report && this.open.get(file) === state) {
                this.close(file);
                this.publish(file, [report.issue]);
                this.open.set(file, { failed: true, root, compiler });
            }
            return;
        }
        if (this.open.get(file) !== state) return;
        if (state.target && state.target !== target) {
            this.close(file);
            this.open.set(file, state);
        }
        state.target = target;

        const previous = this.jobs.get(target);
        // A later sibling save may have discovered this same target first.
        if (previous?.id > state.id) return;
        previous?.controller.abort();
        const job = { id: state.id, controller: new AbortController(), reported: previous?.reported };
        this.jobs.set(target, job);
        // Coalesce sibling discoveries from the same event loop turn before
        // starting a compiler process for each file in a restored workspace.
        await new Promise(setImmediate);
        if (this.jobs.get(target) !== job || this.open.get(file) !== state) return;
        const revisions = new Map(this.documents);
        let result;
        if (live) {
            let staged;
            try {
                staged = await stageProject(target, revisions);
                if (job.controller.signal.aborted || this.jobs.get(target) !== job) return;
                await execute(compiler, ['check', staged.shadowTarget], {
                    cwd: path.dirname(target),
                    timeout: 15000,
                    signal: job.controller.signal,
                    windowsHide: true
                });
            } catch (error) {
                if (job.controller.signal.aborted) return;
                if (staged) {
                    result = await diagnostic(error, target, revisions,
                        { ...staged, revisions, current: this.documents });
                }
                if (!result) return;
            } finally {
                if (staged) await rm(staged.rawTemp, { recursive: true, force: true }).catch(() => {});
            }
            if (this.jobs.get(target) !== job || this.open.get(file) !== state) return;
            if (this.documents.get(file) !== revisions.get(file)) return;
            if (result && this.documents.get(result.file) !== revisions.get(result.file)) return;
            if (job.reported && job.reported !== result?.file) this.publish(job.reported, []);
            job.reported = result?.file;
            if (result) this.publish(result.file, [result.issue]);
            return;
        }
        try {
            await execute(compiler, ['check', target], {
                cwd: path.dirname(target),
                timeout: 15000,
                signal: job.controller.signal,
                windowsHide: true
            });
        } catch (error) {
            if (job.controller.signal.aborted) return;
            result = await diagnostic(error, target, this.documents);
            if (!result) return;
        }
        if (this.jobs.get(target) !== job || this.open.get(file) !== state) return;
        if (result) {
            const doc = this.documents.get(result.file);
            if (doc?.dirty || revisions.get(result.file) !== doc) return;
        }
        if (job.reported && job.reported !== result?.file) this.publish(job.reported, []);
        job.reported = result?.file;
        if (result) this.publish(result.file, [result.issue]);
        else if (!previous?.reported) this.publish(file, []);
    }

    close(file) {
        this.clearTimer(file);
        this.diagnostics.delete(keyOf(file));
        const { target, failed } = this.open.get(file) || {};
        if (failed) this.publish(file, []);
        this.open.delete(file);
        if (target && [...this.open.values()].some(state => state.target === target)) return;
        const job = this.jobs.get(target);
        job?.controller.abort();
        if (job?.reported) this.publish(job.reported, []);
        this.jobs.delete(target);
    }

    dispose() {
        for (const timer of this.timers.values()) clearTimeout(timer);
        this.timers.clear();
        for (const job of this.jobs.values()) job.controller.abort();
        this.jobs.clear();
        this.open.clear();
        this.diagnostics.clear();
    }
}

module.exports = { contains, keyOf, canonicalKey, openDocumentFor, targetFor, projectGraph, ProjectChecks };
