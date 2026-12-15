'use strict';

const { scan } = require('./lexical');
const { activeCall, argumentsAt, bestOverload } = require('./calls');
const { readFileSync } = require('node:fs');
const path = require('node:path');

// Scan the same declarations that F12 opens. They are bundled with both
// adapters and require no installed SDK or automatic compiler invocation.
const reference = path.join(__dirname, 'Collections.txt');
const declarations = readFileSync(reference, 'utf8');
const collections = scan(declarations, 0).rows.map(({ offset, ...row }) => {
    const prefix = declarations.slice(0, offset);
    const line = prefix.split('\n').length;
    const column = Buffer.byteLength(prefix.slice(prefix.lastIndexOf('\n') + 1)) + 1;
    return { ...row, file: reference, line, column };
});

// Symbolic kinds are shared by VS Code and the standalone LSP adapter.
const item = (label, kind, detail) => ({ label, kind, detail });
const methods = (...signatures) => signatures.map(s => {
    const names = s.slice(s.indexOf('(') + 1, -1).split(', ').filter(Boolean);
    return { ...item(s.split('(')[0], 'Method', s), params: names.map(name => ({ name, type: '' })) };
});
const property = (label, detail) => item(label, 'Property', detail);
const keywords = 'using namespace unsafe public private internal static extern class interface struct get set void return if else for foreach in while break continue new var int long float double bool string true false null';
const typeKinds = new Map([['class', 'Class'], ['interface', 'Interface'], ['struct', 'Struct']]);
const globals = [
    ...keywords.split(' ').map(word => item(word, 'Keyword', 'CSharpX keyword')),
    item('System', 'Module', 'Namespace'),
    ...['Console', 'File', 'Math'].map(name => item(name, 'Class', 'Standard library')),
    item('args', 'Variable', 'string[]')
];
const members = new Map([
    ['System', [item('IO', 'Module'), item('Collections', 'Module'), item('Console', 'Class'), item('Math', 'Class')]],
    ['IO', [item('File', 'Class')]],
    ['Console', [...methods('ReadLine()', 'Write(value)', 'WriteLine(value)'), property('Error', 'Standard error')]],
    ['Console.Error', methods('Write(value)', 'WriteLine(value)')],
    ['File', methods('ReadAllText(path)', 'WriteAllText(path, contents)', 'AppendAllText(path, contents)', 'Exists(path)')],
    ['Math', methods('Sqrt(value)', 'Abs(value)', 'Min(x, y)', 'Max(x, y)')],
    ...['int', 'long', 'double', 'float', 'Int32', 'Int64', 'Double', 'Single'].map(type => [type, methods('Parse(text)')])
]);

const qualify = (namespace, name) => namespace ? namespace + '.' + name : name;
const parameters = row => row.typeParams?.length ? '<' + row.typeParams.join(', ') + '>' : '';

function splitType(type) {
    const start = type.indexOf('<');
    if (start < 0) return [type, []];
    const args = [];
    let depth = 0, from = start + 1;
    for (let i = from; i < type.length; i++) {
        if (depth === 0 && (type[i] === ',' || type[i] === '>')) {
            args.push(type.slice(from, i).trim());
            from = i + 1;
        }
        if (type[i] === '<') depth++;
        if (type[i] === '>') depth--;
    }
    return [type.slice(0, start), args];
}

function specialize(type, parameters = [], args) {
    return type.replace(/@?[\p{L}_][\p{L}\p{N}_]*/gu, name => args[parameters.indexOf(name)] || name);
}

function member(row, parametersOfOwner, args) {
    const type = specialize(row.type, parametersOfOwner, args);
    if (row.kind === 'field' || row.kind === 'property') {
        return { ...item(row.name, row.kind === 'field' ? 'Field' : 'Property', type), symbol: row, type };
    }
    const params = row.params?.map(p => ({ name: p.name, type: specialize(p.type, parametersOfOwner, args) }));
    const signature = params?.map(p => p.type + ' ' + p.name).join(', ') ?? '...';
    const indexer = row.kind === 'indexer';
    const detail = type + ' ' + row.name + parameters(row) +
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
        const name = /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]+$/u.exec(text.slice(0, end))?.[0];
        if (!name) break;
        parts.push({ name, indexed, called, generic });
        end -= name.length;
        skipSpace();
        if (text[end - 1] !== '.') break;
        end--;
    }
    return parts.reverse();
}

