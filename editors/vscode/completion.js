'use strict';

const { scan } = require('./lexical');
const { qualify, parameters, splitType, specialize, hierarchy } = require('./types');
const { activeCall, argumentsAt, bestOverload } = require('./calls');
const { readFileSync } = require('node:fs');
const path = require('node:path');

// Scan the same declarations that F12 opens. They are bundled with both
// adapters and require no installed SDK or automatic compiler invocation.
const library = ['Collections.txt', 'System.txt', 'Http.txt'].flatMap(filename => {
    const file = path.join(__dirname, filename);
    const declarations = readFileSync(file, 'utf8');
    return scan(declarations, 0).rows.map(({ offset, ...row }) => {
        const prefix = declarations.slice(0, offset);
        const line = prefix.split('\n').length;
        const column = Buffer.byteLength(prefix.slice(prefix.lastIndexOf('\n') + 1)) + 1;
        return { ...row, file, line, column };
    });
});

// Symbolic kinds are shared by VS Code and the standalone LSP adapter.
const item = (label, kind, detail) => ({ label, kind, detail });
function method(s, type) {
    const names = s.slice(s.indexOf('(') + 1, -1).split(', ').filter(Boolean);
    return { ...item(s.split('(')[0], 'Method', s), type, params: names.map(name => ({ name, type: '' })) };
}
const methods = (...signatures) => signatures.map(s => method(s));
const property = (label, detail) => item(label, 'Property', detail);
const keywords = 'using namespace unsafe public protected private internal static extern abstract virtual override sealed ' +
    'class interface struct get set void ref out try catch throw finally return if else for foreach in while break ' +
    'continue new var int long float double bool string true false null';
const typeKinds = new Map([['class', 'Class'], ['interface', 'Interface'], ['struct', 'Struct']]);
const aliases = new Map([['string', 'System.String'], ['int', 'System.Int32'], ['long', 'System.Int64']]);
const primitiveTypes = new Set(aliases.values());
const globals = [
    ...keywords.split(' ').map(word => item(word, 'Keyword', 'CSharpX keyword')),
    item('System', 'Module', 'Namespace'),
    ...['Console', 'File', 'Math'].map(name => item(name, 'Class', 'Standard library')),
    item('args', 'Variable', 'string[]')
];
const members = new Map([
    ['System', [item('IO', 'Module'), item('Console', 'Class'), item('Math', 'Class')]],
    ['IO', [item('File', 'Class')]],
    ['Console', [method('ReadLine()', 'string'), ...methods('Write(value)', 'WriteLine(value)'), property('Error', 'Standard error')]],
    ['Console.Error', methods('Write(value)', 'WriteLine(value)')],
    ['File', [method('ReadAllText(path)', 'string'), ...methods('WriteAllText(path, contents)', 'AppendAllText(path, contents)', 'Exists(path)')]],
    ['Math', methods('Sqrt(value)', 'Abs(value)', 'Min(x, y)', 'Max(x, y)')],
    ...['double', 'float', 'Double', 'Single'].map(type => [type, methods('Parse(text)')])
]);

function member(row, parametersOfOwner, args) {
    const type = specialize(row.type, parametersOfOwner, args);
    if (row.kind === 'field' || row.kind === 'property') {
        return { ...item(row.name, row.kind === 'field' ? 'Field' : 'Property', type), symbol: row, type };
    }
    const params = row.params?.map(p => ({ name: p.name, type: specialize(p.type, parametersOfOwner, args) }));
    const signature = params?.map(p => p.type + ' ' + p.name).join(', ') ?? '...';
    const indexer = row.kind === 'indexer';
    const dispatch = row.dispatch && row.dispatch !== 'normal' ? row.dispatch + ' ' : '';
    const detail = dispatch + type + ' ' + row.name + parameters(row) +
        (indexer ? '[' + signature + ']' : '(' + signature + ')');
    return { ...item(row.name, indexer ? 'Indexer' : 'Method', detail), symbol: row, type, params };
}

function insert(entries, entry) {
    const prior = entries.get(entry.label);
    if (prior?.kind === 'Method' && entry.kind === 'Method') {
        (prior.overloads ||= []).push(entry);
    } else {
        entries.set(entry.label, entry);
    }
}

