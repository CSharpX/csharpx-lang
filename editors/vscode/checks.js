'use strict';

const { execFile } = require('node:child_process');
const { readFile, readdir } = require('node:fs/promises');
const path = require('node:path');
const execute = require('node:util').promisify(execFile);

function contains(root, file) {
    const relative = path.relative(root, file);
    return relative !== '..' && !relative.startsWith('..' + path.sep) && !path.isAbsolute(relative);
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

async function diagnostic(error, fallback) {
    const text = error.code === 'ENOENT'
        ? 'CSharpX compiler unavailable. Set the compiler path or put csxx on PATH.'
        : (error.stderr || error.message).trim().replace(/^csxx: /, '');
    const location = /^(.*\.csxx(?:proj)?):(\d+):(\d+):\s*(.*)/.exec(text);
    const file = location?.[1] || fallback;
    const line = Math.max(0, Number(location?.[2] || 1) - 1);
    const message = location?.[4] || text;
    const match = /^error (CSXX\d+): (.*)/.exec(message);
    let character = 0;
    let width = 1;
    if (location && contains(path.dirname(fallback), file)) {
        // Compiler columns count Unicode scalars. LSP and VS Code use UTF-16.
        const source = await readFile(file, 'utf8').catch(() => '');
        const chars = Array.from(source.replace(/^\uFEFF/, '').split(/\r?\n/)[line] || '');
        const column = Math.max(0, Number(location[3]) - 1);
        character = chars.slice(0, column).join('').length;
        width = chars[column]?.length || 0;
    }
    const range = { start: { line, character }, end: { line, character: character + width } };
    return { file, issue: { range, severity: 1, source: 'csxx', code: match?.[1], message: match?.[2] || message } };
}

class ProjectChecks {
    constructor(publish) {
        this.publish = publish;
        this.open = new Map();
        this.jobs = new Map();
    }

    async check(file, root, compiler) {
        const state = { target: this.open.get(file)?.target };
        this.open.set(file, state);
        let target;
        try {
            target = await targetFor(file, root);
        } catch (error) {
            if (this.open.get(file) === state) {
                this.close(file);
                this.publish(file, [(await diagnostic(error, file)).issue]);
                this.open.set(file, { failed: true });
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
        previous?.controller.abort();
        const job = { controller: new AbortController(), reported: previous?.reported };
        this.jobs.set(target, job);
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
            result = await diagnostic(error, target);
        }
        if (this.jobs.get(target) !== job) return;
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

module.exports = { contains, targetFor, ProjectChecks };
