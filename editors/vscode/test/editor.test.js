'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { once } = require('node:events');
const { spawn } = require('node:child_process');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { pathToFileURL } = require('node:url');
const { complete, definition } = require('../completion');
const { location, ProjectSymbols } = require('../symbols');
const { targetFor } = require('../checks');
const { activate } = require('../extension');

function labels(text) {
    return complete(text, text.length).map(item => item.label);
}

test('qualified standard library members and lexical symbols', () => {
    assert.deepEqual(labels('System.Console.Error.W'), ['Write', 'WriteLine']);
    assert.deepEqual(labels('System.IO.File.Re'), ['ReadAllText']);
    assert.deepEqual(labels('Math.Sq'), ['Sqrt']);
    assert.deepEqual(labels('args.L'), ['Length']);
    assert.deepEqual(labels('double.P'), ['Parse']);
    assert.deepEqual(labels('int[] data = new int[2]; data.'), ['Length']);
    assert.deepEqual(labels('var data = new int[] {1,2}; data.'), ['Length']);
    assert.deepEqual(labels('var name = Console.ReadLine(); name.'), ['Length']);
    assert.deepEqual(labels('int count = 0; Console.WriteLine(cou'), ['count']);
    assert.deepEqual(labels('class C { static int Add(int x) => x; } C.'), ['Add']);
    assert.deepEqual(labels('struct Point { public int X; } var p = new Point(); p.'), ['X']);
    assert.deepEqual(labels('// Console.'), []);
    assert.deepEqual(labels('/* int ghost = 2; */ gho'), []);
    assert.deepEqual(labels('Console.WriteLine("Console.'), []);
    assert.ok(labels('for').includes('foreach'));
});

test('namespaces, generic fields and declarations in the unsaved buffer', async () => {
    const rows = [
        { kind: 'struct', name: 'Box', typeParams: ['T'] },
        { kind: 'field', name: 'Value', owner: 'Box', type: 'T' },
        { kind: 'class', name: 'Helpers', typeParams: [] },
        { kind: 'method', name: 'Private', owner: 'Helpers', public: false, type: 'void' },
        { kind: 'method', name: 'Echo', owner: 'Helpers', type: 'T', typeParams: ['T'],
            params: [{ name: 'value', type: 'T' }], public: true }
    ].map(row => ({ ...row, namespace: 'Demo.Lib' }));
    const suggestions = text => complete(text, text.length, rows);
    assert.deepEqual(suggestions('Box'), []);
    assert.equal(suggestions('using Demo.')[0].label, 'Lib');
    assert.equal(suggestions('Demo.Lib.B')[0].label, 'Box');
    assert.equal(suggestions('namespace Demo.Lib; Box')[0].detail, 'Demo.Lib.Box<T>');
    assert.equal(suggestions('namespace Demo { namespace Lib { Box')[0].label, 'Box');
    assert.deepEqual(suggestions('namespace A { using Demo.Lib; } namespace B { Box'), []);
    assert.deepEqual(suggestions('using Demo.Lib; Helpers.'), [
        { label: 'Echo', kind: 'Method', detail: 'T Echo<T>(T value)' }
    ]);
    assert.equal(suggestions('var b = new Demo.Lib.Box<double>(); b.')[0].detail, 'double');
    assert.equal(suggestions('using Demo.Lib; Box<Box<string>> b = new Box<Box<string>>(); b.Value.Value.')[0].label, 'Length');
    assert.equal(suggestions('using Demo.Lib; Box<string>[] data = new Box<string>[1]; data[0].')[0].detail, 'string');
    assert.equal(suggestions('using Demo.Lib; Box<int>[] data = new Box<int>[1]; foreach (var b in data) { b.')[0].detail, 'int');
    assert.equal(suggestions('using Demo.Lib; var b = Helpers.Echo<Box<string>>(value); b.')[0].detail, 'string');
    assert.deepEqual(labels('struct Point { public int X, Y; } var p = new Point(); p.'), ['X', 'Y']);
    const local = '/*🚀*/ struct Point<T> { public T X; }\nPoint<double> p = new Point<double>();\np.X';
    assert.equal(suggestions(local)[0].detail, 'double');
    const target = await location(definition(local, local.length), local, 'Point.csxx');
    assert.deepEqual(target.range.start, { line: 0, character: local.indexOf('X') });
    const variable = await location(definition(local, local.lastIndexOf('p.')), local, 'Point.csxx');
    assert.deepEqual(variable.range.start, { line: 1, character: 'Point<double> '.length });
    assert.equal(definition('/* Box */', 5, rows), undefined);
});

