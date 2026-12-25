'use strict';

const path = require('node:path');
const { Editor, Snapshot } = require('./documents');
const { targetFor } = require('./checks');
const { SEMANTIC_LEGEND } = require('./semantic');

function isProjectFile(doc) {
    return doc?.uri.scheme === 'file' && /\.csxx(proj)?$/.test(doc.fileName);
}

function activate(context, vscode = require('vscode')) {
    const { workspace, window, languages } = vscode;
    const diagnostics = languages.createDiagnosticCollection('csxx');
    const editor = new Editor((file, issues) => {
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

    function snapshot(doc) {
        let value = editor.documents.get(doc.fileName);
        if (!value || value.version !== doc.version || value.dirty !== doc.isDirty) {
            value = new Snapshot(doc.fileName, doc.getText(), doc.version, doc.isDirty);
            editor.update(value);
        }
        return value;
    }

    function check(doc) {
        if (!isProjectFile(doc)) return;
        snapshot(doc);
        if (!workspace.isTrusted) return;
        const { compiler, root, config } = options(doc);
        if (!config.get('checkOnSave', true)) return;
        if (doc.isDirty) return editor.checks.schedule(doc.fileName, root, compiler);
        return editor.checks.check(doc.fileName, root, compiler);
    }

    function refresh() {
        editor.dispose();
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

    async function lookup(doc, position, token, method, extra) {
        if (token?.isCancellationRequested || doc.isClosed) return;
        const value = snapshot(doc);
        let project;
        if (workspace.isTrusted) {
            const { compiler, root, config } = options(doc);
            if (config.get('checkOnSave', true)) project = { compiler, root };
        }
        const offset = ['semanticTokens', 'inlayHint', 'codeAction'].includes(method) ? 0 : doc.offsetAt(position);
        const result = await editor.lookup(value, offset, method, project, token, extra);
        if (!doc.isClosed && value.version === doc.version && !token?.isCancellationRequested) return result;
    }

    const selector = { scheme: 'file', pattern: '**/*.csxx' };
    const completions = languages.registerCompletionItemProvider(selector, {
        async provideCompletionItems(doc, position, token) {
            const entries = await lookup(doc, position, token, 'completion');
            return entries?.map(entry => {
                const suggestion = new vscode.CompletionItem(entry.label, vscode.CompletionItemKind[entry.kind]);
                suggestion.detail = entry.detail;
                return suggestion;
            });
        }
    }, '.');
    const definitions = languages.registerDefinitionProvider(selector, {
        async provideDefinition(doc, position, token) {
            const target = await lookup(doc, position, token, 'definition');
            if (!target) return;
            const { start, end } = target.range;
            return new vscode.Location(vscode.Uri.file(target.file),
                new vscode.Range(start.line, start.character, end.line, end.character));
        }
    });
    const references = languages.registerReferenceProvider?.(selector, {
        async provideReferences(doc, position, context, token) {
            const entries = await lookup(doc, position, token, 'references',
                { includeDeclaration: context?.includeDeclaration !== false });
            return entries?.map(({ file, range: { start, end } }) => new vscode.Location(
                vscode.Uri.file(file),
                new vscode.Range(start.line, start.character, end.line, end.character)));
        }
    });
    const renames = languages.registerRenameProvider?.(selector, {
        async prepareRename(doc, position, token) {
            const target = await lookup(doc, position, token, 'prepareRename');
            if (!target) throw new Error('Cannot rename this symbol.');
            const { start, end } = target.range;
            return {
                range: new vscode.Range(start.line, start.character, end.line, end.character),
                placeholder: target.placeholder
            };
        },
        async provideRenameEdits(doc, position, newName, token) {
            const changes = await lookup(doc, position, token, 'rename', { newName });
            if (!changes) throw new Error('Cannot rename this symbol.');
            const edit = new vscode.WorkspaceEdit();
            for (const { file, edits } of changes) {
                const uri = vscode.Uri.file(file);
                for (const { range: { start, end }, newText } of edits) {
                    edit.replace(uri, new vscode.Range(start.line, start.character, end.line, end.character), newText);
                }
            }
            return edit;
        }
    });
    const hovers = languages.registerHoverProvider(selector, {
        async provideHover(doc, position, token) {
            const text = await lookup(doc, position, token, 'hover');
            if (text) return new vscode.Hover(new vscode.MarkdownString().appendText(text));
        }
    });
    const signatures = languages.registerSignatureHelpProvider(selector, {
        async provideSignatureHelp(doc, position, token) {
            const hints = await lookup(doc, position, token, 'signatureHelp');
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
    const legend = vscode.SemanticTokensLegend
        ? new vscode.SemanticTokensLegend(SEMANTIC_LEGEND.tokenTypes, SEMANTIC_LEGEND.tokenModifiers)
        : SEMANTIC_LEGEND;
    const semantics = languages.registerDocumentSemanticTokensProvider?.(selector, {
        async provideDocumentSemanticTokens(doc, token) {
            const tokens = await lookup(doc, null, token, 'semanticTokens');
            if (!tokens) return;
            return vscode.SemanticTokens ? new vscode.SemanticTokens(new Uint32Array(tokens.data)) : tokens;
        }
    }, legend);
    const inlays = languages.registerInlayHintsProvider?.(selector, {
        async provideInlayHints(doc, range, token) {
            const items = await lookup(doc, null, token, 'inlayHint', { range });
            return items?.map(({ position, label, kind, paddingLeft, paddingRight }) => {
                const pos = vscode.Position ? new vscode.Position(position.line, position.character) : position;
                const hint = vscode.InlayHint ? new vscode.InlayHint(pos, label, kind) : { position: pos, label, kind };
                if (paddingLeft) hint.paddingLeft = true;
                if (paddingRight) hint.paddingRight = true;
                return hint;
            });
        }
    });
    const quickFixKind = vscode.CodeActionKind?.QuickFix ?? 'quickfix';
    const actions = languages.registerCodeActionsProvider?.(selector, {
        async provideCodeActions(doc, range, context, token) {
            const items = await lookup(doc, null, token, 'codeAction', { range, context });
            return items?.map(item => {
                const action = vscode.CodeAction
                    ? new vscode.CodeAction(item.title, quickFixKind)
                    : { title: item.title, kind: quickFixKind };
                const edit = new vscode.WorkspaceEdit();
                for (const { file, edits } of item.changes) {
                    const uri = vscode.Uri.file(file);
                    for (const { range: { start, end }, newText } of edits) {
                        edit.replace(uri, new vscode.Range(start.line, start.character, end.line, end.character), newText);
                    }
                }
                action.edit = edit;
                action.diagnostics = item.diagnostics;
                action.isPreferred = Boolean(item.isPreferred);
                return action;
            });
        }
    }, { providedCodeActionKinds: [quickFixKind] });

    const watcher = workspace.createFileSystemWatcher('**/*.{csxx,csxxproj}');
    context.subscriptions.push(
        diagnostics, editor, completions, definitions, hovers, signatures,
        ...[references, renames, semantics, inlays, actions].filter(Boolean),
        watcher,
        watcher.onDidChange(uri => editor.watched([{ file: uri.fsPath, type: 2 }])),
        watcher.onDidCreate(uri => editor.watched([{ file: uri.fsPath, type: 1 }])),
        watcher.onDidDelete(uri => editor.watched([{ file: uri.fsPath, type: 3 }])),
        workspace.onDidRenameFiles(event => editor.renamed(event.files.map(({ oldUri }) => oldUri.fsPath))),
        workspace.onDidChangeWorkspaceFolders(refresh),
        workspace.onDidChangeTextDocument(({ document }) => {
            if (!isProjectFile(document)) return;
            snapshot(document);
            if (!workspace.isTrusted) return;
            const { compiler, root, config } = options(document);
            if (config.get('checkOnSave', true)) editor.checks.schedule(document.fileName, root, compiler);
        }),
        vscode.commands.registerCommand('csharpx.check', () => execute('check')),
        vscode.commands.registerCommand('csharpx.run', () => execute('run')),
        workspace.onDidOpenTextDocument(check),
        workspace.onDidSaveTextDocument(doc => {
            if (isProjectFile(doc)) editor.invalidate();
            return check(doc);
        }),
        workspace.onDidCloseTextDocument(doc => { if (isProjectFile(doc)) editor.close(doc.fileName); }),
        workspace.onDidGrantWorkspaceTrust(refresh),
        workspace.onDidChangeConfiguration(event => { if (event.affectsConfiguration('csharpx')) refresh(); })
    );
    refresh();
}

module.exports = { activate };
