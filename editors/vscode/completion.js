'use strict';

const { scan, maskSource } = require('./lexical');
const { qualify, parameters, splitType, specialize, hierarchy } = require('./types');
const { activeCall, argumentsAt, argumentType, bestOverload, integerLiteral, literalType, splitNamedArgument } = require('./calls');
const { invokeMember, parametersAt } = require('./functional');
const { readFileSync } = require('node:fs');
const path = require('node:path');

// Scan the same declarations that F12 opens. They are bundled with both
// adapters and require no installed SDK or automatic compiler invocation.
const libraryFiles = [
    'Collections.txt', 'Concurrent.txt', 'System.txt', 'Buffers.txt', 'Interop.txt', 'Intrinsics.txt', 'Utf8Parser.txt', 'BinaryPrimitives.txt', 'XxHash32.txt', 'IO.txt', 'Http.txt',
    'Sqlite.txt', 'Postgres.txt', 'Json.txt', 'Tasks.txt', 'Functional.txt', 'OsSystems.txt'
];
const libraryFileSet = new Set(libraryFiles.map(filename => path.join(__dirname, filename)));
const declarationsByFile = libraryFiles.flatMap(filename => {
    const file = path.join(__dirname, filename);
    const declarations = readFileSync(file, 'utf8');
    return scan(declarations, 0).rows.map(({ offset, ...row }) => {
        const prefix = declarations.slice(0, offset);
        const line = prefix.split('\n').length;
        const column = Buffer.byteLength(prefix.slice(prefix.lastIndexOf('\n') + 1)) + 1;
        return { ...row, file, line, column };
    });
});

// MemoryExtensions is a navigation target for array extension methods.
// Keep the static helper itself out of type completion.
const arrayExtensions = declarationsByFile.filter(row => row.owner === 'MemoryExtensions')
    .map(row => ({ ...row, typeParams: [], params: row.params.slice(1) }));
const library = declarationsByFile.filter(row => (row.owner || row.name) !== 'MemoryExtensions');
const jsonSerializer = library.find(row => row.namespace === 'System.Text.Json' && row.name === 'JsonSerializer');
const jsonScalars = new Set(['bool', 'int', 'long', 'double', 'string', 'string?']);

// Follow the public property graph after substitution. Ordinary fields,
// constructor overloads and private computed getters are not JSON members.
// Cache visited shapes, including recursive records, and bound generic growth
// while a declaration is incomplete or inconsistent with its dependencies.
function jsonContract(owner, args, index) {
    const seen = new Set();
    const free = args ? [] : owner.row.typeParams;
    function check(current, parameters) {
        if (!current?.row.record || !current.constructors.length ||
            parameters.length !== current.row.typeParams.length) return false;
        const key = qualify(current.row.namespace, current.row.name) + '<' + parameters.join(',') + '>';
        if (seen.has(key)) return true;
        if (seen.size >= 256 || key.length > 4096) return false;
        seen.add(key);
        return current.members.every(m => {
            if (m.kind !== 'property' || m.access !== 'public' || !m.instance) return true;
            const type = specialize(m.type, current.row.typeParams, parameters).replace(/\s/g, '');
            const item = type.replace(/\[\]\??$/, '');
            if (jsonScalars.has(item) || free.includes(item.replace(/\?$/, ''))) return true;
            if (item.endsWith(']') || item.endsWith(']?')) return false;
            const [name, nested] = splitType(item.replace(/\?$/, ''));
            const child = index.types.get(qualify(current.row.namespace, name)) ||
                index.types.get(name) || index.unique.get(name);
            if (item.endsWith('?') && child?.row.kind === 'struct') return false;
            return check(child, nested);
        });
    }
    return check(owner, args || free);
}

function jsonWriter(label, symbol, type, full) {
    const result = label === 'Serialize' ? 'string' : 'JsonElement';
    return { ...item(label, 'Method', result + ' ' + label + '(' + type + ' value)'),
        type: result, params: [{ type, full, name: 'value' }], symbol };
}

// Symbolic kinds are shared by VS Code and the standalone LSP adapter.
const item = (label, kind, detail) => ({ label, kind, detail });
function method(s, type) {
    const names = s.slice(s.indexOf('(') + 1, -1).split(', ').filter(Boolean);
    return { ...item(s.split('(')[0], 'Method', s), type, params: names.map(name => ({ name, type: '' })) };
}
const methods = (...signatures) => signatures.map(s => method(s));
const property = (label, detail) => item(label, 'Property', detail);
const keywords = 'global using namespace unsafe stackalloc public protected private internal static const extern abstract virtual override sealed readonly ' +
    'class interface struct record with get set init required void params ref out try catch throw finally return if else for foreach in while break ' +
    'continue new var sbyte byte short ushort int uint long ulong nint nuint float double decimal char bool string nameof sizeof typeof true false null async await checked unchecked ' +
    'switch case default when do is as and or not enum delegate from where select group by orderby ascending descending let join on equals into';
const arrayMembers = [
    ...['Length', 'Rank'].map(name => ({ ...property(name, 'int'), type: 'int' })),
    { ...item('GetLength', 'Method', 'int GetLength(int dimension)'), type: 'int',
        params: [{ name: 'dimension', type: 'int' }] }
];
const typeKinds = new Map([['class', 'Class'], ['interface', 'Interface'], ['struct', 'Struct'],
    ['enum', 'Enum'], ['delegate', 'Function']]);
const aliases = new Map([
    ['string', 'System.String'], ['string?', 'System.String'], ['char', 'System.Char'], ['byte', 'System.Byte'], ['int', 'System.Int32'],
    ['uint', 'System.UInt32'], ['long', 'System.Int64'], ['ulong', 'System.UInt64']
]);
const primitiveTypes = new Set(aliases.values());
const widenings = new Map([
    ['byte', ['int', 'uint', 'long', 'ulong', 'float', 'double']],
    ['int', ['long', 'float', 'double']], ['uint', ['long', 'ulong', 'float', 'double']],
    ['long', ['float', 'double']], ['ulong', ['float', 'double']], ['float', ['double']], ['double', []]
]);
const bufferTypes = new Set(['System.Span', 'System.ReadOnlySpan', 'System.Memory', 'System.ReadOnlyMemory',
    'System.Buffers.ArrayPool', 'System.Buffers.MemoryPool', 'System.Buffers.IMemoryOwner', 'System.Buffers.NativeBuffer']);
const isSpan = row => row.namespace === 'System' && ['Span', 'ReadOnlySpan'].includes(row.name);
const isNativeBuffer = row => row.namespace === 'System.Buffers' && row.name === 'NativeBuffer';
const isBufferType = row => row && bufferTypes.has(qualify(row.namespace, row.name));
const isByteOnly = row => isBufferType(row) && !isSpan(row) && !isNativeBuffer(row);
const taskNamespace = 'System.Threading.Tasks';
const isTask = row => row?.namespace === taskNamespace && row.name === 'Task';
const isValueTask = row => row?.namespace === taskNamespace && row.name === 'ValueTask';
const isAwaitable = row => isTask(row) || isValueTask(row);
const globals = [
    ...keywords.split(' ').map(word => item(word, 'Keyword', 'CSharpX keyword')),
    item('args', 'Variable', 'string[]')
];
const members = new Map([
    ['Console', [method('ReadLine()', 'string'), ...methods('Write(value)', 'WriteLine(value)'), property('Error', 'Standard error')]],
    ['Console.Error', methods('Write(value)', 'WriteLine(value)')],
    ['Math', [
        ...methods(
            'Sqrt(value)', 'Abs(value)', 'Min(x, y)', 'Max(x, y)',
            'Clamp(value, min, max)', 'Sign(value)', 'DivRem(left, right, out result)', 'BigMul(a, b)',
            'Pow(x, y)', 'Exp(d)', 'Log(d)', 'Log2(d)', 'Log10(d)', 'Cbrt(d)',
            'Sin(a)', 'Cos(a)', 'Tan(a)', 'Asin(d)', 'Acos(d)', 'Atan(d)', 'Atan2(y, x)',
            'Sinh(value)', 'Cosh(value)', 'Tanh(value)',
            'Floor(d)', 'Ceiling(a)', 'Truncate(d)', 'Round(a)',
            'IEEERemainder(x, y)', 'CopySign(x, y)', 'FusedMultiplyAdd(x, y, z)',
            'MaxMagnitude(x, y)', 'MinMagnitude(x, y)', 'ScaleB(x, n)', 'ILogB(x)',
            'BitIncrement(x)', 'BitDecrement(x)'
        ),
        { ...property('PI', 'double'), type: 'double' },
        { ...property('E', 'double'), type: 'double' },
        { ...property('Tau', 'double'), type: 'double' }
    ]],
    ...[['double', 'double'], ['Double', 'double'], ['float', 'float'], ['Single', 'float']].map(([type, scalar]) => [type, [
        method('Parse(text)', scalar),
        method('TryParse(text, out result)', 'bool'),
        method('IsNaN(value)', 'bool'),
        method('IsInfinity(value)', 'bool'),
        method('IsPositiveInfinity(value)', 'bool'),
        method('IsNegativeInfinity(value)', 'bool'),
        method('IsFinite(value)', 'bool'),
        method('IsNormal(value)', 'bool'),
        method('IsSubnormal(value)', 'bool'),
        { ...property('NaN', scalar), type: scalar },
        { ...property('PositiveInfinity', scalar), type: scalar },
        { ...property('NegativeInfinity', scalar), type: scalar },
        { ...property('Epsilon', scalar), type: scalar },
        { ...property('MinValue', scalar), type: scalar },
        { ...property('MaxValue', scalar), type: scalar }
    ]])
]);