function candidates(buffer, project, receiver, constructing, indexer = false) {
    const types = new Map();
    const namespaces = new Map();
    const visible = new Map(globals.map(entry => [entry.label, entry]));
    function add(namespace, entry) {
        if (!namespaces.has(namespace)) namespaces.set(namespace, new Map());
        namespaces.get(namespace).set(entry.label, entry);
    }
    const rows = [...collections, ...project, ...buffer.rows];
    for (const row of rows) {
        const kind = typeKinds.get(row.kind);
        if (!kind) continue;
        const full = qualify(row.namespace, row.name);
        types.set(full, { row, members: [], constructors: [] });
        const bases = row.interfaces?.length ? ' : ' + row.interfaces.join(', ') : '';
        add(row.namespace, { ...item(row.name, kind, full + parameters(row) + bases), symbol: row, type: full });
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
        const inside = buffer.owner === row.owner && buffer.namespace === row.namespace;
        if (row.public === false && !inside) {
            if (row.kind === 'constructor') owner.privateConstructor = true;
            continue;
        }
        if (row.kind === 'constructor') owner.constructors.push(row);
        else owner.members.push(row);
    }
    for (const ns of buffer.imports) {
        for (const [name, entry] of namespaces.get(ns) || []) visible.set(name, entry);
    }

    function resolve(name, namespace) {
        return types.get(qualify(namespace, name)) || types.get(visible.get(name)?.type) || types.get(name);
    }

    function elementType(type, namespace, iteration = false) {
        if (type.endsWith('[]')) return type.slice(0, -2);
        const [name, args] = splitType(type);
        const owner = resolve(name, namespace);
        if (!owner) return undefined;
        if (iteration && owner.row.file === reference && owner.row.name === 'Dictionary') {
            const pair = name.includes('.') ? qualify(owner.row.namespace, 'KeyValuePair') : 'KeyValuePair';
            return pair + '<' + args.join(', ') + '>';
        }
        const index = owner.members.find(row => row.kind === 'indexer');
        return index && specialize(index.type, owner.row.typeParams, args);
    }

    function entriesFor(type, namespace, instance, index = false) {
        if (type === 'string' || type.endsWith('[]')) return [property('Length', 'int')];
        const [name, args] = splitType(type);
        const owner = resolve(name, namespace);
        if (!owner) return [];
        return owner.members
            .filter(row => (row.kind === 'indexer') === index)
            .filter(row => instance === undefined || (row.instance ?? row.kind !== 'method') === instance)
            .map(row => member(row, owner.row.typeParams, args));
    }

    function follow(parts, index = false) {
        let entries = visible;
        for (const part of parts) {
            const { name, indexed, called, generic } = part;
            const current = entries.get(name);
            if (!current) return new Map();
            if (current.namespace) {
                entries = namespaces.get(current.namespace);
                continue;
            }
            const isType = current.kind === 'Class' || current.kind === 'Interface' || current.kind === 'Struct';
            if (current.kind === 'Method' && !called) return new Map();
            if (!current.type && current.kind !== 'Variable') return new Map();
            let type = current.type || current.detail;
            if (generic && isType) type += generic;
            if (generic && current.kind === 'Method') {
                type = specialize(type, current.symbol.typeParams, splitType(generic)[1]);
            }
            for (let i = 0; i < indexed; i++) {
                type = elementType(type, current.symbol?.namespace);
                if (!type) return new Map();
            }
            const items = entriesFor(type, current.symbol?.namespace, !isType || called,
                index && parts.at(-1) === part);
            entries = new Map();
            for (const entry of items) insert(entries, entry);
        }
        return entries;
    }

    if (buffer.owner) {
        const type = qualify(buffer.namespace, buffer.owner);
        const implicit = entriesFor(type, '', buffer.instance ? undefined : false);
        for (const entry of implicit) insert(visible, entry);
        if (buffer.instance) {
            visible.set('this', { ...item('this', 'Keyword', type), type, symbol: types.get(type)?.row });
        }
    }
    for (const row of buffer.locals) {
        let type = row.type;
        if (row.collection) {
            const collection = visible.get(row.collection)?.type;
            if (collection) type = elementType(collection, buffer.namespace, true) || type;
        } else if (row.call || row.reference) {
            const [name, args] = splitType(row.call || row.reference);
            const path = chain(name);
            const last = path.pop();
            const entry = last && follow(path).get(last.name);
            if (entry?.kind === 'Method') type = specialize(entry.type, entry.symbol.typeParams, args);
            else if (entry?.type) {
                type = entry.type;
                for (let i = 0; i < last.indexed; i++) {
                    type = elementType(type, entry.symbol?.namespace) || 'var';
                }
            }
        }
        visible.set(row.name, { ...item(row.name, 'Variable', type), type, symbol: row });
    }
    const parts = receiver ? chain(receiver) : [];
    const builtin = members.get(parts.map(p => p.name).join('.').replace(/^System\.(?:IO\.)?/, ''));
    if (builtin) return builtin;
    const entries = follow(parts, indexer);
    const result = [...entries.values()];
    if (!constructing) return result;
    return result.flatMap(entry => {
        if (entry.kind === 'Module') return entry;
        if (entry.kind === 'Keyword' && /^(int|long|float|double|string|bool)$/.test(entry.label)) return entry;
        if (!['Class', 'Struct'].includes(entry.kind) || !entry.symbol || entry.symbol.static) return [];
        const { constructors, privateConstructor } = types.get(entry.type);
        if (!constructors.length) return privateConstructor ? [] : entry;
        const [first, ...overloads] = constructors.map(ctor => {
            const params = ctor.params.map(p => p.type + ' ' + p.name).join(', ');
            const signature = entry.label + parameters(entry.symbol) + '(' + params + ')';
            return { ...item(entry.label, 'Constructor', signature), symbol: ctor,
                params: ctor.params, typeParams: entry.symbol.typeParams };
        });
        return { ...first, overloads };
    });
}

function lookup(buffer, offset, project, exact) {
    const prefix = buffer.code.slice(0, offset);
    const word = /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]*$/u.exec(prefix)[0];
    const left = prefix.slice(0, offset - word.length).trimEnd();
    const receiver = left.endsWith('.') ? left.slice(0, -1).trimEnd() : undefined;
    const constructing = /\bnew(?:\s+[\p{L}\p{N}_@.]+)?$/u.test(left);
    const entries = candidates(buffer, project, receiver, constructing);
    if (exact) {
        const name = word + /^[@\p{L}\p{N}_]*/u.exec(buffer.code.slice(offset))[0];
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
    return candidates(buffer, project, receiver, false, true).find(entry => entry.kind === 'Indexer');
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
