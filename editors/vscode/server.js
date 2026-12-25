#!/usr/bin/env node
'use strict';

// Standalone LSP 3.x server. Keep stdout exclusively for UTF-8 JSON-RPC frames.
const { fileURLToPath, pathToFileURL } = require('node:url');
const { Editor, Snapshot } = require('./documents');
const { contains } = require('./checks');
const { SEMANTIC_LEGEND } = require('./semantic');

function send(message) {
    const json = JSON.stringify({ jsonrpc: '2.0', ...message });
    process.stdout.write(`Content-Length: ${Buffer.byteLength(json)}\r\n\r\n${json}`);
}

const kinds = { Method: 2, Constructor: 4, Field: 5, Variable: 6, Class: 7, Interface: 8,
    Module: 9, Property: 10, Enum: 13, Keyword: 14, EnumMember: 20, Struct: 22, Function: 3 };
const editor = new Editor((file, diagnostics, version) =>
    send({ method: 'textDocument/publishDiagnostics', params: { uri: pathToFileURL(file).href, diagnostics, version } }));
const pending = new Map();

let roots = [];
let options;
let shutdown = false;

function project(file) {
    if (options.checkOnSave === false) return;
    const root = roots.find(folder => contains(folder, file));
    return { root, compiler: options.compilerPath || 'csxx' };
}

function check(doc) {
    editor.update(doc);
    const settings = project(doc.file);
    if (settings) editor.checks.check(doc.file, settings.root, settings.compiler);
}

async function lookup(file, position, method, token, extra) {
    const doc = editor.documents.get(file);
    const empty = method === 'semanticTokens'
        ? { data: [] }
        : ['completion', 'references', 'inlayHint', 'codeAction'].includes(method) ? [] : null;
    if (!doc || !file?.endsWith('.csxx')) return empty;
    const RangeOrFull = method === 'semanticTokens' || method === 'inlayHint' || method === 'codeAction';
    const offset = RangeOrFull ? 0 : doc.offsetAt(position);
    if (offset === undefined) return empty;
    const value = await editor.lookup(doc, offset, method, project(file), token, extra);
    if (!value) return empty;
    if (method === 'signatureHelp' || method === 'prepareRename' || method === 'semanticTokens' || method === 'inlayHint') {
        return value;
    }
    if (method === 'codeAction') {
        return value.map(({ changes, ...action }) => ({
            ...action,
            edit: {
                changes: Object.fromEntries(changes.map(({ file: target, edits }) => [pathToFileURL(target).href, edits]))
            }
        }));
    }
    if (method === 'hover') return { contents: { kind: 'plaintext', value } };
    if (method === 'definition') return { uri: pathToFileURL(value.file).href, range: value.range };
    if (method === 'references') {
        return value.map(entry => ({ uri: pathToFileURL(entry.file).href, range: entry.range }));
    }
    if (method === 'rename') {
        return {
            changes: Object.fromEntries(value.map(({ file: target, edits }) => [pathToFileURL(target).href, edits]))
        };
    }
    return value.map(entry => ({ ...entry, kind: kinds[entry.kind] }));
}