function member(row, parametersOfOwner, args) {
    const type = specialize(row.type, parametersOfOwner, args);
    if (row.kind === 'field' || row.kind === 'property') {
        const detail = row.required ? 'required ' + type : type;
        return { ...item(row.name, row.kind === 'field' ? 'Field' : 'Property', detail), symbol: row, type };
    }
    const params = row.params?.map(p => ({
        name: p.name, type: specialize(p.type, parametersOfOwner, args).replace(/,\s*(?=[@\p{L}_])/gu, ', ')
    }));
    const signature = params?.map(p => p.type + ' ' + p.name).join(', ') ?? '...';
    const indexer = row.kind === 'indexer';
    const dispatch = row.dispatch && row.dispatch !== 'normal' ? row.dispatch + ' ' : '';
    const detail = dispatch + (row.async ? 'async ' : '') + type + ' ' + row.name + parameters(row) +
        (indexer ? '[' + signature + ']' : '(' + signature + ')');
    return { ...item(row.name, indexer ? 'Indexer' : 'Method', detail), symbol: row, type, params };
}

function insert(entries, entry) {
    const prior = entries.get(entry.label);
    if (prior?.kind === entry.kind && (entry.kind === 'Method' || entry.kind === 'Indexer')) {
        (prior.overloads ||= []).push(entry);
    } else {
        entries.set(entry.label, entry);
    }
}

// Deserialize<T>(json) and Deserialize(json) have identical parameter lists.
// Resolve explicit method type arguments before ranking the value arguments.
function overloads(entry, generic, args = []) {
    const options = [entry, ...(entry.overloads || [])];
    if (entry.jsonWriter && !generic && args.length === 1) {
        const closed = entry.jsonWriter(args[0]);
        if (closed) options.unshift(closed);
    }
    if (entry.taskGroup && args.length) {
        const shape = entry.taskGroup(args.map(arg => maskSource(arg)));
        if (shape) {
            const selected = options.filter(option =>
                Boolean(option.symbol.typeParams.length) === Boolean(generic || shape.result) &&
                option.params[0].type.startsWith('IEnumerable<') === shape.sequence);
            if (selected.length) return selected;
        }
    }
    if (entry.workerType && args.length === 1) {
        const result = entry.workerType(maskSource(args[0]));
        if (result) return options.filter(option => Boolean(option.symbol.typeParams.length) === (result !== 'void'));
    }
    if (!generic || entry.kind !== 'Method') return options;
    const arity = splitType(generic)[1].length;
    const matching = options.filter(option => option.symbol?.typeParams?.length === arity);
    return matching.length ? matching : options;
}

// Read a receiver backwards. Skip balanced argument lists without evaluating
// them so that box.Read().Value and new Box<string>(value).Value both work.
function chain(text, depth = 0) {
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
        if (text[end - 1] === '!') end--;
        let indexed = 0;
        while (group('[', ']')) {
            indexed++;
            if (text[end - 1] === '?' || text[end - 1] === '!') end--;
        }
        const call = group('(', ')');
        const generic = group('<', '>');
        skipSpace();
        const name = text[end - 1] === '"' || text[end - 1] === '$' ? '"' :
            /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]+$/u.exec(text.slice(0, end))?.[0];
        // An awaited result can itself be indexed or used as a receiver.
        // A method call accepting "await ..." as an argument keeps its own type.
        if ((!name || name === 'return') && depth < 16 && /^\(\s*await\s+/.test(call)) {
            const inner = chain(call.slice(1, -1).replace(/^\s*await\s+/, ''), depth + 1);
            if (!inner.length || inner[0].start) return [];
            inner[0].start = end;
            inner.at(-1).indicesAfterAwait = indexed;
            return inner.concat(parts.reverse());
        }
        const asCast = !name && /^\([\s\S]+\bas\s+(@?[\p{L}_][\p{L}\p{N}_.]*(?:\s*<[^;{}()]+>)?)\s*\??\s*\)$/u.exec(call);
        if (asCast) {
            parts.push({ cast: asCast[1].replace(/\s/g, ''), indexed, start: end });
            break;
        }
        if (!name) break;
        end -= name.length;
        parts.push({ name, indexed, called: Boolean(call), argument: call.slice(1, -1), generic, start: end });
        skipSpace();
        if (text[end - 1] !== '.') break;
        end--;
        if (text[end - 1] === '?' || text[end - 1] === '!') end--;
    }
    return parts.reverse();
}

