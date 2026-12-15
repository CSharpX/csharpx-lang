'use strict';

const { scan } = require('./lexical');

// Symbolic kinds are shared by VS Code and the standalone LSP adapter.
const item = (label, kind, detail) => ({ label, kind, detail });
const methods = (...signatures) =>
    signatures.map(s => item(s.split('(')[0], 'Method', s));
const property = (label, detail) => item(label, 'Property', detail);
const keywords = 'using namespace unsafe public private internal static extern class struct void return if else for foreach in while break continue new var int long float double bool string true false null';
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

function specialize(type, parameters, args) {
    return type.replace(/@?[\p{L}_][\p{L}\p{N}_]*/gu, name => args[parameters.indexOf(name)] || name);
}

function member(row, parametersOfOwner, args) {
    const type = specialize(row.type, parametersOfOwner, args);
    if (row.kind === 'field') return { ...item(row.name, 'Field', type), symbol: row, type };
    const params = row.params?.map(p => specialize(p.type, parametersOfOwner, args) + ' ' + p.name).join(', ') ?? '...';
    const detail = type + ' ' + row.name + parameters(row) + '(' + params + ')';
    return { ...item(row.name, 'Method', detail), symbol: row };
}

function candidates(buffer, project, receiver) {
    const types = new Map();
    const namespaces = new Map();
    const visible = new Map(globals.map(entry => [entry.label, entry]));
    function add(namespace, entry) {
        if (!namespaces.has(namespace)) namespaces.set(namespace, new Map());
        namespaces.get(namespace).set(entry.label, entry);
    }
    const rows = [...project, ...buffer.rows];
    for (const row of rows) {
        if (row.kind !== 'class' && row.kind !== 'struct') continue;
        const full = qualify(row.namespace, row.name);
        types.set(full, { row, members: [] });
        const kind = row.kind === 'class' ? 'Class' : 'Struct';
        add(row.namespace, { ...item(row.name, kind, full + parameters(row)), symbol: row, type: full });
        let prefix = '';
        for (const name of row.namespace.split('.').filter(Boolean)) {
            const namespace = qualify(prefix, name);
            add(prefix, { ...item(name, 'Module', namespace), namespace });
            prefix = namespace;
        }
    }
    for (const row of rows) {
        if (!row.owner || (row.kind === 'method' && row.public === false)) continue;
        types.get(qualify(row.namespace, row.owner))?.members.push(row);
    }
    for (const ns of buffer.imports) {
        for (const [name, entry] of namespaces.get(ns) || []) visible.set(name, entry);
    }

    function resolve(name, namespace) {
        return types.get(qualify(namespace, name)) || types.get(visible.get(name)?.type) || types.get(name);
    }

    function fields(type, namespace) {
        if (type === 'string' || type.endsWith('[]')) return [property('Length', 'int')];
        const [name, args] = splitType(type);
        const owner = resolve(name, namespace);
        if (!owner) return [];
        return owner.members.map(row => member(row, owner.row.typeParams, args));
    }

    if (buffer.owner) {
        for (const entry of fields(buffer.owner, buffer.namespace)) visible.set(entry.label, entry);
    }
    for (const row of buffer.locals) {
        let type = row.type;
        if (row.collection) {
            const collection = visible.get(row.collection)?.type;
            if (collection?.endsWith('[]')) type = collection.slice(0, -2);
        } else if (row.call) {
            const [name, args] = splitType(row.call);
            const dot = name.lastIndexOf('.');
            const owner = resolve(dot < 0 ? buffer.owner : name.slice(0, dot), buffer.namespace);
            const method = owner?.members.find(m => m.kind === 'method' && m.name === name.slice(dot + 1));
            if (method) type = specialize(method.type, method.typeParams, args);
        }
        visible.set(row.name, { ...item(row.name, 'Variable', type), type, symbol: row });
    }
    if (!receiver) return [...visible.values()];
    const builtin = members.get(receiver.replace(/^System\.(?:IO\.)?/, ''));
    if (builtin) return builtin;
    let entries = visible;
    for (const part of receiver.split('.')) {
        const name = part.split('[', 1)[0];
        const current = entries.get(name);
        if (!current) return [];
        if (current.namespace) {
            entries = namespaces.get(current.namespace);
        } else {
            let type = current.type || current.detail;
            if (!type) return [];
            if (part !== name && type.endsWith('[]')) type = type.slice(0, -2);
            const items = fields(type, current.symbol?.namespace);
            entries = new Map(items.map(entry => [entry.label, entry]));
        }
    }
    return [...entries.values()];
}

function lookup(source, offset, project, exact) {
    const buffer = scan(source, offset);
    if (!buffer) return [];
    const prefix = buffer.code.slice(0, offset);
    const word = /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]*$/u.exec(prefix)[0];
    const left = prefix.slice(0, offset - word.length).trimEnd();
    const receiver = left.endsWith('.')
        ? /(?<![\p{L}\p{N}_@.])([\p{L}\p{N}_@.]+(?:\[[\p{L}\p{N}_@]+\])?)\.$/u.exec(left)?.[1]
        : undefined;
    const entries = candidates(buffer, project, receiver);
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
