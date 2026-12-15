#!/usr/bin/env node
'use strict';

// Standalone LSP 3.x server. Keep stdout exclusively for UTF-8 JSON-RPC frames.
const { fileURLToPath, pathToFileURL } = require('node:url');
const { complete, definition, hover, signatureHelp } = require('./completion');
const { ProjectSymbols, location } = require('./symbols');
const { ProjectChecks, contains } = require('./checks');

function send(message) {
    const json = JSON.stringify({ jsonrpc: '2.0', ...message });
    process.stdout.write(`Content-Length: ${Buffer.byteLength(json)}\r\n\r\n${json}`);
}

const kinds = { Method: 2, Constructor: 4, Field: 5, Variable: 6, Class: 7, Interface: 8,
    Module: 9, Property: 10, Enum: 13, Keyword: 14, EnumMember: 20, Struct: 22, Function: 3 };
const documents = new Map();
const symbols = new ProjectSymbols();
const checks = new ProjectChecks((file, diagnostics) =>
    send({ method: 'textDocument/publishDiagnostics', params: { uri: pathToFileURL(file).href, diagnostics } }));

let roots = [];
let options;
let shutdown = false;

function check(uri) {
    if (options.checkOnSave === false || !uri.startsWith('file:')) return;
    const file = fileURLToPath(uri);
    if (/\.csxx(proj)?$/.test(file)) {
        const root = roots.find(folder => contains(folder, file));
        checks.check(file, root, options.compilerPath || 'csxx');
    }
}

async function lookup(uri, position, method) {
    const text = documents.get(uri);
    const empty = method === 'textDocument/completion' ? [] : null;
    if (!text || !uri.endsWith('.csxx') || !uri.startsWith('file:')) return empty;
    let start = 0;
    for (let i = 0; i < position.line; i++) {
        start = text.indexOf('\n', start) + 1;
        if (start === 0) return empty;
    }
    const offset = start + position.character;
    const file = fileURLToPath(uri);
    const root = roots.find(folder => contains(folder, file));
    const rows = options.checkOnSave === false ? [] : await symbols.read(file, root, options.compilerPath || 'csxx');
    if (method === 'textDocument/signatureHelp') return signatureHelp(text, offset, rows);
    if (method === 'textDocument/hover') {
        const value = hover(text, offset, rows);
        return value ? { contents: { kind: 'plaintext', value } } : null;
    }
    if (method === 'textDocument/definition') {
        const target = await location(definition(text, offset, rows), text, file);
        return target && { uri: pathToFileURL(target.file).href, range: target.range };
    }
    return complete(text, offset, rows).map(entry => ({ ...entry, kind: kinds[entry.kind] }));
}

function dispatch({ id, method, params = {} }) {
    const result = value => send({ id, result: value });
    const reject = (code, message) => {
        if (id !== undefined) send({ id, error: { code, message } });
    };

    if (method === 'exit') {
        symbols.dispose();
        checks.dispose();
        process.exit(shutdown ? 0 : 1);
    }
    if (shutdown) return reject(-32600, 'Server shut down');
    if (!options && method !== 'initialize') return reject(-32002, 'Server not initialized');

    const uri = params?.textDocument?.uri;
    switch (method) {
        case 'initialize': {
            if (options) return reject(-32600, 'Already initialized');
            options = params.initializationOptions || {};
            const folders = params.workspaceFolders || [{ uri: params.rootUri }];
            roots = folders.filter(folder => folder.uri?.startsWith('file:'))
                .map(folder => fileURLToPath(folder.uri)).sort((a, b) => b.length - a.length);
            return result({
                capabilities: {
                    textDocumentSync: { openClose: true, change: 1, save: { includeText: false } },
                    completionProvider: { triggerCharacters: ['.'] },
                    signatureHelpProvider: { triggerCharacters: ['(', ',', '['] },
                    definitionProvider: true,
                    hoverProvider: true,
                    positionEncoding: 'utf-16'
                },
                serverInfo: { name: 'CSharpX' }
            });
        }
        case 'textDocument/didOpen':
            documents.set(uri, params.textDocument.text);
            return check(uri);
        case 'textDocument/didChange':
            for (const change of params.contentChanges) documents.set(uri, change.text);
            return;
        case 'textDocument/didSave':
            symbols.dispose();
            return check(uri);
        case 'textDocument/didClose':
            documents.delete(uri);
            if (uri.startsWith('file:')) checks.close(fileURLToPath(uri));
            return;
        case 'textDocument/completion':
        case 'textDocument/hover':
        case 'textDocument/signatureHelp':
        case 'textDocument/definition':
            return lookup(uri, params.position, method)
                .then(result, error => reject(-32603, error.message));
        case 'shutdown':
            shutdown = true;
            symbols.dispose();
            checks.dispose();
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
    symbols.dispose();
    checks.dispose();
});
