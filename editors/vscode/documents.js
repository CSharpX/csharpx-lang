'use strict';

const { scan } = require('./lexical');
const { complete, definition, hover, signatureHelp } = require('./completion');
const { ProjectSymbols, location } = require('./symbols');
const { ProjectChecks, contains } = require('./checks');
const { findReferences, prepareRename, renameSymbol } = require('./references');
const { semanticTokens } = require('./semantic');
const { inlayHints } = require('./inlay');
const { codeActions } = require('./actions');
const local = Object.freeze([]);

// One text revision owns line starts and the most recent lexical scan. All
// positions are JS string offsets (UTF-16), including edits after surrogate pairs.
class Snapshot {
    constructor(file, text, version, dirty = false) {
        this.file = file;
        this.text = text;
        this.version = version;
        this.dirty = dirty;
    }

    lineStarts() {
        if (!this.starts) {
            this.starts = [0];
            for (const match of this.text.matchAll(/\r\n?|\n/g)) {
                this.starts.push(match.index + match[0].length);
            }
        }
        return this.starts;
    }

    offsetAt({ line, character }) {
        if (!Number.isInteger(line) || !Number.isInteger(character) || line < 0 || character < 0) return;
        const starts = this.lineStarts();
        const start = starts[line];
        if (start === undefined) return;
        let end = starts[line + 1] ?? this.text.length;
        while (end > start && /[\r\n]/.test(this.text[end - 1])) --end;
        return Math.min(start + character, end);
    }

    positionAt(offset) {
        const starts = this.lineStarts();
        const clamped = Math.max(0, Math.min(offset, this.text.length));
        let low = 0, high = starts.length - 1;
        while (low < high) {
            const mid = (low + high + 1) >> 1;
            if (starts[mid] <= clamped) low = mid;
            else high = mid - 1;
        }
        let end = starts[low + 1] ?? this.text.length;
        while (end > starts[low] && /[\r\n]/.test(this.text[end - 1])) --end;
        return { line: low, character: Math.min(clamped, end) - starts[low] };
    }

    edit(version, changes) {
        if (version <= this.version) return this;
        // Each LSP range addresses the result of the preceding edit.
        let current = this;
        for (const { text, range } of changes) {
            let next = text;
            if (range) {
                const start = current.offsetAt(range.start);
                const end = current.offsetAt(range.end);
                if (start === undefined || end === undefined || start > end) return this;
                next = current.text.slice(0, start) + text + current.text.slice(end);
            }
            current = new Snapshot(this.file, next, version, true);
        }
        return current;
    }

    scanAt(offset, allowLiteral) {
        if (!this.last || this.last.offset !== offset || this.last.allowLiteral !== allowLiteral) {
            this.last = { offset, allowLiteral, buffer: scan(this.text, offset, allowLiteral) };
        }
        const { buffer } = this.last;
        // Overload inference writes the resolved types into local symbols.
        // Inference for one project revision must never mutate the next one.
        return buffer && { ...buffer, locals: buffer.locals.map(local => ({ ...local })) };
    }

    declarations() {
        // Ignore the cursor position when scanning an unsaved sibling file.
        return this.rows ??= scan(this.text, -1).rows.map(row => ({ ...row, file: this.file }));
    }
}

// Both adapters share the same lifetime rules. Check the generation again
// after reading a definition since the destination can change during disk I/O.
class Editor {
    constructor(publish) {
        this.documents = new Map();
        this.symbols = new ProjectSymbols();
        this.checks = new ProjectChecks(publish, this.documents);
        this.generation = 0;
    }

    update(doc) {
        this.documents.set(doc.file, doc);
        ++this.generation;
        this.checks.changed(doc.file);
    }

    close(file) {
        this.documents.delete(file);
        ++this.generation;
        this.checks.close(file);
    }

    invalidate() {
        ++this.generation;
        this.symbols.dispose();
    }

    renamed(paths) {
        const removed = paths.filter(path => /\.csxx(proj)?$/.test(path) ||
            [...this.documents.keys()].some(file => contains(path, file)));
        if (removed.length) this.watched(removed.map(file => ({ file, type: 3 })));
    }

    // FileChangeType uses 1 for creation, 2 for a change and 3 for deletion.
    watched(changes) {
        this.invalidate();
        // The adapter checks open buffers on save. A watcher can deliver the
        // same save a second time after that compiler has already started.
        if (changes.some(({ file, type }) => type !== 2 || !this.documents.has(file))) {
            this.checks.refresh(changes.filter(change => change.type === 3).map(change => change.file));
        }
    }

    async lookup(doc, offset, method, project, token, extra) {
        const generation = this.generation;
        const current = () => generation === this.generation && this.documents.get(doc.file) === doc &&
            !token?.isCancellationRequested;
        if (!current()) return;
        if (method === 'references') {
            const items = await findReferences(doc, offset, project, this.documents, this.symbols, token,
                extra?.includeDeclaration !== false);
            if (current()) return items;
            return;
        }
        if (method === 'prepareRename') {
            const target = await prepareRename(doc, offset, project, this.documents, this.symbols, token);
            if (current()) return target;
            return;
        }
        if (method === 'rename') {
            const changes = await renameSymbol(doc, offset, extra?.newName, project, this.documents, this.symbols, token);
            if (current()) return changes;
            return;
        }
        if (method === 'codeAction') {
            const cached = this.checks.diagnosticsFor(doc.file);
            return codeActions(doc, extra?.range, extra?.context, cached);
        }
        const rows = project
            ? await this.symbols.read(doc.file, project.root, project.compiler, this.documents, token) : local;
        if (!current()) return;
        if (method === 'semanticTokens') return semanticTokens(doc, rows);
        if (method === 'inlayHint') return inlayHints(doc, extra?.range, rows);
        if (method === 'completion') return complete(doc, offset, rows);
        if (method === 'hover') return hover(doc, offset, rows);
        if (method === 'signatureHelp') return signatureHelp(doc, offset, rows);
        const symbol = definition(doc, offset, rows);
        const target = await location(symbol, doc.text, doc.file, this.documents);
        if (current()) return target;
    }

    dispose() {
        this.invalidate();
        this.checks.dispose();
        this.documents.clear();
    }
}

module.exports = { Editor, Snapshot };