function dispatch({ id, method, params = {} }) {
    const result = value => send({ id, result: value });
    const reject = (code, message) => {
        if (id !== undefined) send({ id, error: { code, message } });
    };

    if (method === 'exit') {
        editor.dispose();
        process.exit(shutdown ? 0 : 1);
    }
    if (shutdown) return reject(-32600, 'Server shut down');
    if (!options && method !== 'initialize') return reject(-32002, 'Server not initialized');

    const uri = params?.textDocument?.uri;
    const file = uri?.startsWith('file:') ? fileURLToPath(uri) : undefined;
    const doc = editor.documents.get(file);
    switch (method) {
        case 'initialize': {
            if (options) return reject(-32600, 'Already initialized');
            options = params.initializationOptions || {};
            const folders = params.workspaceFolders || [{ uri: params.rootUri }];
            roots = folders.filter(folder => folder.uri?.startsWith('file:'))
                .map(folder => fileURLToPath(folder.uri)).sort((a, b) => b.length - a.length);
            return result({
                capabilities: {
                    textDocumentSync: { openClose: true, change: 2, save: { includeText: false } },
                    completionProvider: { triggerCharacters: ['.'] },
                    signatureHelpProvider: { triggerCharacters: ['(', ',', '['] },
                    definitionProvider: true,
                    referencesProvider: true,
                    renameProvider: { prepareProvider: true },
                    hoverProvider: true,
                    semanticTokensProvider: { legend: SEMANTIC_LEGEND, full: true },
                    inlayHintProvider: true,
                    codeActionProvider: { codeActionKinds: ['quickfix'] },
                    positionEncoding: 'utf-16'
                },
                serverInfo: { name: 'CSharpX' }
            });
        }
        case 'textDocument/didOpen':
            if (file && /\.csxx(proj)?$/.test(file)) {
                check(new Snapshot(file, params.textDocument.text, params.textDocument.version));
            }
            return;
        case 'textDocument/didChange': {
            if (!doc) return;
            const next = doc.edit(params.textDocument.version, params.contentChanges);
            if (next !== doc) {
                editor.update(next);
                const settings = project(file);
                if (settings) editor.checks.schedule(file, settings.root, settings.compiler, options.checkDebounceMs);
            }
            return;
        }
        case 'textDocument/didSave':
            editor.invalidate();
            if (doc) check(new Snapshot(file, params.text ?? doc.text, doc.version));
            return;
        case 'textDocument/didClose':
            if (doc) editor.close(file);
            return;
        case 'workspace/didChangeWatchedFiles':
            editor.watched(params.changes.filter(change => change.uri.startsWith('file:'))
                .map(({ uri, type }) => ({ file: fileURLToPath(uri), type })));
            return;
        case 'workspace/didRenameFiles':
            editor.renamed(params.files.filter(change => change.oldUri.startsWith('file:'))
                .map(({ oldUri }) => fileURLToPath(oldUri)));
            return;
        case '$/cancelRequest': {
            const token = pending.get(params.id);
            if (token) {
                token.isCancellationRequested = true;
                pending.delete(params.id);
                send({ id: params.id, error: { code: -32800, message: 'Request cancelled' } });
            }
            return;
        }
        case 'textDocument/completion':
        case 'textDocument/hover':
        case 'textDocument/signatureHelp':
        case 'textDocument/definition':
        case 'textDocument/references':
        case 'textDocument/prepareRename':
        case 'textDocument/rename':
        case 'textDocument/semanticTokens/full':
        case 'textDocument/inlayHint':
        case 'textDocument/codeAction': {
            const token = { isCancellationRequested: false };
            pending.set(id, token);
            const generation = editor.generation;
            const finish = respond => {
                if (pending.get(id) !== token) return;
                pending.delete(id);
                if (generation !== editor.generation) return reject(-32801, 'Content modified');
                respond();
            };
            const kind = method === 'textDocument/semanticTokens/full'
                ? 'semanticTokens'
                : method.slice('textDocument/'.length);
            const extra = kind === 'references'
                ? { includeDeclaration: params.context?.includeDeclaration !== false }
                : kind === 'rename'
                    ? { newName: params.newName }
                    : kind === 'inlayHint'
                        ? { range: params.range }
                        : kind === 'codeAction'
                            ? { range: params.range, context: params.context }
                            : undefined;
            return lookup(file, params.position, kind, token, extra)
                .then(value => finish(() => result(value)),
                    error => finish(() => reject(error.code || -32603, error.message)));
        }
        case 'shutdown':
            shutdown = true;
            editor.dispose();
            return result(null);
        default:
            reject(-32601, 'Unknown method');
    }
}

let input = Buffer.alloc(0);
process.stdin.on('data', chunk => {
    input = Buffer.concat([input, chunk]);
    for (;;) {
        const separator = input.indexOf('\r\n\r\n');
        if (separator < 0 && input.length <= 8192) return;
        const header = input.toString('ascii', 0, separator);
        const length = Number(/^Content-Length:\s*(\d+)\s*$/im.exec(header)?.[1]);
        if (separator < 0 || separator > 8192 || !Number.isSafeInteger(length) || length > 32 * 1024 * 1024) {
            console.error('Invalid or oversized LSP message.');
            process.exit(1);
        }
        const offset = separator + 4;
        if (input.length < offset + length) return;
        const body = input.toString('utf8', offset, offset + length);
        input = input.subarray(offset + length);
        let message;
        try {
            message = JSON.parse(body);
            dispatch(message);
        } catch (error) {
            send({ id: message?.id ?? null, error: { code: message ? -32602 : -32700, message: error.message } });
        }
    }
});
process.stdin.on('end', () => {
    editor.dispose();
});