// Read a receiver backwards. Skip balanced argument lists without evaluating
// them so that box.Read().Value and new Box<string>(value).Value both work.
function chain(text) {
    let end = text.length;
    const parts = [];
    function skipSpace() {
        while (end && /\s/.test(text[end - 1])) end--;
    }
    function group(open, close) {
        skipSpace();
        if (text[end - 1] !== close) return '';
        const last = end;
        let depth = 0;
        while (end > 0) {
            const ch = text[--end];
            if (ch === close) depth++;
            if (ch === open) depth--;
            if (depth === 0) return text.slice(end, last);
        }
        return '';
    }
    while (end > 0) {
        let indexed = 0;
        while (group('[', ']')) indexed++;
        const called = Boolean(group('(', ')'));
        const generic = group('<', '>');
        skipSpace();
        const name = text[end - 1] === '"' ? '"' :
            /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]+$/u.exec(text.slice(0, end))?.[0];
        if (!name) break;
        end -= name.length;
        parts.push({ name, indexed, called, generic, start: end });
        skipSpace();
        if (text[end - 1] !== '.') break;
        end--;
    }
    return parts.reverse();
}

function candidates(buffer, project, receiver, { constructing, indexer, overriding } = {}) {
    const types = new Map();
    const namespaces = new Map();
    const visible = new Map(globals.map(entry => [entry.label, entry]));
    function add(namespace, entry) {
        if (!namespaces.has(namespace)) namespaces.set(namespace, new Map());
        namespaces.get(namespace).set(entry.label, entry);
    }
    const rows = [...library, ...project, ...buffer.rows];
    for (const row of rows) {
        const kind = typeKinds.get(row.kind);
        if (!kind) continue;
        const full = qualify(row.namespace, row.name);
        types.set(full, { row, members: [], constructors: [] });
        const bases = row.interfaces?.length ? ' : ' + row.interfaces.join(', ') : '';
        const modifier = row.abstract ? 'abstract ' : row.sealed ? 'sealed ' : '';
        add(row.namespace, { ...item(row.name, kind, modifier + full + parameters(row) + bases), symbol: row, type: full });
        let prefix = '';
        for (const name of row.namespace.split('.').filter(Boolean)) {
            const namespace = qualify(prefix, name);
            add(prefix, { ...item(name, 'Module', namespace), namespace });
            prefix = namespace;
        }
    }
    for (const row of rows) {
        if (!row.owner) continue;
        const owner = types.get(qualify(row.namespace, row.owner));
        if (!owner) continue;
        if (row.kind === 'constructor') owner.constructors.push(row);
        else owner.members.push(row);
    }
    for (const ns of buffer.imports) {
        for (const [name, entry] of namespaces.get(ns) || []) visible.set(name, entry);
    }

    const { resolve, resultType, lineage, accessible, base } = hierarchy(types, visible, buffer);

    function elementType(type, namespace, iteration = false) {
        if (type.endsWith('[]')) return type.slice(0, -2);
        const [name, args] = splitType(type);
        const owner = resolve(name, namespace);
        if (!owner) return undefined;
        if (iteration && owner.row.namespace === 'System.Collections.Generic' && owner.row.name === 'Dictionary') {
            const pair = name.includes('.') ? qualify(owner.row.namespace, 'KeyValuePair') : 'KeyValuePair';
            return pair + '<' + args.join(', ') + '>';
        }
        const index = owner.members.find(row => row.kind === 'indexer');
        return index && specialize(index.type, owner.row.typeParams, args);
    }

    function entriesFor(type, namespace, instance, index = false, throughBase = false) {
        if (type.endsWith('[]')) return [property('Length', 'int')];
        const family = lineage(aliases.get(type) || type, namespace);
        const entries = [];
        const seen = new Set();
        for (const { owner, args } of family) {
            for (const row of owner.members) {
                if ((row.kind === 'indexer') !== index) continue;
                if (instance !== undefined && (row.instance ?? row.kind !== 'method') !== instance) continue;
                if (!accessible(row, owner, family, throughBase)) continue;
                const entry = member(row, owner.row.typeParams, args);
                // The nearest override wins, while distinct overloads remain visible.
                const key = JSON.stringify([entry.label, row.typeParams?.length || 0, entry.params?.map(p => p.type)]);
                if (seen.has(key)) continue;
                seen.add(key);
                if (throughBase && row.dispatch === 'abstract') continue;
                entries.push(entry);
            }
        }
        return entries;
    }

    function constructor(owner, args, throughBase = false) {
        const [first, ...overloads] = owner.constructors
            .filter(row => accessible(row, owner, [], throughBase))
            .map(row => {
                const { name, typeParams } = owner.row;
                const params = row.params.map(p => ({ name: p.name, type: specialize(p.type, typeParams, args) }));
                const types = args.length ? '<' + args.join(', ') + '>' : parameters(owner.row);
                const signature = name + types + '(' + params.map(p => p.type + ' ' + p.name).join(', ') + ')';
                return { ...item(name, 'Constructor', signature), symbol: row, params, typeParams };
            });
        return first && { ...first, overloads };
    }

    function follow(parts, index = false) {
        let entries = visible;
        let type, path = '';
        const missing = { entries: new Map() };
        for (const part of parts) {
            const { name, indexed, called, generic } = part;
            path = qualify(path, name);
            const builtin = members.get(path.replace(/^System\.(?:IO\.)?/, ''));
            const current = name === '"' ? { type: 'string' } : entries.get(name);
            if (builtin && !current?.symbol) {
                entries = new Map(builtin.map(entry => [entry.label, entry]));
                if (path === 'System') {
                    for (const [key, value] of namespaces.get('System')) entries.set(key, value);
                }
                continue;
            }
            if (!current) return missing;
            if (current.namespace) {
                entries = namespaces.get(current.namespace);
                continue;
            }
            const alias = current.kind === 'Keyword' && aliases.get(name);
            const isType = alias || current.kind === 'Class' || current.kind === 'Interface' || current.kind === 'Struct';
            if (current.kind === 'Method' && !called) return missing;
            if (!alias && !current.type && current.kind !== 'Variable') return missing;
            type = alias || current.type || current.detail;
            if (generic && isType) type += generic;
            if (generic && current.kind === 'Method') {
                type = specialize(type, current.symbol?.typeParams, splitType(generic)[1]);
            }
            type = resultType(type, current.symbol);
            for (let i = 0; i < indexed; i++) {
                type = elementType(type, current.symbol?.namespace);
                if (!type) return missing;
            }
            const items = entriesFor(type, current.symbol?.namespace, !isType || called,
                index && parts.at(-1) === part, current.throughBase);
            entries = new Map();
            for (const entry of items) insert(entries, entry);
        }
        return { entries, type };
    }

    if (buffer.owner) {
        const type = qualify(buffer.namespace, buffer.owner);
        if (overriding) {
            return entriesFor(type, '', true).filter(entry => entry.kind === 'Method'
                && (entry.symbol.owner !== buffer.owner || entry.symbol.namespace !== buffer.namespace)
                && ['virtual', 'override', 'abstract'].includes(entry.symbol.dispatch));
        }
        const implicit = entriesFor(type, '', buffer.instance ? undefined : false);
        for (const entry of implicit) insert(visible, entry);
        if (buffer.instance) {
            visible.set('this', { ...item('this', 'Keyword', type), type, symbol: types.get(type)?.row });
            if (base) {
                visible.set('base', { ...item('base', 'Keyword', base.type), type: base.type, symbol: base.owner.row,
                    throughBase: true, initializer: constructor(base.owner, base.args, true) });
            }
        }
    }
    for (const row of buffer.locals) {
        let type = row.type;
        if (row.out !== undefined) {
            const call = activeCall(buffer.code, row.out);
            if (call) {
                const parts = chain(buffer.code.slice(0, call.end));
                const name = parts.pop()?.name;
                const method = follow(parts).entries.get(name);
                if (method?.params) {
                    const values = argumentsAt(buffer.source, buffer.code, call.open);
                    const options = [method, ...(method.overloads || [])];
                    const selected = options[bestOverload(options, values, buffer.locals)];
                    const index = argumentsAt(buffer.source, buffer.code, call.open, row.offset).length - 1;
                    const param = selected.params[index]?.type;
                    if (param?.startsWith('out ')) {
                        type = specialize(param.slice(4), selected.symbol.typeParams, splitType(call.generic)[1]);
                    }
                }
            }
        } else if (row.initializer) {
            const parts = chain(row.initializer);
            const prefix = row.initializer.slice(0, parts[0]?.start).trim();
            if (parts.length && (!prefix || (prefix === 'new' && parts.some(part => part.called)))) {
                const result = follow(parts).type;
                if (result) type = row.iteration ? elementType(result, buffer.namespace, true) || type : result;
            }
        }
        visible.set(row.name, { ...item(row.name, 'Variable', type), type, symbol: row });
    }
    const parts = receiver ? chain(receiver) : [];
    const result = [...follow(parts, indexer).entries.values()];
    if (!constructing) return result;
    return result.flatMap(entry => {
        if (entry.kind === 'Module') return entry;
        if (entry.kind === 'Keyword' && /^(int|long|float|double|string|bool)$/.test(entry.label)) return entry;
        if (!['Class', 'Struct'].includes(entry.kind) || !entry.symbol || entry.symbol.static || entry.symbol.abstract) return [];
        if (primitiveTypes.has(entry.type)) return [];
        const owner = types.get(entry.type);
        return owner.constructors.length ? constructor(owner, []) || [] : entry;
    });
}

