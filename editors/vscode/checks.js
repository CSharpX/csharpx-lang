'use strict';

const { execFile } = require('node:child_process');
const { readFile, readdir, realpath } = require('node:fs/promises');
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

async function diagnostic(error, fallback, documents) {
    const text = error.code === 'ENOENT'
        ? 'CSharpX compiler unavailable. Set the compiler path or put csxx on PATH.'
        : (error.stderr || error.message).replace(/^csxx-trace .*\r?\n/gm, '').trim().replace(/^csxx: /, '');
    const location = /^(.*\.csxx(?:proj)?):(\d+):(\d+):\s*(.*)/.exec(text);
    let file = location?.[1] || fallback;
    if (location && !documents.has(file)) {
        const key = keyOf(file);
        for (const doc of documents.values()) {
            if (keyOf(path.basename(doc.file)) !== path.basename(key)) continue;
            if (key === keyOf(doc.file) || key === await canonicalKey(doc)) {
                file = doc.file;
                break;
            }
        }
    }
    const line = Math.max(0, Number(location?.[2] || 1) - 1);
    const message = location?.[4] || text;
    const match = /^error (CSXX\d+): (.*)/.exec(message);
    let character = 0;
    let width = 1;
    if (location && (contains(path.dirname(fallback), file) || documents.has(file))) {
        // Compiler columns count Unicode scalars. LSP and VS Code use UTF-16.
        const source = await readFile(file, 'utf8').catch(() => '');
        const doc = documents.get(file);
        if (doc && source.replace(/^\uFEFF/, '') !== doc.text.replace(/^\uFEFF/, '')) return;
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
        this.publish = (file, issues) => publish(file, issues, documents.get(file)?.version);
        this.open = new Map();
        this.jobs = new Map();
        this.sequence = 0;
    }

    changed(file) {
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

    async check(file, root, compiler) {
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
        for (const job of this.jobs.values()) job.controller.abort();
        this.jobs.clear();
        this.open.clear();
    }
}

module.exports = { contains, keyOf, canonicalKey, targetFor, ProjectChecks };
