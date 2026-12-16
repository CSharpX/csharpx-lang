'use strict';

// Measure a real stdio round trip, including the compiler and IPC on diagnostics.
// Run separately from timing-sensitive work. CI tests correctness, not clock speed.
const assert = require('node:assert/strict');
const { spawn, execFileSync } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { frame, responses } = require('./client');

function summary(values) {
    const sorted = [...values].sort((a, b) => a - b);
    const percentile = p => sorted[Math.ceil(values.length * p) - 1];
    return { p50: percentile(0.5), p95: percentile(0.95), samples: values };
}

async function measure(directory, count, compiler) {
    const root = path.join(directory, 'App');
    await fs.mkdir(root);
    const file = path.join(root, 'Program.csxx');
    const uri = pathToFileURL(file).href;
    const manifest = path.join(root, 'Latency.csxxproj');
    await fs.writeFile(manifest, '<Project Sdk="CSharpX.Sdk"></Project>');
    for (let i = 1; i <= 49; ++i) {
        await fs.writeFile(path.join(root, 'Lib' + i + '.csxx'),
            'public class Lib' + i + ' { public static int Fetch() { return ' + i + '; } }\r\n');
    }
    const body = 'System.Console.WriteLine(Lib49.Fetch());';
    const program = value => body + '\r\n/*🚀*/ int number = ' + value + ';\r\nSystem.Console.WriteLine(number);\r\n';
    const source = program(0);
    await fs.writeFile(file, source);
    const start = performance.now();
    const script = process.env.CSXX_TEST_SERVER || path.resolve(__dirname, '../server.js');
    const server = spawn(process.execPath, [script], {
        stdio: ['pipe', 'pipe', 'inherit'],
        env: { ...process.env, CSXX_CACHE_DIR: path.join(directory, 'cache') }
    });
    const stop = once(server, 'exit');
    const timeout = setTimeout(() => server.kill(), 120_000);
    const output = responses(server.stdout);
    const send = (method, params, id) => server.stdin.write(frame(id, method, params));
    const receive = async () => {
        const { value } = await output.next();
        assert(value, 'Server exited early or timed out');
        assert.ifError(value.error);
        return value;
    };
    try {
        send('initialize', {
            rootUri: pathToFileURL(root).href, initializationOptions: { compilerPath: compiler }
        }, 1);
        const ready = await receive();
        assert.equal(ready.id, 1);
        const incremental = ready.result.capabilities.textDocumentSync.change === 2;
        send('initialized', {});
        let version = 1;
        send('textDocument/didOpen', { textDocument: { uri, version, languageId: 'csharpx', text: source } });
        const opened = await receive();
        const coldStartToDiagnostics = performance.now() - start;
        assert.equal(opened.params.uri, uri);
        assert.deepEqual(opened.params.diagnostics, []);
        const completion = [];
        for (let id = 2; id <= count + 2; ++id) {
            const begin = performance.now();
            send('textDocument/completion', { textDocument: { uri },
                position: { line: 0, character: body.indexOf('Fetch') + 1 } }, id);
            const response = await receive();
            completion.push(performance.now() - begin);
            assert.equal(response.id, id);
            assert.deepEqual(response.result.map(item => item.label), ['Fetch']);
        }
        // Also exercise the path where every keystroke invalidates the active scan.
        const typing = [];
        for (let i = 0; i < count; ++i) {
            const prefix = 'Fetch'.slice(0, 1 + i % 4);
            const text = source.replace('Fetch', prefix);
            const id = count + i + 3;
            const begin = performance.now();
            send('textDocument/didChange', { textDocument: { uri, version: ++version }, contentChanges: [{ text }] });
            send('textDocument/completion', { textDocument: { uri },
                position: { line: 0, character: body.indexOf('Fetch') + prefix.length } }, id);
            const response = await receive();
            typing.push(performance.now() - begin);
            assert.equal(response.id, id);
            assert.deepEqual(response.result.map(item => item.label), ['Fetch']);
        }
        const errors = [], fixes = [];
        for (let i = 1; i <= count; ++i) {
            for (const broken of [true, false]) {
                const text = program(broken ? '"bad' + i + '"' : i);
                const begin = performance.now();
                send('textDocument/didChange', { textDocument: { uri, version: ++version }, contentChanges: [{ text }] });
                await fs.writeFile(file, text);
                send('textDocument/didSave', { textDocument: { uri } });
                if (incremental && !broken) {
                    // An unsaved edit removes the obsolete error immediately.
                    // Wait for a second, authoritative response from csxx check.
                    assert.deepEqual((await receive()).params, { uri, version, diagnostics: [] });
                }
                const report = await receive();
                const elapsed = performance.now() - begin;
                assert.equal(report.method, 'textDocument/publishDiagnostics');
                assert.equal(report.params.uri, uri);
                if (incremental) assert.equal(report.params.version, version);
                assert.equal(report.params.diagnostics.length, broken ? 1 : 0);
                if (broken) {
                    const [issue] = report.params.diagnostics;
                    assert.equal(issue.range.start.line, 1);
                    assert.match(issue.message, /string/);
                    errors.push(elapsed);
                } else {
                    fixes.push(elapsed);
                }
            }
        }
        send('shutdown', null, 0);
        assert.equal((await receive()).id, 0);
        server.stdin.end(frame(undefined, 'exit'));
        assert.deepEqual(await stop, [0, null]);
        return {
            host: [process.platform, process.arch, os.release(), process.version],
            compiler: execFileSync(compiler, ['--version'], { encoding: 'utf8' }).trim(),
            cache: process.env.CSXX_NO_CACHE === '1' ? 'requested off' : 'fresh directory',
            files: 50, unit: 'ms', coldStartToDiagnostics, firstCompletion: completion.shift(),
            warmCompletion: summary(completion), editToCompletion: summary(typing),
            editSaveToError: summary(errors), editSaveToClear: summary(fixes)
        };
    } finally {
        clearTimeout(timeout);
        if (server.exitCode === null) server.kill();
    }
}

async function main() {
    const compiler = process.env.CSXX_TEST_COMPILER;
    assert(compiler, 'Set CSXX_TEST_COMPILER to the path of a built csxx');
    const count = process.argv[2] === '--samples' ? Number(process.argv[3]) : 30;
    assert(Number.isInteger(count) && count > 0 && count <= 1000);
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'csxx editor latency '));
    try {
        console.log(JSON.stringify(await measure(root, count, path.resolve(compiler)), null, 2));
    } finally {
        await fs.rm(root, { recursive: true, force: true });
    }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