function lookup(buffer, offset, project, exact) {
    const prefix = buffer.code.slice(0, offset);
    const word = /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]*$/u.exec(prefix)[0];
    const left = prefix.slice(0, offset - word.length).trimEnd();
    const receiver = left.endsWith('.') ? left.slice(0, -1).trimEnd() : undefined;
    const constructing = /\bnew(?:\s+[\p{L}\p{N}_@.]+)?$/u.test(left);
    const overriding = !exact && !receiver && /\boverride(?:\s+[\p{L}\p{N}_@.<>[\],]+)?$/u.test(left);
    let entries = candidates(buffer, project, receiver, { constructing, overriding });
    if (!exact && /\bclass\s+[^{};:]+:[^{};]*$/u.test(left)) {
        entries = entries.filter(e => e.kind === 'Module' || e.kind === 'Interface' ||
            (e.kind === 'Class' && e.symbol && e.label !== buffer.owner && !e.symbol.sealed && !e.symbol.static));
    }
    if (exact) {
        const tail = /^[@\p{L}\p{N}_]*/u.exec(buffer.code.slice(offset))[0];
        const name = word + tail;
        if (name === 'base' && /^\s*\(/.test(buffer.code.slice(offset + tail.length))) {
            const init = entries.find(entry => entry.throughBase)?.initializer;
            if (init) return [init];
        }
        return entries.filter(entry => entry.label === name);
    }
    return entries.filter(entry => entry.label.toLowerCase().startsWith(word.toLowerCase()));
}