// Top-level edits with no declarations can reuse the project index. Otherwise
// keep only the latest scan. Imports, locals and overloads are per request.
const indexes = new WeakMap();
function declarations(buffer, project) {
    const cached = indexes.get(project);
    if (cached && (cached.rows === buffer.rows || (!cached.rows.length && !buffer.rows.length))) return cached;
    const types = new Map();
    const namespaces = new Map();
    function add(namespace, entry) {
        if (!namespaces.has(namespace)) namespaces.set(namespace, new Map());
        namespaces.get(namespace).set(entry.label, entry);
    }
    for (const name of ['Console', 'Math']) add('System', item(name, 'Class', 'Standard library'));
    const rows = [...library, ...project, ...buffer.rows];
    for (const row of rows) {
        const kind = typeKinds.get(row.kind);
        if (!kind) continue;
        const full = qualify(row.namespace, row.name);
        types.set(full, { row, members: [], constructors: [] });
        const bases = row.interfaces?.length ? ' : ' + row.interfaces.join(', ') : '';
        const modifier = row.record && row.kind === 'struct' ? (row.readonly ? 'readonly ' : '') + 'record struct '
            : row.record ? 'record ' : row.abstract ? 'abstract ' : row.sealed ? 'sealed ' : '';
        const args = isByteOnly(row) ? '<byte>' : parameters(row);
        add(row.namespace, { ...item(row.name, kind, modifier + full + args + bases), symbol: row, type: full });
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
    // An unqualified return type from another file may use its own imports.
    // Resolve a short name across namespaces only when unambiguous.
    const unique = new Map(), jsonRecords = new Map();
    for (const type of types.values()) {
        const name = type.row.name;
        unique.set(name, unique.has(name) ? null : type);
    }
    const index = { rows: buffer.rows, types, namespaces, unique, jsonRecords };
    for (const [full, type] of types) {
        if (type.row.record && jsonContract(type, null, index)) jsonRecords.set(full, type);
    }
    indexes.set(project, index);
    return index;
}

function candidates(buffer, project, receiver, { constructing, indexer, overriding, runCall, exception, using, deserialize, propertyPath } = {}) {
    const index = declarations(buffer, project);
    const { types, namespaces, jsonRecords } = index;
    const imports = project.implicitImports?.length
        ? new Set([...project.implicitImports, ...buffer.imports]) : buffer.imports;
    const visible = new Map(globals.map(entry => [entry.label, entry]));
    for (const ns of imports) {
        for (const [name, entry] of namespaces.get(ns) || []) {
            // A using directive imports the types in a namespace, not its child namespaces.
            if (entry.namespace && ns && ns !== buffer.namespace && !buffer.namespace.startsWith(ns + '.')) continue;
            // A declaration in the enclosing namespace shadows an imported type.
            if (ns !== buffer.namespace && visible.get(name)?.symbol?.namespace === buffer.namespace) continue;
            visible.set(name, entry);
        }
    }

    const { resolve, resultType, lineage, accessible, base } = hierarchy(index, visible, buffer);
    function jsonTarget(type) {
        const value = type.replace(/\s/g, '');
        const item = value.replace(/\[\]\??$/, '');
        const array = item !== value;
        if (jsonScalars.has(item)) return true;
        const [name, args] = splitType(item.replace(/\?$/, ''));
        const target = resolve(name, buffer.namespace);
        if (!target) return false;
        const full = qualify(target.row.namespace, target.row.name);
        if (!args.length && ['System.Int32', 'System.Int64'].includes(full)) return !item.endsWith('?');
        if (!args.length && full === 'System.Text.Json.JsonElement') return true;
        if (jsonRecords.has(full)) {
            if (item.endsWith('?') && target.row.kind === 'struct') return false;
            if (args.length && !/>\??$/.test(item)) return false;
            return jsonContract(target, args, index);
        }
        if (array) return false;
        const [key, entry] = args.map(t => t.replace(/\?$/, ''));
        return full === 'System.Collections.Generic.Dictionary' && args.length === 2 && key === 'string' &&
            (entry === 'string' || resolve(entry, buffer.namespace) === types.get('System.Text.Json.JsonElement'));
    }

    // Offer the closed signature only when the actual record type is known.
    // Synthesizing every possible type argument would make project indexing
    // unbounded and suggest overloads the compiler cannot generate.
    function closedJsonWriter(label, value) {
        const type = argumentType(value, buffer.locals);
        if (!type?.includes('<') || !jsonTarget(type)) return;
        const [name] = splitType(type);
        const target = resolve(name, buffer.namespace);
        if (!target?.row.record) return;
        const full = qualify(target.row.namespace, target.row.name) + type.slice(name.length);
        return jsonWriter(label, target.row, type, full);
    }
    const isByte = (type, namespace) => type === 'byte' || resolve(type, namespace) === types.get('System.Byte');
    const extraScalars = new Set(['bool', 'char', 'sbyte', 'short', 'ushort', 'decimal']);
    function isScalar(type, namespace) {
        if (extraScalars.has(type) || widenings.has(type)) return true;
        const row = resolve(type, namespace)?.row;
        return row?.namespace === 'System' && primitiveTypes.has('System.' + row.name) && row.name !== 'String';
    }
    const validBuffer = (row, args, namespace) => args.length === 1 &&
        ((isSpan(row) || isNativeBuffer(row)) ? isScalar : isByte)(args[0], namespace);

    const sequence = types.get('System.Collections.Generic.IEnumerable');
    const asyncSequence = types.get('System.Collections.Generic.IAsyncEnumerable');
    const grouping = types.get('System.Linq.IGrouping');
    const ordered = types.get('System.Linq.IOrderedEnumerable');
    const lookup = types.get('System.Linq.ILookup');
    function elementType(type, namespace, iteration = false) {
        if (type.endsWith('[]')) return type.slice(0, -2);
        if (type.endsWith('[,]')) return type.slice(0, -3);
        const [name, args] = splitType(type);
        const owner = resolve(name, namespace);
        if (!owner || (isBufferType(owner.row) && !validBuffer(owner.row, args, namespace))) return undefined;
        if (iteration && (owner === sequence || owner === asyncSequence || owner === ordered)) return args[0];
        if (iteration && owner === grouping) return args[1];
        if (iteration && owner === lookup) return 'System.Linq.IGrouping<' + args.join(', ') + '>';
        if (iteration && owner.row.namespace === 'System.Collections.Generic' && owner.row.name === 'Dictionary') {
            // A same-named user struct must not change the dictionary's element type.
            const full = qualify(owner.row.namespace, 'KeyValuePair');
            const pair = !name.includes('.') && resolve('KeyValuePair', namespace) === types.get(full)
                ? 'KeyValuePair' : full;
            return pair + '<' + args.join(', ') + '>';
        }
        const index = owner.members.find(row => row.kind === 'indexer');
        return index && resultType(specialize(index.type, owner.row.typeParams, args), index);
    }

    function indexedType(type, count, namespace) {
        for (let i = 0; type && i < count; i++) type = elementType(type, namespace);
        return type;
    }

    function entriesFor(type, namespace, instance, index = false, throughBase = false) {
        const vector = type.endsWith('[]');
        if (type.endsWith('[,]')) return arrayMembers;
        const family = vector ? [] : lineage(aliases.get(type) || type, namespace);
        const entries = vector ? [...arrayMembers] : [];
        const seen = new Set();
        let element = vector ? type.slice(0, -2) : undefined;
        if (vector && instance && !index &&
            (imports.has('System') || buffer.namespace.startsWith('System.')) &&
            isScalar(element, namespace)) {
            for (const row of arrayExtensions) {
                if (row.name === 'AsMemory' && !isByte(element, namespace)) continue;
                entries.push(member(row, ['T'], [element]));
            }
        }
        for (const { owner, args } of family) {
            if (isBufferType(owner.row) && !validBuffer(owner.row, args, namespace)) continue;
            if (owner === sequence || owner === ordered) element = args[0];
            if (owner === grouping) element = args[1];
            if (owner === lookup) element = 'System.Linq.IGrouping<' + args.join(', ') + '>';
            if (owner.row.namespace === 'System.Collections.Generic' && owner.row.name === 'List') element = args[0];
            if (instance && !index && owner.row.kind === 'enum') {
                entries.push(method('ToString()', 'string'), {
                    ...item('HasFlag', 'Method', 'bool HasFlag(' + type + ' flag)'), type: 'bool',
                    params: [{ name: 'flag', type }]
                });
            }
            for (let row of owner.members) {
                if (isSpan(owner.row) && ['IndexOf', 'IndexOfAnyInRange', 'SequenceEqual'].includes(row.name) &&
                    !isByte(args[0], namespace)) continue;
                if (owner === sequence && row.name !== 'GetEnumerator') continue;
                if ((row.kind === 'indexer') !== index) continue;
                if (instance !== undefined && (row.instance ?? row.kind !== 'method') !== instance) continue;
                if (isAwaitable(owner.row) && row.name === 'Result' && !args.length) continue;
                if (!accessible(row, owner, family, throughBase)) continue;
                if (owner.row.kind === 'delegate') row = invokeMember(row, owner.row, args);
                if (isValueTask(owner.row) && !args.length && (row.name === 'AsTask' || row.name === 'Preserve')) {
                    row = { ...row, type: row.name === 'AsTask' ? 'Task' : 'ValueTask' };
                }
                const entry = member(row, owner.row.typeParams, args);
                if (row.params?.[0]?.type === 'ReadOnlySpan<byte>' &&
                    primitiveTypes.has(qualify(owner.row.namespace, owner.row.name))) {
                    // The integer parser accepts byte arrays and both byte views.
                    entry.byteInput = value => {
                        const type = argumentType(value, buffer.locals) || follow(chain(maskSource(value))).type;
                        if (!type) return false;
                        if (type.endsWith('[]')) return isByte(type.slice(0, -2), buffer.namespace);
                        const [name, args] = splitType(type);
                        const view = resolve(name, buffer.namespace)?.row;
                        return view && isSpan(view) && args.length === 1 && isByte(args[0], buffer.namespace);
                    };
                }
                if (owner.row === jsonSerializer) {
                    entry.validJsonCall = (types, count) => count <= 1 && (!types.length ||
                        (row.name === 'Deserialize' && types.length === 1 && jsonTarget(types[0])));
                    if (row.name !== 'Deserialize') entry.jsonWriter = value => closedJsonWriter(row.name, value);
                }
                if (owner.row.kind === 'enum') entry.kind = 'EnumMember';
                if (isTask(owner.row) && row.name === 'Run') entry.workerType = workerType;
                if (isTask(owner.row) && ['WhenAll', 'WhenAny'].includes(row.name)) entry.taskGroup = taskGroup;
                // The nearest override wins, while distinct overloads remain visible.
                const key = JSON.stringify([entry.label, row.typeParams?.length || 0, entry.params?.map(p => p.type)]);
                if (seen.has(key)) continue;
                seen.add(key);
                if (throughBase && row.dispatch === 'abstract') continue;
                entries.push(entry);
            }
            // Generated overloads have no user-visible method body. F12
            // opens the contract that supplied the positional members.
            if (owner.row === jsonSerializer && !instance && !index) {
                for (const [full, record] of jsonRecords) {
                    if (record.row.typeParams.length) continue;
                    const short = record.row.name;
                    const type = resolve(short, buffer.namespace) === record ? short : full;
                    for (const suffix of ['', '[]']) {
                        for (const label of ['Serialize', 'SerializeToElement'])
                            entries.push(jsonWriter(label, record.row, type + suffix, full + suffix));
                    }
                }
            }
        }
        if (instance && !index && element && imports.has('System.Linq')) {
            for (let row of sequence.members) {
                if (row.name === 'GetEnumerator') continue;
                if (['Average', 'Sum'].includes(row.name) && !row.params.length &&
                    !['int', 'long', 'float', 'double'].includes(element)) continue;
                const prior = entries.find(entry => entry.label === row.name && !entry.element);
                const concrete = row.name === 'Average' && element === 'float' && !row.params.length
                    ? { ...row, type: 'float' } : row;
                const entry = { ...member(concrete, ['T'], [element]), element };
                // List.Count is a property, and Count(...) is a LINQ call.
                if (prior?.kind === 'Property') {
                    if (!prior.callable) prior.callable = entry;
                    else (prior.callable.overloads ||= []).push(entry);
                } else if (!prior) entries.push(entry);
            }
        }
        return entries;
    }

    function delegate(type, namespace) {
        if (resolve(splitType(type)[0], namespace)?.row.kind !== 'delegate') return;
        return entriesFor(type, namespace, true).find(entry => entry.label === 'Invoke');
    }

    function constructor(owner, args, throughBase = false) {
        const [first, ...overloads] = owner.constructors
            // Listener, transaction and stream resources are created by their owners.
            .filter(row => !(row.access === 'internal' &&
                ['System.Net', 'System.IO', 'System.IO.MemoryMappedFiles', 'System.Diagnostics', 'System.Data.Postgres', 'Microsoft.Win32'].includes(row.namespace)))
            .filter(row => accessible(row, owner, [], throughBase))
            .map(row => {
                const { name, typeParams } = owner.row;
                const params = row.params.map(p => ({ name: p.name, type: specialize(p.type, typeParams, args) }));
                const types = args.length ? '<' + args.join(', ') + '>' : parameters(owner.row);
                const signature = name + types + '(' + params.map(p => p.type + ' ' + p.name).join(', ') + ')';
                return { ...item(name, 'Constructor', signature), symbol: row, params, typeParams };
            });
        if (first && isBufferType(owner.row)) first.validTypeArgs = args => validBuffer(owner.row, args, buffer.namespace);
        if (first && owner.row.record && !args.length) first.validTypeArgs = args => args.length === owner.row.typeParams.length;
        return first && { ...first, overloads };
    }

    // A method group takes no arguments. A lambda can call an overload
    // with arguments or return the result of an async operation.
    function workerMethod(entry, values = []) {
        if (entry?.kind !== 'Method') return;
        const matches = [entry, ...(entry.overloads || [])].filter(({ type, symbol, params = [] }) => {
            if (!symbol || symbol.instance || symbol.external || symbol.typeParams?.length) return false;
            if (params.length > 64 || (values && params.length !== values.length)) return false;
            const owner = resolve(splitType(type)[0], symbol.namespace)?.row;
            if (type.endsWith('*') || (owner?.kind === 'struct' && !primitiveTypes.has(qualify(owner.namespace, owner.name)))
                || (isTask(owner) && !symbol.async)) return false;
            return params.every((param, index) => {
                if (!values) return widenings.has(param.type) || ['string', 'bool'].includes(param.type);
                const actual = literalType(values[index]) || visible.get(values[index])?.type;
                if (actual === param.type || widenings.get(actual)?.includes(param.type)) return true;
                const n = integerLiteral(values[index]);
                if (!n || n.value < 0n) return false;
                return (actual === 'int' && (param.type === 'uint' || (param.type === 'byte' && n.value <= 255n)))
                    || (param.type === 'ulong' && ['int', 'long'].includes(actual));
            });
        });
        return matches[values ? bestOverload(matches, values, []) : 0];
    }

    function workerType(argument) {
        const lambda = /^\s*(?:(?:static|async)\s*){0,2}\(\s*\)\s*=>/.exec(argument);
        let target = argument, values = [];
        if (lambda) {
            let body = argument.slice(lambda[0].length).trim();
            if (body.startsWith('{') && body.endsWith('}')) {
                const returns = [...body.matchAll(/\breturn\s+([^;]+);/g)];
                if (!returns.length) return 'void';
                if (returns.length !== 1) return;
                body = returns[0][1].trim();
            }
            body = body.replace(/^await\s+/, '');
            const local = visible.get(body);
            if (local?.kind === 'Variable') return local.type;
            if (body === 'null') return;
            const literal = literalType(body);
            if (literal) return literal;
            // Task.Run unwraps a task returned by a worker lambda, including
            // asynchronous file methods and groups of pending operations.
            const called = chain(body);
            if (called.at(-1)?.called && /(?:Async|^WhenAll|^WhenAny)$/.test(called.at(-1).name)) {
                const result = follow(called).type;
                const [owner, args] = splitType(result || '');
                if (isAwaitable(resolve(owner, buffer.namespace)?.row)) return args[0] || 'void';
            }
            const call = /^([^()]+)\(([^()]*)\)$/.exec(body);
            if (!call) return;
            target = call[1];
            if (call[2].trim()) values = call[2].split(',').map(value => value.trim());
        }
        if (!/^\s*[@\p{L}_][\p{L}\p{N}_]*(?:\s*\.\s*[@\p{L}_][\p{L}\p{N}_]*)*\s*$/u.test(target)) return;
        const parts = chain(target);
        const name = parts.pop().name;
        const entry = follow(parts).entries.get(name);
        if (!lambda && entry?.kind === 'Variable' && entry.type) {
            const [family, args] = splitType(entry.type);
            if (family.endsWith('Action') && !args.length) return 'void';
            if (family.endsWith('Func') && args.length === 1) return args[0];
        }
        const method = workerMethod(entry, values);
        if (method?.symbol.async) return splitType(resultType(method.type, method.symbol))[1][0] || 'void';
        if (method) return resultType(method.type, method.symbol);
    }

    // A homogeneous set of Task<T> handles selects the generic operation.
    // Mixed handles use the plain Task overload, even for numeric results.
    function taskGroup(values, scope = visible) {
        if (values.length === 1 && /^\[[\s\S]*\]$/.test(values[0])) {
            values = argumentsAt(values[0], values[0], 0);
        }
        const results = new Set();
        let sequence = false;
        for (const value of values) {
            if (!value || value === 'null' || value === 'default') continue;
            const array = /^new\s+([\w.]+(?:<[^;{}]*?>)?)\s*\[/.exec(value);
            let type = array ? array[1] + '[]' : follow(chain(value), false, scope).type;
            if (!type) return;
            if (values.length === 1) {
                const element = elementType(type, buffer.namespace, true);
                if (element) {
                    sequence = !type.endsWith('[]');
                    type = element;
                }
            }
            const [name, args] = splitType(type);
            if (!isTask(resolve(name, buffer.namespace)?.row)) return;
            results.add(args[0]);
        }
        return { result: results.size === 1 ? results.values().next().value : undefined, sequence };
    }

    function follow(parts, index = false, scope = visible) {
        let entries = scope;
        let type, path = '';
        const missing = { entries: new Map() };
        for (const part of parts) {
            if (part.cast) {
                if (!resolve(splitType(part.cast)[0], buffer.namespace)) return missing;
                type = indexedType(part.cast, part.indexed, buffer.namespace);
                if (!type) return missing;
                const items = entriesFor(type, buffer.namespace, true, index && parts.at(-1) === part);
                entries = new Map();
                for (const entry of items) insert(entries, entry);
                continue;
            }
            const { name, indexed, called, generic } = part;
            path = qualify(path, name);
            const builtin = members.get(path.replace(/^System\./, ''));
            let current = name === '"' ? { type: 'string' } : entries.get(name);
            if (!current && parts[0] === part && /^\d/.test(name)) current = { type: literalType(name) };
            if (builtin && !current?.symbol) {
                if (part.pattern) return missing;
                entries = new Map(builtin.map(entry => [entry.label, entry]));
                continue;
            }
            // Keep inferring chains in a scratch buffer before the import is typed.
            if (!current && path === 'File') current = namespaces.get('System.IO').get('File');
            if (!current) return missing;
            if (current.namespace) {
                entries = namespaces.get(current.namespace);
                continue;
            }
            if (called && current.callable) current = current.callable;
            const alias = current.kind === 'Keyword' && aliases.get(name);
            const isType = alias || current.kind === 'Class' || current.kind === 'Interface' || current.kind === 'Struct'
                || current.kind === 'Enum' || current.kind === 'Function';
            if (part.pattern && isType && !called) return missing;
            if (current.kind === 'Method' && !called) return missing;
            if (called && current.validJsonCall) {
                const text = '(' + part.argument + ')';
                if (!current.validJsonCall(splitType(generic)[1], argumentsAt(text, text, 0).length)) return missing;
            }
            if (generic && current.overloads) current = overloads(current, generic)[0];
            else if (called && current.overloads?.length && !current.taskGroup && !current.workerType && !current.validJsonCall) {
                const text = '(' + part.argument + ')';
                const callArgs = argumentsAt(text, text, 0);
                const plain = [current, ...current.overloads].filter(o => !o.symbol?.typeParams?.length);
                if (plain.length > 1 && plain.some(o => o.type !== plain[0].type)) {
                    current = plain[bestOverload(plain, callArgs, buffer.locals)];
                } else if (callArgs.length) {
                    const all = [current, ...current.overloads];
                    current = all[bestOverload(all, callArgs, buffer.locals)];
                }
            }
            if (!alias && !current.type && current.kind !== 'Variable') return missing;
            type = alias || current.type || current.detail;
            if (called && !isType && current.kind !== 'Method') {
                const invoke = delegate(type, current.symbol?.namespace);
                if (invoke) type = invoke.type;
            }
            if (generic && isType) type += generic;
            if (generic && current.kind === 'Method') {
                type = specialize(type, current.symbol?.typeParams, splitType(generic)[1]);
                if (current.validJsonCall) type = type.replace(/\?$/, '');
            } else if (called && !generic && current.kind === 'Method' && current.symbol?.typeParams?.length === 1 && !current.element) {
                const tParam = current.symbol.typeParams[0];
                const text = '(' + part.argument + ')';
                const firstArg = splitNamedArgument(argumentsAt(text, text, 0)[0] || '').expr;
                const cleanArg = firstArg.replace(/^(?:ref|in)\s+/, '').trim();
                const firstParamType = (current.params?.[0]?.type || '').replace(/^(?:params|ref|in)\s+/, '').replace(/\[\]$/, '');
                const argType = cleanArg && (literalType(cleanArg) || scope.get(cleanArg)?.type || follow(chain(cleanArg), false, scope).type);
                if (argType) {
                    if (firstParamType === tParam) {
                        type = specialize(type, [tParam], [argType]);
                    } else {
                        const [pHead, pArgs] = splitType(firstParamType);
                        const [aHead, aArgs] = splitType(argType);
                        if (pArgs.length === 1 && pArgs[0] === tParam && aArgs.length === 1 && pHead.endsWith(aHead.split('.').pop())) {
                            type = specialize(type, [tParam], [aArgs[0]]);
                        }
                    }
                }
            }
            if (!generic && current.element && ['Select', 'SelectMany', 'GroupBy', 'CountBy', 'ToLookup', 'ToDictionary'].includes(name)) {
                const text = '(' + part.argument + ')';
                const selectors = argumentsAt(text, text, 0);
                const option = [current, ...(current.overloads || [])].find(e => e.params.length === selectors.length);
                if (option) {
                    const outputs = selectors.map(arg => {
                        const selector = /^\s*\(?\s*([@\p{L}\p{N}_]+)\s*\)?\s*=>\s*(.+)$/su.exec(arg);
                        if (!selector) return;
                        const local = new Map(scope);
                        local.set(selector[1], { type: current.element });
                        const value = selector[2].trim();
                        const projected = literalType(value) || follow(chain(value), false, local).type;
                        return projected && name === 'SelectMany' ? elementType(projected, buffer.namespace, true) : projected;
                    });
                    type = specialize(option.type, option.symbol.typeParams, outputs);
                }
            }
            if (!generic && name === 'Repeat' && current.symbol?.namespace === 'System.Linq') {
                const argument = part.argument.split(',')[0].trim();
                const value = literalType(argument) || scope.get(argument)?.type;
                if (value) type = specialize(type, ['T'], [value]);
            }
            if (current.workerType) {
                const result = current.workerType(part.argument);
                if (!result) return missing;
                type = result === 'void' ? 'Task' : 'Task<' + result + '>';
            }
            if (!generic && current.taskGroup) {
                const text = '(' + part.argument + ')';
                const shape = taskGroup(argumentsAt(text, text, 0), scope);
                if (shape?.result) {
                    const typed = current.overloads.find(entry => entry.symbol.typeParams.length);
                    type = specialize(typed.type, typed.symbol.typeParams, [shape.result]);
                }
            }
            type = indexedType(resultType(type, current.symbol), indexed, current.symbol?.namespace);
            if (!type) return missing;
            if (part.indicesAfterAwait !== undefined) {
                const [task, args] = splitType(type);
                if (!isAwaitable(resolve(task, current.symbol?.namespace)?.row) || args.length !== 1) return missing;
                type = indexedType(args[0], part.indicesAfterAwait, current.symbol?.namespace);
                if (!type) return missing;
            }
            // Each step in an extended property pattern implicitly tests for null.
            if (part.pattern) type = type.replace(/\?$/, '');
            const items = entriesFor(type, current.symbol?.namespace, !isType || called,
                index && parts.at(-1) === part, current.throughBase);
            entries = new Map();
            for (const entry of items) {
                if (part.pattern && (entry.symbol?.unreadable ||
                    (entry.kind !== 'Property' && entry.kind !== 'Field'))) continue;
                insert(entries, entry);
            }
        }
        return { entries, type };
    }

    function groupedQuery(text) {
        const query = /^from\s+(\S+)\s+in\s+(.+?)\s+(?:(?:where|orderby)\s+.+?\s+)?group\s+(.+?)\s+by\s+(.+)$/su.exec(text);
        if (!query || !imports.has('System.Linq')) return;
        const input = follow(chain(query[2])).type;
        const element = input && elementType(input, buffer.namespace, true);
        if (!element) return;
        const scope = new Map(visible);
        scope.set(query[1], { type: element });
        const result = value => literalType(value) || follow(chain(value), false, scope).type;
        const key = result(query[4]), item = result(query[3]);
        if (key && item) return 'System.Collections.Generic.IEnumerable<System.Linq.IGrouping<' + key + ',' + item + '>>';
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
            const current = types.get(type);
            const self = { ...item('this', 'Keyword', type), type, symbol: current?.row };
            if ((current?.row.record || current?.row.kind === 'class') && buffer.activeMethod?.kind === 'constructor') {
                const choices = current.constructors.filter(row => row !== buffer.activeMethod &&
                    !(current.row.kind === 'struct' && !row.params.length && row.offset === current.row.offset
                        && current.members.some(m => m.name === 'Deconstruct')));
                self.initializer = constructor({ ...current, constructors: choices }, current.row.typeParams);
            }
            visible.set('this', self);
            if (base) {
                visible.set('base', { ...item('base', 'Keyword', base.type), type: base.type, symbol: base.owner.row,
                    throughBase: true, initializer: constructor(base.owner, base.args, true) });
            }
        }
    } else if (!buffer.namespace) {
        for (const row of [...project, ...buffer.rows]) {
            if (!row.owner && !row.namespace && row.kind === 'method') {
                insert(visible, member(row, [], []));
            }
        }
    }
    // Preserve the deconstruction shape of a simple record or key/value pair.
    // Leave general best-common-type inference to the compiler.
    function seededArray(seed) {
        const element = seed.type || visible.get(seed.local)?.type;
        const [name, args] = splitType(element || '');
        const owner = resolve(name, buffer.namespace);
        if (owner?.row.record || (args.length === 2 && owner === types.get('System.Collections.Generic.KeyValuePair')))
            return element + '[]';
    }

    // Resolve the receiver once, before any name in this pattern enters scope.
    // Leave ambiguous overloads to the compiler.
    function deconstruct({ value, iteration, count, arraySeed }) {
        const parts = chain(value);
        if (!parts.length || !/^(?:new\s+)?$/.test(value.slice(0, parts[0].start))) return;
        let methods;
        if (iteration) {
            const type = arraySeed ? seededArray(arraySeed) : follow(parts).type;
            const element = type && elementType(type, buffer.namespace, true);
            if (!element) return;
            methods = entriesFor(element, buffer.namespace, true).filter(entry => entry.label === 'Deconstruct');
        } else {
            const entry = follow(parts).entries.get('Deconstruct');
            if (!entry) return;
            methods = overloads(entry);
        }
        const matches = methods.filter(entry => entry.kind === 'Method' && entry.type === 'void' &&
            !entry.symbol.typeParams?.length && entry.params.length === count &&
            entry.params.every(p => p.type.startsWith('out ')));
        if (matches.length !== 1) return;
        return matches[0].params.map(p => resultType(p.type.slice(4), matches[0].symbol));
    }
    let pattern, outputs;
    for (const row of buffer.locals) {
        let type = row.type;
        if (row.arraySeed) {
            type = seededArray(row.arraySeed) || type;
        } else if (row.pattern) {
            if (row.pattern !== pattern) {
                pattern = row.pattern;
                outputs = deconstruct(pattern);
            }
            if (!outputs) continue;
            type = outputs[row.position];
        } else if (row.out !== undefined) {
            const call = activeCall(buffer.code, row.out);
            if (call) {
                const parts = chain(buffer.code.slice(0, call.end));
                const name = parts.pop()?.name;
                const method = follow(parts).entries.get(name);
                if (method?.params) {
                    const values = argumentsAt(buffer.source, buffer.code, call.open);
                    const options = overloads(method, call.generic);
                    const selected = options[bestOverload(options, values, buffer.locals)];
                    const argsUpTo = argumentsAt(buffer.source, buffer.code, call.open, row.offset);
                    const label = splitNamedArgument(argsUpTo.at(-1) || '').name;
                    const index = label
                        ? selected.params.findIndex(p => (p.name?.startsWith('@') ? p.name.slice(1) : p.name) === label)
                        : argsUpTo.length - 1;
                    const param = selected.params[index]?.type;
                    if (param?.startsWith('out ')) {
                        const value = specialize(param.slice(4), selected.symbol.typeParams, splitType(call.generic)[1]);
                        type = resultType(value, selected.symbol);
                    }
                }
            }
        } else if (row.initializer?.startsWith('from ')) {
            type = groupedQuery(row.initializer) || type;
        } else if (row.initializer) {
            const asMatch = /\bas\s+(@?[\p{L}_][\p{L}\p{N}_.]*(?:\s*<[^;{}()]+>)?)\s*\??\s*!?\s*$/u.exec(row.initializer);
            const castMatch = !asMatch && /^\(\s*(@?[\p{L}_][\p{L}\p{N}_.]*(?:\s*<[^;{}()]+>)?)\s*\)\s*[\p{L}_@("]/u.exec(row.initializer);
            const explicitCast = (asMatch || castMatch)?.[1]?.replace(/\s/g, '');
            if (explicitCast && resolve(splitType(explicitCast)[0], buffer.namespace)) {
                type = explicitCast;
            } else {
                const literal = literalType(row.initializer);
                if (literal && row.initializer !== 'null') type = literal;
                const parts = chain(row.initializer);
                const prefix = row.initializer.slice(0, parts[0]?.start).trim();
                const awaited = /^await\b/.test(prefix);
                const rest = awaited ? prefix.slice('await'.length).trim() : prefix;
                if (parts.length && (!rest || (rest === 'new' && parts.some(part => part.called)))) {
                    if (awaited) parts.at(-1).indicesAfterAwait = 0;
                    const result = follow(parts).type;
                    if (result) type = row.iteration ? elementType(result, buffer.namespace, true) || type : result;
                }
            }
        }
        // The same inferred local type participates in overload ranking.
        row.type = type;
        visible.set(row.name, { ...item(row.name, 'Variable', type), type, symbol: row });
    }
    function parameterTypes(at) {
        const assignment = /([@\p{L}\p{N}_]+)\s*=\s*(?:static\s*)?$/u.exec(buffer.code.slice(0, at));
        if (assignment) {
            const target = visible.get(assignment[1]);
            return target?.type && delegate(target.type, target.symbol?.namespace)?.params.map(p => p.type);
        }
        const call = activeCall(buffer.code, at);
        if (!call) return;
        const parts = chain(buffer.code.slice(0, call.end));
        const name = parts.pop()?.name;
        const method = follow(parts).entries.get(name);
        const entry = method?.callable || method;
        if (!entry) return;
        const argsUpTo = argumentsAt(buffer.source, buffer.code, call.open, at + 1);
        const label = splitNamedArgument(argsUpTo.at(-1) || '').name;
        const argument = argsUpTo.length - 1;
        for (const option of [entry, ...(entry.overloads || [])]) {
            const pIdx = label
                ? (option.params?.findIndex(p => (p.name?.startsWith('@') ? p.name.slice(1) : p.name) === label) ?? -1)
                : argument;
            const type = option.params?.[pIdx]?.type;
            if (!type) continue;
            const invoke = delegate(type, option.element ? 'System' : option.symbol?.namespace);
            if (invoke) return invoke.params.map(p => p.type);
        }
    }
    const inputType = source => {
        const result = follow(chain(source)).type;
        return result && elementType(result, buffer.namespace, true);
    };
    for (const row of parametersAt(buffer.code, buffer.offset, parameterTypes, inputType)) {
        visible.set(row.name, { ...item(row.name, 'Variable', row.type), type: row.type, symbol: row });
    }
    const parts = receiver ? chain(receiver) : [];
    if (receiver && !parts.length) return [];
    if (propertyPath) {
        if (!parts.length) return [];
        parts.at(-1).pattern = true;
        for (const name of propertyPath) parts.push({ name, pattern: true });
        return [...follow(parts).entries.values()];
    }
    let result = [...follow(parts, indexer).entries.values()];
    if (deserialize && follow(chain(deserialize)).entries.get('Deserialize')?.validJsonCall) {
        return result.filter(entry => entry.kind === 'Module' ||
            entry.type === 'System.Collections.Generic.Dictionary' ||
            (entry.kind === 'Keyword' && jsonScalars.has(entry.label)) ||
            (entry.symbol && typeKinds.has(entry.symbol.kind) && (jsonRecords.has(entry.type) || jsonTarget(entry.type))));
    }
    const containsType = (entry, predicate) => [...types.keys()].some(type =>
        type.startsWith(entry.namespace + '.') && predicate(type));
    if (using) {
        // Only a synchronous declaration can also be a namespace import.
        // The parenthesized form accepts an existing resource as well.
        const contract = using.awaited ? 'IAsyncDisposable' : 'IDisposable';
        const matches = type => type === contract || type === 'System.' + contract;
        const disposable = type => lineage(type, buffer.namespace).some(({ type, owner }) =>
            matches(type) || owner.row.interfaces?.some(matches) || (!using.awaited && owner.row.comImport));
        return result.filter(entry => {
            if (entry.kind === 'Module') return !using.awaited || containsType(entry, disposable);
            if (receiver && !using.awaited) return false;
            if (entry.label === 'var') return true;
            if (entry.kind !== 'Class' && entry.kind !== 'Interface' &&
                !(using.grouped && entry.kind === 'Variable')) return false;
            return entry.type && disposable(entry.type);
        });
    }
    if (exception) {
        const throwable = type => lineage(type, '').some(base => base.type === 'System.Exception');
        result = result.filter(entry => entry.kind === 'Module' ? containsType(entry, throwable)
            : entry.kind === 'Class' && entry.type && throwable(entry.type));
    }
    if (runCall) {
        const target = chain(buffer.code.slice(0, runCall.end));
        if (target.pop()?.name === 'Run' && follow(target).entries.get('Run')?.workerType) {
            const lambda = /^\s*(?:(?:static|async)\s*){0,2}\(\s*\)\s*=>/.test(buffer.code.slice(runCall.open + 1));
            return result.flatMap(entry => ['Module', 'Class', 'Struct'].includes(entry.kind) || (lambda && entry.kind === 'Variable')
                ? entry : workerMethod(entry, lambda ? null : []) || []);
        }
    }
    if (!constructing) {
        for (const entry of result) {
            if (entry.type && ['Variable', 'Property', 'Field'].includes(entry.kind)) {
                const invoke = delegate(entry.type, entry.symbol?.namespace);
                if (invoke) entry.callable = { ...invoke, detail: invoke.detail.replace(' Invoke(', ' ' + entry.label + '(') };
            }
        }
        return result;
    }
    return result.flatMap(entry => {
        if (entry.kind === 'Module') return entry;
        if (entry.kind === 'Keyword' && /^(byte|char|int|uint|long|ulong|float|double|string|bool)$/.test(entry.label)) return entry;
        const comInterface = entry.kind === 'Interface' && entry.symbol?.comImport && entry.symbol?.coClass;
        if (!comInterface && (!['Class', 'Struct', 'Enum'].includes(entry.kind) || !entry.symbol || entry.symbol.static || entry.symbol.abstract)) return [];
        if (primitiveTypes.has(entry.type)) return [];
        if (comInterface) return { ...item(entry.label, 'Constructor', entry.label + '()'), symbol: entry.symbol, params: [] };
        const owner = types.get(entry.type);
        return owner.constructors.length ? constructor(owner, isByteOnly(owner.row) ? ['byte'] : []) || [] : entry;
    });
}

// At the start of an initializer assignment, offer only members that
// can be set here. Keep ordinary lookup for expressions on the right.
function initializerProperties(left, buffer, project) {
    if (!left.endsWith('{') && !left.endsWith(',')) return;
    const open = left.lastIndexOf('{');
    if (open < 0) return;
    const body = left.slice(open + 1);
    if (/[};]/.test(body)) return;
    const before = left.slice(0, open).trimEnd();
    const copy = /\s+with$/.exec(before);
    const receiver = copy ? before.slice(0, copy.index) : before;
    const parts = chain(receiver);
    if (!parts.length || (!copy && !/\bnew\s*$/.test(receiver.slice(0, parts[0].start)))) return;
    const previous = argumentsAt(left, left, open);
    if (previous.pop()) return; // Still inside a nested call.
    const assigned = new Set(previous.map(pair => pair.split('=', 1)[0].trim()));
    const target = copy || parts.at(-1).called ? receiver : receiver + '()';
    const members = candidates(buffer, project, target);
    const property = members.find(entry => entry.symbol?.setter === 'init' || (!copy && entry.symbol?.required))?.symbol;
    const member = property || members.find(entry => ['field', 'property'].includes(entry.symbol?.kind))?.symbol;
    if (!member) return;
    const type = declarations(buffer, project).types.get(qualify(member.namespace, member.owner))?.row;
    if (type?.record) {
        return members.filter(({ symbol, label }) => !assigned.has(label) &&
            ((symbol?.kind === 'property' && ['init', 'public'].includes(symbol.setter)) ||
                (symbol?.kind === 'field' && symbol.setter !== 'constructor')));
    }
    if (type?.kind === 'struct' && !/^System(?:\.|$)/.test(type.namespace)) {
        return members.filter(({ symbol, label }) => symbol?.kind === 'field' && !assigned.has(label));
    }
    if (!property || copy) return;
    return members.filter(({ symbol, label }) => !assigned.has(label) &&
        (symbol?.setter === 'init' || (!copy && (symbol?.setter === 'public' || symbol?.kind === 'field'))));
}

// Walk out from a member name on the masked source. Only an untyped
// 'is [not] {' can anchor a pattern. A ':' starts an ordinary value lookup
// unless it introduces another property clause.
function propertyPattern(left) {
    if (!/[{,.]$/.test(left)) return;
    let path = [];
    while (path.length <= 64) {
        if (left.endsWith('.')) {
            const key = /[{,]\s*((?:@?[\p{L}_][\p{L}\p{N}_]*\s*\.\s*)+)$/u.exec(left);
            if (!key) return;
            path = key[1].replace(/\s/g, '').slice(0, -1).split('.').concat(path);
            left = left.slice(0, key.index + 1);
        }
        let open = left.length - 1;
        if (left[open] === ',') {
            // Skip earlier subpatterns, including completed nested clauses.
            let depth = 0;
            while (--open >= 0) {
                const c = left[open];
                if (c === ';' || c === '[' || c === ']') return;
                if (c === '}' || c === ')') depth++;
                if (c === '{' || c === '(') {
                    if (!depth) break;
                    depth--;
                }
            }
        }
        if (left[open] !== '{') return;
        const before = left.slice(0, open).trimEnd();
        const test = /(?<![@.\p{L}\p{N}_])is(?:\s+not)?$/u.exec(before);
        if (test) return { receiver: before.slice(0, test.index).trimEnd(), path };
        const nested = /:\s*(?:not)?$/.exec(before);
        if (!nested) return;
        // Reuse the extended path reader for both Buyer.Name and Buyer: { Name }.
        left = before.slice(0, nested.index).trimEnd() + '.';
    }
}

function lookup(buffer, offset, project, exact) {
    const prefix = buffer.code.slice(0, offset);
    const word = /(?<![@\p{L}\p{N}_])[@\p{L}\p{N}_]*$/u.exec(prefix)[0];
    const left = prefix.slice(0, offset - word.length).trimEnd();
    const receiver = left.endsWith('.') ? left.replace(/[?!]?\.$/, '').trimEnd() : undefined;
    const target = !exact && /\.\s*Deserialize\s*<\s*(?:[@\p{L}\p{N}_]+\s*\.\s*)*$/u.exec(left);
    const deserialize = target && left.slice(0, target.index).trimEnd();
    const constructing = /\bnew(?:\s+[\p{L}\p{N}_@.]+)?$/u.test(left);
    const overriding = !exact && !receiver && /\boverride(?:\s+[\p{L}\p{N}_@.<>[\],]+)?$/u.test(left);
    const runCall = /\bRun\s*\((?:\s*(?:static\s*)?\(\s*\)\s*=>)?[@\p{L}\p{N}_.\s]*$/u.test(left)
        && activeCall(buffer.code, offset);
    const exception = !exact && /\b(?:catch\s*\(\s*|throw\s+new\s*)(?:[\p{L}\p{N}_@.]+\.)?$/u.test(left);
    const using = !exact && /\b(?:(?<awaited>await)\s+)?using(?:(?<grouped>\s*\()|\s+[\p{L}\p{N}_@.]+)?$/u.exec(left)?.groups;
    const pattern = propertyPattern(left);
    let entries = pattern ? candidates(buffer, project, pattern.receiver, { propertyPath: pattern.path }) :
        initializerProperties(left, buffer, project) ??
        candidates(buffer, project, receiver, { constructing, overriding, runCall, exception, using, deserialize });
    if (!exact && /\bclass\s+[^{};:]+:[^{};]*$/u.test(left)) {
        entries = entries.filter(e => e.kind === 'Module' || e.kind === 'Interface' ||
            (e.kind === 'Class' && e.symbol && e.label !== buffer.owner && !e.symbol.sealed && !e.symbol.static));
    }
    if (exact) {
        const tail = /^[@\p{L}\p{N}_]*/u.exec(buffer.code.slice(offset))[0];
        const name = word + tail;
        if ((name === 'base' || name === 'this') && /^\s*\(/.test(buffer.code.slice(offset + tail.length))) {
            const init = entries.find(entry => entry.label === name)?.initializer;
            if (init) return [init];
        }
        return entries.filter(entry => entry.label === name);
    }
    return entries.filter(entry => entry.label.toLowerCase().startsWith(word.toLowerCase()));
}

function scanAt(source, offset, allowLiteral = false) {
    return typeof source === 'string' ? scan(source, offset, allowLiteral) : source.scanAt(offset, allowLiteral);
}

function complete(source, offset, project = []) {
    const buffer = scanAt(source, offset);
    if (!buffer) return [];
    return lookup(buffer, offset, project, false).map(({ label, kind, detail }) => item(label, kind, detail));
}

function indexer(buffer, offset, project) {
    const receiver = buffer.code.slice(0, offset).trimEnd().replace(/\?$/, '');
    return candidates(buffer, project, receiver, { indexer: true }).find(entry => entry.kind === 'Indexer');
}

// Resolve simple member arguments only when arity cannot distinguish two
// overloads, e.g. CopyToAsync(output, size) and CopyToAsync(output, stop.Token).
function callOverload(options, args, buffer, project) {
    if (args[0]) {
        const bytes = options.findIndex(entry => entry.byteInput?.(args[0]));
        if (bytes >= 0) return bytes;
    }
    const matching = options.filter(entry => entry.params?.length === args.length);
    if (matching.length < 2) return bestOverload(options, args, buffer.locals);
    const locals = [...buffer.locals];
    for (const rawValue of args) {
        const value = splitNamedArgument(rawValue).expr;
        const member = /^([@\p{L}_][\p{L}\p{N}_@]*)\s*\.\s*([@\p{L}_][\p{L}\p{N}_@]*)$/u.exec(value);
        if (!member) continue;
        const property = candidates(buffer, project, member[1]).find(entry => entry.label === member[2]);
        if (property?.type && ['Property', 'Field'].includes(property.kind)) {
            locals.push({ name: value, type: property.type });
        }
    }
    return bestOverload(options, args, locals);
}

// Hover and navigation must select the same overload and declaring type,
// including inherited members on the inferred receiver.
function entryAt(source, offset, project = []) {
    const buffer = scanAt(source, offset);
    if (!buffer) return;
    // Positional properties are declared outside a class body. Do not
    // expose them as locals just to resolve a hover on the declaration.
    const property = buffer.rows.find(row => row.kind === 'property' && row.setter &&
        row.offset <= offset && offset <= row.offset + row.name.length);
    if (property) return member(property, [], []);
    if (buffer.code[offset] === '[') {
        const target = indexer(buffer, offset, project);
        if (target) {
            const options = overloads(target);
            const args = argumentsAt(buffer.source, buffer.code, offset);
            return options[bestOverload(options, args, buffer.locals)];
        }
    }
    const [entry] = lookup(buffer, offset, project, true);
    if (!entry?.overloads?.length) return entry;
    const suffix = /^[@\p{L}\p{N}_]*\s*(?:(<[^;()]+>)\s*)?\(/u.exec(buffer.code.slice(offset));
    if (!suffix) return entry;
    const args = argumentsAt(buffer.source, buffer.code, offset + suffix[0].length - 1);
    const types = splitType(suffix[1] || '')[1];
    if (entry.validTypeArgs && !entry.validTypeArgs(types)) return;
    if (entry.validJsonCall && !entry.validJsonCall(types, args.length)) return;
    const options = overloads(entry, suffix[1], args);
    const selected = options[callOverload(options, args, buffer, project)];
    if (types.length && (entry.validJsonCall || entry.kind === 'Constructor'))
        return { ...selected, detail: specialize(selected.detail, selected.typeParams || selected.symbol.typeParams, types) };
    return selected;
}

function definition(source, offset, project = []) {
    return entryAt(source, offset, project)?.symbol;
}

function hover(source, offset, project = []) {
    const entry = entryAt(source, offset, project);
    if (!entry || entry.kind === 'Keyword') return;
    const { detail, kind, label, symbol } = entry;
    if (kind === 'Module') return 'namespace ' + entry.namespace;
    if (kind === 'Variable') return detail + ' ' + label;
    if (symbol?.owner && (kind === 'Property' || kind === 'Field')) {
        return detail + ' ' + qualify(symbol.namespace, symbol.owner) + '.' + label;
    }
    return detail;
}

function signatureHelp(source, offset, project = []) {
    const buffer = scanAt(source, offset, true);
    if (!buffer) return null;
    const call = activeCall(buffer.code, offset);
    if (!call) return null;
    let entry = buffer.code[call.open] === '[' ? indexer(buffer, call.open, project)
        : lookup(buffer, call.end, project, true)[0];
    entry = entry?.callable || entry;
    if (!entry?.params) return null;
    const values = argumentsAt(buffer.source, buffer.code, call.open, offset);
    const types = splitType(call.generic)[1];
    if (entry.validTypeArgs && !entry.validTypeArgs(types)) return null;
    if (entry.validJsonCall && !entry.validJsonCall(types, values.length)) return null;
    const options = overloads(entry, call.generic, values);
    const signatures = options.map(option => {
        const names = option.typeParams || option.symbol?.typeParams;
        const label = specialize(option.detail, names, types);
        const parameters = option.params.map(p => ({
            label: (specialize(p.type, names, types) + ' ' + p.name).trim()
        }));
        return { label, parameters };
    });
    const activeSignature = callOverload(options, values, buffer, project);
    const params = options[activeSignature].params;
    const activeLabel = splitNamedArgument(values.at(-1) || '').name;
    const namedIndex = activeLabel
        ? params.findIndex(p => (p.name?.startsWith('@') ? p.name.slice(1) : p.name) === activeLabel)
        : -1;
    const activeParameter = namedIndex >= 0 ? namedIndex
        : params.at(-1)?.type.startsWith('params ')
            ? params.length - 1 : Math.max(0, values.length - 1);
    return { signatures, activeSignature, activeParameter };
}

function resolveCall(source, openOffset, project = []) {
    const buffer = scanAt(source, openOffset + 1, true);
    if (!buffer) return null;
    const call = activeCall(buffer.code, openOffset + 1);
    if (!call || call.open !== openOffset || buffer.code[call.open] !== '(') return null;
    let entry = lookup(buffer, call.end, project, true)[0];
    entry = entry?.callable || entry;
    if (!entry?.params) return null;
    const values = argumentsAt(buffer.source, buffer.code, call.open);
    const types = splitType(call.generic)[1];
    if (entry.validTypeArgs && !entry.validTypeArgs(types)) return null;
    if (entry.validJsonCall && !entry.validJsonCall(types, values.length)) return null;
    const options = overloads(entry, call.generic, values);
    const activeSignature = callOverload(options, values, buffer, project);
    const selected = options[activeSignature];
    if (!selected?.params) return null;
    const names = selected.typeParams || selected.symbol?.typeParams;
    const params = selected.params.map(p => ({
        name: p.name,
        type: specialize(p.type, names, types).trim(),
        optional: Boolean(p.optional)
    }));
    return { entry: selected, params, calleeName: selected.label };
}

module.exports = { complete, definition, hover, signatureHelp, entryAt, candidates, declarations, resolveCall, libraryFileSet };