if (process.env.CSXX_TEST_COMPILER) {
    test('compiler symbols resolve methods and generic fields in the Catalog project reference', async t => {
        const root = path.resolve(__dirname, '../../../examples/Catalog');
        const file = path.join(root, 'Program.csxx');
        const source = await fs.readFile(file, 'utf8');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const rows = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        for (const [word, type] of [['item.Key', 'string'], ['item.Value', 'int'], ['Entries.Create', 'Entry<']]) {
            const offset = source.indexOf(word) + word.indexOf('.') + 1;
            const label = word.split('.')[1];
            const candidate = complete(source, offset, rows).find(entry => entry.label === label);
            assert.ok(candidate?.detail.startsWith(type), word);
            const result = await location(definition(source, offset, rows), source, file);
            assert.equal(path.basename(result.file), 'Entry.csxx');
            const { start, end } = result.range;
            const declaration = (await fs.readFile(result.file, 'utf8')).split('\n')[start.line];
            assert.equal(declaration.slice(start.character, end.character), label);
        }
    });
}

async function workspace(t) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'csxx editor '));
    t.after(() => fs.rm(dir, { recursive: true, force: true }));
    return dir;
}

test('project discovery stops at the workspace boundary and handles ambiguity', async t => {
    const root = await workspace(t);
    const dir = path.join(root, 'src');
    const file = path.join(dir, 'Program.csxx');
    const project = path.join(root, 'App.csxxproj');
    await fs.mkdir(dir);
    await fs.writeFile(project, '');
    assert.equal(await targetFor(file, dir), file);
    assert.equal(await targetFor(file, dir + path.sep), file);
    assert.equal(await targetFor(file, root), project);
    await fs.writeFile(path.join(root, 'Other.csxxproj'), '');
    await assert.rejects(targetFor(file, root), /Multiple projects/);
    assert.equal(await targetFor(project, root), project);
});

