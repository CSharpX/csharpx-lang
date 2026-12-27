'use strict';

// Exercise server.js from the supplied VSIX with an actual compiler. Use
// a real child process, UTF-16 positions and an unsaved correction.
const assert = require('node:assert/strict');
const { once } = require('node:events');
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { frame, responses } = require('./client');

async function main(server, compilerPath, root) {
    const file = path.join(root, 'Client.csxx');
    const uri = pathToFileURL(file).href;
    const broken = 'using System;\n/* 🚀 */ Console.WriteLine(missing);\n';
    const fixed = broken.replace('missing', '42');
    fs.mkdirSync(root, { recursive: true });
    fs.writeFileSync(file, broken);
    const child = spawn(process.execPath, [server], { cwd: root, stdio: ['pipe', 'pipe', 'inherit'] });
    const closed = once(child, 'exit');
    const timer = setTimeout(() => child.kill(), 30000);
    const output = responses(child.stdout);
    const send = (id, method, params) => child.stdin.write(frame(id, method, params));
    async function receive(id) {
        const { done, value } = await output.next();
        assert.ok(!done, 'LSP connection closed');
        assert.equal(value.jsonrpc, '2.0');
        if (id !== undefined) assert.equal(value.id, id);
        assert.ok(!value.error, JSON.stringify(value.error));
        return value;
    }
    try {
        send(1, 'initialize', {
            rootUri: pathToFileURL(root).href,
            initializationOptions: { compilerPath, checkDebounceMs: 5 }
        });
        const { capabilities } = (await receive(1)).result;
        assert.equal(capabilities.positionEncoding, 'utf-16');
        assert.equal(capabilities.textDocumentSync.change, 2);
        assert.ok(capabilities.completionProvider.triggerCharacters.includes('.'));
        for (const name of ['hoverProvider', 'definitionProvider', 'referencesProvider',
            'renameProvider', 'signatureHelpProvider', 'codeActionProvider',
            'semanticTokensProvider', 'inlayHintProvider']) assert.ok(capabilities[name], name);
        send(undefined, 'initialized', {});
        send(undefined, 'textDocument/didOpen', {
            textDocument: { uri, version: 1, languageId: 'csharpx', text: broken }
        });
        const issue = await receive();
        assert.equal(issue.method, 'textDocument/publishDiagnostics');
        assert.equal(issue.params.uri, uri);
        assert.equal(issue.params.version, 1);
        const diagnostic = issue.params.diagnostics.find(d => d.code === 'CSXX2005');
        assert.ok(diagnostic, JSON.stringify(issue.params));
        assert.equal(diagnostic.range.start.line, 1);
        assert.equal(diagnostic.range.start.character, broken.split('\n')[1].indexOf('missing'));
        send(undefined, 'textDocument/didChange', {
            textDocument: { uri, version: 2 }, contentChanges: [{ text: fixed }]
        });
        const clear = await receive();
        assert.equal(clear.method, 'textDocument/publishDiagnostics');
        assert.equal(clear.params.uri, uri);
        assert.equal(clear.params.version, 2);
        assert.deepEqual(clear.params.diagnostics, []);
        assert.equal(fs.readFileSync(file, 'utf8'), broken);
        send(2, 'textDocument/hover', {
            textDocument: { uri }, position: { line: 1, character: fixed.split('\n')[1].indexOf('WriteLine') }
        });
        assert.match(JSON.stringify((await receive(2)).result), /WriteLine/);
        send(3, 'shutdown', null);
        assert.equal((await receive(3)).result, null);
        send(undefined, 'exit', null);
        assert.equal((await closed)[0], 0);
    } finally {
        clearTimeout(timer);
        if (child.exitCode === null) child.kill();
    }
}
main(...process.argv.slice(2)).catch(error => { console.error(error); process.exitCode = 1; });
