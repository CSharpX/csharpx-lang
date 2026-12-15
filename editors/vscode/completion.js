'use strict';

const { scan } = require('./lexical');

// Symbolic kinds are shared by VS Code and the standalone LSP adapter.
const item = (label, kind, detail) => ({ label, kind, detail });
const methods = (...signatures) =>
    signatures.map(s => item(s.split('(')[0], 'Method', s));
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
    ['System', [item('IO', 'Module'), item('Console', 'Class'), item('Math', 'Class')]],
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
    const params = row.params?.map(p => specialize(p.type, parametersOfOwner, args) + ' ' + p.name).join(', ') ?? '...';
    const detail = type + ' ' + row.name + parameters(row) + '(' + params + ')';
    return { ...item(row.name, 'Method', detail), symbol: row, type };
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
        const indexed = Boolean(group('[', ']'));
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

function candidates(buffer, project, receiver, constructing) {
    const types = new Map();
    const namespaces = new Map();
    const visible = new Map(globals.map(entry => [entry.label, entry]));
    function add(namespace, entry) {
        if (!namespaces.has(namespace)) namespaces.set(namespace, new Map());
        namespaces.get(namespace).set(entry.label, entry);
    }
    const rows = [...project, ...buffer.rows];
    for (const row of rows) {
        const kind = typeKinds.get(row.kind);
        if (!kind) continue;
        const full = qualify(row.namespace, row.name);
        types.set(full, { row, members: [] });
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
        if (row.kind === 'constructor') owner.ctor = row;
        else owner.members.push(row);
    }
    for (const ns of buffer.imports) {
        for (const [name, entry] of namespaces.get(ns) || []) visible.set(name, entry);
    }

    function resolve(name, namespace) {
        return types.get(qualify(namespace, name)) || types.get(visible.get(name)?.type) || types.get(name);
    }

    function entriesFor(type, namespace, instance) {
        if (type === 'string' || type.endsWith('[]')) return [property('Length', 'int')];
        const [name, args] = splitType(type);
        const owner = resolve(name, namespace);
        if (!owner) return [];
        return owner.members
            .filter(row => instance === undefined || (row.instance ?? row.kind !== 'method') === instance)
            .map(row => member(row, owner.row.typeParams, args));
    }

    function follow(parts) {
        let entries = visible;
        for (const { name, indexed, called, generic } of parts) {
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
            if (indexed && type.endsWith('[]')) type = type.slice(0, -2);
            const items = entriesFor(type, current.symbol?.namespace, !isType || called);
            entries = new Map(items.map(entry => [entry.label, entry]));
        }
        return entries;
    }

    if (buffer.owner) {
        const type = qualify(buffer.namespace, buffer.owner);
        const implicit = entriesFor(type, '', buffer.instance ? undefined : false);
        for (const entry of implicit) visible.set(entry.label, entry);
        if (buffer.instance) {
            visible.set('this', { ...item('this', 'Keyword', type), type, symbol: types.get(type)?.row });
        }
    }
    for (const row of buffer.locals) {
        let type = row.type;
        if (row.collection) {
            const collection = visible.get(row.collection)?.type;
            if (collection?.endsWith('[]')) type = collection.slice(0, -2);
        } else if (row.call || row.reference) {
            const [name, args] = splitType(row.call || row.reference);
            const path = chain(name);
            const last = path.pop();
            const entry = last && follow(path).get(last.name);
            if (entry?.kind === 'Method') type = specialize(entry.type, entry.symbol.typeParams, args);
            else if (entry?.type) type = entry.type;
        }
        visible.set(row.name, { ...item(row.name, 'Variable', type), type, symbol: row });
    }
    const parts = receiver ? chain(receiver) : [];
    const builtin = members.get(parts.map(p => p.name).join('.').replace(/^System\.(?:IO\.)?/, ''));
    if (builtin) return builtin;
    const entries = follow(parts);
    const result = [...entries.values()];
    if (!constructing) return result;
    return result.flatMap(entry => {
        if (entry.kind === 'Module' || entry.kind === 'Struct') return entry;
        if (entry.kind === 'Keyword' && /^(int|long|float|double|string|bool)$/.test(entry.label)) return entry;
        if (entry.kind !== 'Class' || !entry.symbol || entry.symbol.static) return [];
        const { ctor, privateConstructor } = types.get(entry.type);
        if (!ctor) return privateConstructor ? [] : entry;
        const params = ctor.params.map(p => p.type + ' ' + p.name).join(', ');
        const signature = entry.label + parameters(entry.symbol) + '(' + params + ')';
        return { ...item(entry.label, 'Constructor', signature), symbol: ctor };
    });
}

function lookup(source, offset, project, exact) {
    const buffer = scan(source, offset);
    if (!buffer) return [];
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
    return lookup(source, offset, project, false).map(({ label, kind, detail }) => item(label, kind, detail));
}

function definition(source, offset, project = []) {
    return lookup(source, offset, project, true)[0]?.symbol;
}

module.exports = { complete, definition };
