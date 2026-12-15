'use strict';

const path = require('node:path');
const { complete, definition, hover, signatureHelp } = require('./completion');
const { ProjectSymbols, location } = require('./symbols');
const { ProjectChecks, targetFor } = require('./checks');

function isProjectFile(doc) {
    return doc?.uri.scheme === 'file' && /\.csxx(proj)?$/.test(doc.fileName);
}

function activate(context, vscode = require('vscode')) {
    const { workspace, window, languages } = vscode;
    const symbols = new ProjectSymbols();
    const diagnostics = languages.createDiagnosticCollection('csxx');
    const checks = new ProjectChecks((file, issues) => {
        const values = issues.map(({ range, message, code, source }) => {
            const { start, end } = range;
            const span = new vscode.Range(start.line, start.character, end.line, end.character);
            const issue = new vscode.Diagnostic(span, message, vscode.DiagnosticSeverity.Error);
            issue.code = code;
            issue.source = source;
            return issue;
        });
        diagnostics.set(vscode.Uri.file(file), values);
    });

    function options(doc) {
        const config = workspace.getConfiguration('csharpx', doc.uri);
        const folder = workspace.getWorkspaceFolder(doc.uri);
        const root = folder?.uri.fsPath;
        const compiler = config.get('compilerPath', 'csxx')
            .replace('${workspaceFolder}', () => root || path.dirname(doc.fileName));
        return { compiler, folder, root, config };
    }

    function check(doc) {
        if (!workspace.isTrusted || !isProjectFile(doc) || doc.isDirty) return;
        const { compiler, root, config } = options(doc);
        if (config.get('checkOnSave', true)) return checks.check(doc.fileName, root, compiler);
    }

    function refresh() {
        symbols.dispose();
        checks.dispose();
        diagnostics.clear();
        for (const doc of workspace.textDocuments) check(doc);
    }

    async function execute(command) {
        const doc = window.activeTextEditor?.document;
        if (!workspace.isTrusted || !isProjectFile(doc)) return;
        try {
            if (doc.isDirty && !(await doc.save())) return;
            const { compiler, folder, root, config } = options(doc);
            const target = await targetFor(doc.fileName, root);
            const args = [command, target];
            const extra = config.get('runArguments', []);
            if (command === 'run' && extra.length) args.push('--', ...extra);

            const execution = new vscode.ProcessExecution(compiler, args, { cwd: path.dirname(target) });
            const task = new vscode.Task({ type: 'csharpx', command }, folder || vscode.TaskScope.Workspace,
                command, 'CSharpX', execution);
            await vscode.tasks.executeTask(task);
        } catch (error) {
            window.showErrorMessage(error.message);
        }
    }

    function project(doc) {
        if (!workspace.isTrusted) return [];
        const { compiler, root, config } = options(doc);
        return config.get('checkOnSave', true) ? symbols.read(doc.fileName, root, compiler) : [];
    }

    const selector = { scheme: 'file', pattern: '**/*.csxx' };
    const completions = languages.registerCompletionItemProvider(selector, {
        async provideCompletionItems(doc, position) {
            const entries = complete(doc.getText(), doc.offsetAt(position), await project(doc));
            return entries.map(entry => {
                const suggestion = new vscode.CompletionItem(entry.label, vscode.CompletionItemKind[entry.kind]);
                suggestion.detail = entry.detail;
                return suggestion;
            });
        }
    }, '.');
    const definitions = languages.registerDefinitionProvider(selector, {
        async provideDefinition(doc, position) {
            const text = doc.getText();
            const symbol = definition(text, doc.offsetAt(position), await project(doc));
            const target = await location(symbol, text, doc.fileName);
            if (!target) return;
            const { start, end } = target.range;
            return new vscode.Location(vscode.Uri.file(target.file),
                new vscode.Range(start.line, start.character, end.line, end.character));
        }
    });
    const hovers = languages.registerHoverProvider(selector, {
        async provideHover(doc, position) {
            const text = hover(doc.getText(), doc.offsetAt(position), await project(doc));
            if (text) return new vscode.Hover(new vscode.MarkdownString().appendText(text));
        }
    });
    const signatures = languages.registerSignatureHelpProvider(selector, {
        async provideSignatureHelp(doc, position) {
            const hints = signatureHelp(doc.getText(), doc.offsetAt(position), await project(doc));
            if (!hints) return;
            const result = new vscode.SignatureHelp();
            result.signatures = hints.signatures.map(({ label, parameters }) => {
                const signature = new vscode.SignatureInformation(label);
                signature.parameters = parameters.map(p => new vscode.ParameterInformation(p.label));
                return signature;
            });
            result.activeSignature = hints.activeSignature;
            result.activeParameter = hints.activeParameter;
            return result;
        }
    }, '(', ',', '[');

    context.subscriptions.push(
        diagnostics, checks, symbols, completions, definitions, hovers, signatures,
        vscode.commands.registerCommand('csharpx.check', () => execute('check')),
        vscode.commands.registerCommand('csharpx.run', () => execute('run')),
        workspace.onDidOpenTextDocument(check),
        workspace.onDidSaveTextDocument(doc => {
            if (isProjectFile(doc)) symbols.dispose();
            return check(doc);
        }),
        workspace.onDidCloseTextDocument(doc => { if (isProjectFile(doc)) checks.close(doc.fileName); }),
        workspace.onDidGrantWorkspaceTrust(refresh),
        workspace.onDidChangeConfiguration(event => { if (event.affectsConfiguration('csharpx')) refresh(); })
    );
    refresh();
}

module.exports = { activate };