test('extension restricts execution to trusted workspaces and forwards arguments literally', async t => {
    const root = await workspace(t);
    const fileName = path.join(root, 'Program.csxx');
    const doc = { uri: { scheme: 'file' }, fileName };
    const tasks = [];
    const commands = new Map();
    let completions, definitions;
    const noop = () => {};
    const config = {
        compilerPath: '${workspaceFolder}/.tools/csxx',
        checkOnSave: true,
        runArguments: ['hello world', '$HOME', '--flag']
    };
    const workspaceApi = {
        isTrusted: false,
        textDocuments: [doc],
        getWorkspaceFolder: () => ({ uri: { fsPath: root } }),
        getConfiguration: () => ({ get: key => config[key] }),
        onDidOpenTextDocument: noop, onDidSaveTextDocument: noop, onDidCloseTextDocument: noop,
        onDidGrantWorkspaceTrust: noop, onDidChangeConfiguration: noop
    };
    activate({ subscriptions: [] }, {
        workspace: workspaceApi,
        window: { activeTextEditor: { document: doc }, showErrorMessage: assert.fail },
        languages: {
            createDiagnosticCollection: () => ({ clear: noop }),
            registerCompletionItemProvider: (_, provider) => { completions = provider; },
            registerDefinitionProvider: (_, provider) => { definitions = provider; }
        },
        CompletionItemKind: { Variable: 6 },
        CompletionItem: class { constructor(label) { this.label = label; } },
        Uri: { file: value => value },
        Range: class { constructor(line, character) { Object.assign(this, { line, character }); } },
        Location: class { constructor(uri, range) { Object.assign(this, { uri, range }); } },
        commands: { registerCommand: (id, run) => commands.set(id, run) },
        tasks: { executeTask: task => tasks.push(task) },
        ProcessExecution: class {
            constructor(command, args, options) { Object.assign(this, { command, args, options }); }
        },
        Task: class {
            constructor(type, folder, name, source, execution) { this.execution = execution; }
        }
    });
    await commands.get('csharpx.run')();
    assert.equal(tasks.length, 0);
    const local = 'int count = 4; Console.WriteLine(count';
    doc.getText = () => local;
    doc.offsetAt = () => local.length;
    const compiler = config.compilerPath;
    config.compilerPath = process.execPath;
    await fs.writeFile(path.join(root, 'symbols'), 'require("node:fs").writeFileSync("called", "1")');
    assert.equal((await completions.provideCompletionItems(doc))[0].label, 'count');
    assert.equal((await definitions.provideDefinition(doc)).range.character, 4);
    workspaceApi.isTrusted = true;
    config.checkOnSave = false;
    assert.equal((await definitions.provideDefinition(doc)).uri, fileName);
    await assert.rejects(fs.access(path.join(root, 'called')), { code: 'ENOENT' });
    config.compilerPath = compiler;
    await commands.get('csharpx.run')();
    await commands.get('csharpx.check')();
    assert.equal(tasks[0].execution.command, root + '/.tools/csxx');
    assert.equal(tasks[0].execution.options.cwd, root);
    assert.deepEqual(tasks[0].execution.args, ['run', fileName, '--', ...config.runArguments]);
    assert.deepEqual(tasks[1].execution.args, ['check', fileName]);
});

function frame(id, method, params) {
    const json = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return Buffer.from(`Content-Length: ${Buffer.byteLength(json)}\r\n\r\n${json}`);
}

async function* responses(stdout) {
    let input = Buffer.alloc(0);
    for await (const chunk of stdout) {
        input = Buffer.concat([input, chunk]);
        let separator;
        while ((separator = input.indexOf('\r\n\r\n')) >= 0) {
            const length = Number(input.toString('ascii', 0, separator).split(':')[1]);
            const end = separator + 4 + length;
            if (input.length < end) break;
            yield JSON.parse(input.toString('utf8', separator + 4, end));
            input = input.subarray(end);
        }
    }
}

