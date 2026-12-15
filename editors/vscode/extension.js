'use strict';

const path = require('node:path');
const { complete } = require('./completion');
const { ProjectChecks, targetFor } = require('./checks');

function isProjectFile(doc) {
    return doc?.uri.scheme === 'file' && /\.csxx(proj)?$/.test(doc.fileName);
}

function activate(context, vscode = require('vscode')) {
    const { workspace, window, languages } = vscode;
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

    const completions = languages.registerCompletionItemProvider({ scheme: 'file', pattern: '**/*.csxx' }, {
        provideCompletionItems(doc, position) {
            return complete(doc.getText(), doc.offsetAt(position)).map(entry => {
                const suggestion = new vscode.CompletionItem(entry.label, vscode.CompletionItemKind[entry.kind]);
                suggestion.detail = entry.detail;
                return suggestion;
            });
        }
    }, '.');

    context.subscriptions.push(
        diagnostics, checks, completions,
        vscode.commands.registerCommand('csharpx.check', () => execute('check')),
        vscode.commands.registerCommand('csharpx.run', () => execute('run')),
        workspace.onDidOpenTextDocument(check),
        workspace.onDidSaveTextDocument(check),
        workspace.onDidCloseTextDocument(doc => { if (isProjectFile(doc)) checks.close(doc.fileName); }),
        workspace.onDidGrantWorkspaceTrust(refresh),
        workspace.onDidChangeConfiguration(event => { if (event.affectsConfiguration('csharpx')) refresh(); })
    );
    refresh();
}

module.exports = { activate };