function complete(source, offset, project = []) {
    const buffer = scan(source, offset);
    if (!buffer) return [];
    return lookup(buffer, offset, project, false).map(({ label, kind, detail }) => item(label, kind, detail));
}

function indexer(buffer, offset, project) {
    const receiver = buffer.code.slice(0, offset).trimEnd();
    return candidates(buffer, project, receiver, { indexer: true }).find(entry => entry.kind === 'Indexer');
}

function definition(source, offset, project = []) {
    const buffer = scan(source, offset);
    if (!buffer) return;
    if (buffer.code[offset] === '[') {
        const target = indexer(buffer, offset, project);
        if (target) return target.symbol;
    }
    const [entry] = lookup(buffer, offset, project, true);
    if (!entry?.overloads?.length) return entry?.symbol;
    const suffix = /^[@\p{L}\p{N}_]*\s*(?:<[^;()]+>\s*)?\(/u.exec(buffer.code.slice(offset));
    if (!suffix) return entry.symbol;
    const args = argumentsAt(source, buffer.code, offset + suffix[0].length - 1);
    const options = [entry, ...entry.overloads];
    return options[bestOverload(options, args, buffer.locals)].symbol;
}

function signatureHelp(source, offset, project = []) {
    const buffer = scan(source, offset, true);
    if (!buffer) return null;
    const call = activeCall(buffer.code, offset);
    if (!call) return null;
    const entry = buffer.code[call.open] === '[' ? indexer(buffer, call.open, project)
        : lookup(buffer, call.end, project, true)[0];
    if (!entry?.params) return null;
    const values = argumentsAt(source, buffer.code, call.open, offset);
    const types = splitType(call.generic)[1];
    const options = [entry, ...(entry.overloads || [])];
    const signatures = options.map(option => {
        const names = option.typeParams || option.symbol?.typeParams;
        const label = specialize(option.detail, names, types);
        const parameters = option.params.map(p => ({
            label: (specialize(p.type, names, types) + ' ' + p.name).trim()
        }));
        return { label, parameters };
    });
    return { signatures, activeSignature: bestOverload(options, values, buffer.locals),
        activeParameter: Math.max(0, values.length - 1) };
}

module.exports = { complete, definition, signatureHelp };