test('stdio LSP handles UTF-8 frames, diagnostics, completions, save and shutdown', { timeout: 15000 }, async t => {
    const root = await workspace(t);
    const file = path.join(root, 'Program.csxx');
    const uri = pathToFileURL(file).href;
    const text = '/*🚀*/ int broken = ;';
    await fs.writeFile(file, text);
    await fs.writeFile(path.join(root, 'App.csxxproj'),
        '<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/Lib.csxxproj"/></ItemGroup></Project>');
    const library = path.join(root, 'Lib');
    const referenced = path.join(library, 'Box.csxx');
    const declaration = '/*🚀*/ public T Value;';
    await fs.mkdir(library);
    await fs.writeFile(path.join(library, 'Lib.csxxproj'), '<Project Sdk="CSharpX.Sdk"/>');
    await fs.writeFile(referenced, 'namespace Demo.Lib;\r\nstruct Box<T> {\r\n' + declaration + '\r\n}');
    await fs.writeFile(path.join(root, 'symbols'), String.raw`
        const path = require('node:path');
        if (path.basename(process.argv[2]) !== 'App.csxxproj') process.exit(2);
        const base = { file: path.join(path.dirname(process.argv[2]), 'Lib', 'Box.csxx'), namespace: 'Demo.Lib',
            public: true, params: [], typeParams: [] };
        console.log(JSON.stringify([
            { ...base, kind: 'struct', name: 'Box', owner: '', type: 'Box', typeParams: ['T'], line: 2, column: 8 },
            { ...base, kind: 'field', name: 'Value', owner: 'Box', type: 'T', line: 3,
                column: 1 + Buffer.byteLength('/*🚀*/ public T ') }
        ]));
    `);

    // A portable fake compiler: node check <absolute path to manifest>.
    // Only the named script is executed. This test needs no installed compiler.
    await fs.writeFile(path.join(root, 'check'), String.raw`
        const path = require('node:path');
        const file = path.join(path.dirname(process.argv[2]), 'Program.csxx');
        if (path.basename(process.argv[2]) !== 'App.csxxproj') process.exit(2);
        if (require('node:fs').readFileSync(file, 'utf8').includes('broken')) {
            console.error('csxx: ' + file + ':1:11: error CSXX1001: invalid syntax');
            process.exit(1);
        }
    `);
    const server = spawn(process.execPath, [path.resolve(__dirname, '../server.js')], {
        stdio: ['pipe', 'pipe', 'inherit']
    });
    t.after(() => server.kill());
    const output = responses(server.stdout);
    async function receive() {
        const { value } = await output.next();
        assert.equal(value.jsonrpc, '2.0');
        return value;
    }

    const init = frame(1, 'initialize', {
        rootUri: pathToFileURL(root).href,
        initializationOptions: { compilerPath: process.execPath }
    });
    server.stdin.write(init.subarray(0, 9));
    server.stdin.write(init.subarray(9));
    const ready = await receive();
    assert.equal(ready.id, 1);
    assert.deepEqual(ready.result.capabilities.completionProvider.triggerCharacters, ['.']);
    assert.equal(ready.result.capabilities.definitionProvider, true);
    server.stdin.write(Buffer.concat([
        frame(undefined, 'initialized', {}),
        frame(undefined, 'textDocument/didOpen', { textDocument: { uri, version: 1, languageId: 'csharpx', text } })
    ]));
    const report = await receive();
    assert.equal(report.method, 'textDocument/publishDiagnostics');
    assert.equal(report.params.uri, uri);
    const [issue] = report.params.diagnostics;
    assert.equal(issue.code, 'CSXX1001');
    assert.equal(issue.range.start.character, text.indexOf('broken'));

    const changed = '/*🚀*/ string title = "Test";\r\nConsole.WriteLine(tit';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 2 }, contentChanges: [{ text: changed }] }),
        frame(2, 'textDocument/completion', { textDocument: { uri }, position: { line: 1, character: 21 } })
    ]));
    const suggestions = await receive();
    assert.equal(suggestions.id, 2);
    assert.deepEqual(suggestions.result, [{ label: 'title', kind: 6, detail: 'string' }]);

    const usage = 'using Demo.Lib;\nBox<int> b = new Box<int>();\nb.Value';
    const request = { textDocument: { uri }, position: { line: 2, character: 3 } };
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 3 }, contentChanges: [{ text: usage }] }),
        frame(10, 'textDocument/completion', request)
    ]));
    assert.deepEqual((await receive()).result, [{ label: 'Value', kind: 5, detail: 'int' }]);
    server.stdin.write(frame(11, 'textDocument/definition', request));
    const target = (await receive()).result;
    assert.equal(target.uri, pathToFileURL(referenced).href);
    assert.deepEqual(target.range.start, { line: 2, character: declaration.indexOf('Value') });
    assert.equal(target.range.end.character, declaration.indexOf('Value') + 5);

    await fs.writeFile(file, 'System.Console.WriteLine(42);');
    server.stdin.write(frame(undefined, 'textDocument/didSave', { textDocument: { uri } }));
    assert.deepEqual((await receive()).params, { uri, diagnostics: [] });
    server.stdin.write(frame(undefined, 'textDocument/didClose', { textDocument: { uri } }));
    server.stdin.write(frame(3, 'shutdown', null));
    assert.deepEqual(await receive(), { jsonrpc: '2.0', id: 3, result: null });
    const exit = once(server, 'exit');
    server.stdin.end(frame(undefined, 'exit'));
    assert.deepEqual(await exit, [0, null]);
});
