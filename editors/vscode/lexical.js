'use strict';

// The active buffer can be syntactically incomplete. Keep offsets in UTF-16,
// mask comments and strings, then collect simple declarations near the cursor.
const { argumentsAt } = require('./calls');
const { splitType } = require('./types');
const identifier = String.raw`@?[\p{L}_][\p{L}\p{N}_]*`;
const qualified = String.raw`${identifier}(?:\.${identifier})*`;
const generic = String.raw`<(?:[\p{L}\p{N}_@.,?\s\[\]]|<[^;{}<>]*>)+>`;
const typeName = qualified + '(?:' + generic + ')?';
// Recover at the next declaration if an edit removed a closing parenthesis.
const recordFields = String.raw`(?:(?!\b(?:namespace|class|struct|interface|enum|record|delegate|var)\s+${identifier})[^();{}])*`;
const declarations = new RegExp(
    '[{};]|\\b(?:global\\s+)?(using|namespace)\\s+(' + qualified + ')\\s*([;{])|' +
    '(?<![.@\\p{L}\\p{N}_])var\\s*\\(\\s*(' + identifier + '(?:\\s*,\\s*' + identifier +
    ')+)\\s*\\)\\s*(=(?![=>])|in\\b)|' +
    '(?<![.@\\p{L}\\p{N}_])((?:(?:public|internal|private|protected|static|extern|unsafe|' +
    'abstract|virtual|override|sealed|async|const|in|ref|out|params|required|readonly)\\s+)*)' +
    '(?:record\\s+(?:(?:class|struct)\\s+)?(' + identifier + ')(?:\\s*' + generic + ')?\\s*\\(' + recordFields + '\\)?|' +
    '(' + typeName + '(?:\\s*\\[\\s*,?\\s*\\]|\\*|\\s*\\?)?)\\s+(' + identifier + ')(' + generic +
    ')?\\s*(?=[=(;,){:\\[]|\\bin\\b)|(' + identifier + ')\\s*(?=\\())|' +
    String.raw`\bdelegate\s+(?<result>${typeName}(?:\[\])?)\s+(?<delegate>${identifier})` +
    String.raw`(?<params>${generic})?\s*\((?<args>[^();{}]*)\)\s*;`, 'gu');
const enumMember = new RegExp(String.raw`(?:^|,)\s*(${identifier})`, 'gu');
const positional = new RegExp(String.raw`^\s*(${typeName})(\s*\?)?(\s*\[\s*\](?:\s*\?)?)?\s+(${identifier})\s*$`, 'u');
const typeParameter = new RegExp('^' + identifier + '$', 'u');
const scalar = /^(?:bool|char|sbyte|byte|short|ushort|int|uint|long|ulong|float|double|decimal|nint|nuint|string)$/;
const creation = new RegExp('^=\\s*new\\b\\s*(' + typeName + ')?\\s*(\\[)?', 'u');
const implicitElement = new RegExp('^\\[\\s*\\]\\s*\\{\\s*(?:(' + identifier + ')\\s*(?=[,}]|with\\s*\\{)|' +
    'new\\s+(' + typeName + ')\\s*(?=[({]))', 'u');
const inlineArray = new RegExp('^\\s*new\\b\\s*(' + typeName + ')?\\s*' +
    '(\\[\\s*\\]\\s*\\{(?:[^{};]|\\{[^{};]*\\})*\\})\\s*\\)', 'u');

function arraySeed(text) {
    const first = implicitElement.exec(text);
    if (first) return { local: first[1], type: first[2] };
}

const reserved = new Set(('using namespace new stackalloc return if else for foreach while in break continue ref out checked unchecked ' +
    'try catch finally throw await switch case default do is as typeof delegate from where select group by orderby ascending descending let join on equals into').split(' '));

// Keep a quote as the receiver token for a string. Inside an interpolation,
// expose only the expression containing the cursor. Other holes and escaped
// braces must not change the scope stack or the active call's argument count.
function maskSource(source, offset = -1, allowLiteral = false) {
    const token = /(?:^|(?<=[\r\n]))[ \t]*#[ \t]*(?:if|elif|else|endif|define|undef|region|endregion|error|warning)\b[^\r\n]*|\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|\$+"""+|"""+|(?:\$@?|@\$)"|@"(?:""|[^"])*(?:"|$)|"(?:\\[^\r\n]|[^"\\\r\n])*(?:"|\\?(?=\r|\n|$))|[{}]/gu;
    const code = source.split('');
    let inside = false;
    function hide(start, end, closed, comment = false) {
        if (offset > start && (offset < end || (offset === end && !closed))) {
            inside ||= !allowLiteral || comment;
        }
        code.fill(' ', start, end);
        if (!comment) code[start] = '"';
    }
    function rawString(start, prefix, depth) {
        let dollars = 0;
        while (prefix[dollars] === '$') dollars++;
        const quotes = prefix.length - dollars;
        const closePat = '"'.repeat(quotes);
        let i = start + prefix.length, closed = false, hasHoles = false, active;
        while (i < source.length) {
            if (source.startsWith(closePat, i)) {
                let q = quotes;
                while (source[i + q] === '"') q++;
                if (q === quotes) {
                    i += quotes;
                    closed = true;
                    break;
                }
                i += q;
                continue;
            }
            if (dollars > 0 && source[i] === '{') {
                let b = 0;
                while (source[i + b] === '{') b++;
                if (b >= dollars && b < 2 * dollars) {
                    const extra = b - dollars;
                    const openBrace = i + extra;
                    hasHoles = true;
                    const end = block(openBrace + dollars, depth + 1, dollars);
                    if (offset > openBrace + dollars - 1 && offset <= end) {
                        active = [openBrace + dollars, end];
                    }
                    i = end + dollars;
                    continue;
                }
                i += b;
                continue;
            }
            i++;
        }
        if (active) {
            code.fill(' ', start, active[0]);
            code.fill(' ', active[1], Math.min(i, source.length));
        } else {
            hide(start, Math.min(i, source.length), closed);
            if (hasHoles) code[start] = '$';
        }
        return Math.min(i, source.length);
    }
    function interpolation(start, prefix, depth) {
        const verbatim = prefix.includes('@');
        let i = start + prefix.length, closed = false, hasHoles = false, active;
        while (i < source.length) {
            const c = source[i];
            if (!verbatim && (c === '\n' || c === '\r')) break;
            if ((!verbatim && c === '\\') || (verbatim && c === '"' && source[i + 1] === '"')
                || (c === '{' && source[i + 1] === '{')) {
                i += 2;
                continue;
            }
            if (c === '"') { i++; closed = true; break; }
            if (c === '{') {
                hasHoles = true;
                const end = block(i + 1, depth + 1, 1);
                if (offset > i && offset <= end) active = [i + 1, end];
                i = end;
            }
            i++;
        }
        if (active) {
            code.fill(' ', start, active[0]);
            code.fill(' ', active[1], i);
        } else {
            hide(start, i, closed);
            // An interpolated expression is a string receiver, but it cannot
            // supply a literal argument to a noncapturing Task.Run lambda.
            if (hasHoles) code[start] = '$';
        }
        return i;
    }
    function block(start, depth, closeBraces = 1) {
        if (depth > 128) return source.length;
        let braces = 0, match;
        token.lastIndex = start;
        while ((match = token.exec(source))) {
            const text = match[0];
            if (text === '{') braces++;
            else if (text === '}') {
                if (depth && !braces) {
                    if (closeBraces > 1) {
                        let run = 1;
                        while (source[match.index + run] === '}' && run < closeBraces) run++;
                        if (run === closeBraces) return match.index;
                    } else {
                        return match.index;
                    }
                }
                if (braces > 0) braces--;
            } else if (text.includes('"""')) {
                token.lastIndex = rawString(match.index, text, depth);
            } else if (text.startsWith('$') || text.startsWith('@$')) {
                token.lastIndex = interpolation(match.index, text, depth);
            } else {
                const preproc = text.trimStart().startsWith('#');
                const comment = preproc || text.startsWith('/');
                const closed = !preproc && (comment ? text.endsWith('*/')
                    : text.length > (text.startsWith('@') ? 2 : 1) && text.endsWith('"'));
                hide(match.index, token.lastIndex, closed, comment);
            }
        }
        return source.length;
    }
    block(0, 0, 1);
    return inside ? null : code.join('');
}

// Preserve nested calls and subscripts when inferring a local's type.
// Strings and comments have already been masked at this point.
function initializer(code, start, parenthesized) {
    let depth = 0;
    for (let i = start; i < code.length; i++) {
        // Keep inline array initializers inside calls such as WhenAny(new Task[] {...}).
        if (code[i] === ';' || (!depth && (code[i] === '{' || code[i] === '}'))) {
            const value = code.slice(start, i).trim();
            return code[i] === '{' ? value.replace(/\s+with$/, '') : value;
        }
        if (code[i] === '(') depth++;
        if (code[i] === ')') {
            if (parenthesized && !depth) return code.slice(start, i).trim();
            depth--;
        }
    }
    return code.slice(start).trim();
}

// Commas inside a closed generic argument list do not separate properties.
// Keep whitespace for source offsets, including in unfinished declarations.
function* positions(text) {
    if (!text.trim()) return;
    let start = 0, depth = 0;
    for (let i = 0; i < text.length; i++) {
        if (text[i] === '<') depth++;
        if (text[i] === '>') depth--;
        if (!depth && text[i] === ',') {
            yield text.slice(start, i);
            start = i + 1;
        }
    }
    yield text.slice(start);
}

// A record field declaration can initialize multiple fields. Arguments of
// calls and collection expressions within initializers are not declarations.
function followingFields(rows, symbol, code, next) {
    const following = /,\s*(@?[\p{L}_][\p{L}\p{N}_]*)(?=\s*[,=;])/uy;
    let depth = 0;
    for (let i = next; i < code.length; i++) {
        const char = code[i];
        if (char === ';' || char === '}' && !depth) break;
        if ('([{'.includes(char)) depth++;
        if (')]}'.includes(char)) depth--;
        if (depth || char !== ',') continue;
        following.lastIndex = i;
        const field = following.exec(code);
        if (field) rows.push({ ...symbol, name: field[1], offset: following.lastIndex - field[1].length });
    }
}

// Consume a whole positional header, even while it is being typed. A
// parameter must never become a local in the next top-level statement.
function recordDeclarations(rows, match, code, namespace, name, modifiers) {
    const header = match[0];
    const open = header.indexOf('(');
    const closed = header.endsWith(')');
    const prefix = header.slice(0, open);
    const struct = /\brecord\s+struct\b/.test(prefix);
    const readonly = /\breadonly\b/.test(modifiers);
    const tail = closed && /^\s*(?:where\b[^;{}]*)?([:{;])/.exec(code.slice(match.index + header.length));
    if ((readonly && !struct) || /\b(?:abstract|ref|static)\b/.test(modifiers) ||
        (struct && /\bsealed\b/.test(modifiers)) || tail?.[1] === ':') return;
    const [head, typeParams] = splitType(prefix);
    if (typeParams.some(p => !typeParameter.test(p) || p === name) || new Set(typeParams).size !== typeParams.length) return;
    const offset = match.index + head.lastIndexOf(name);
    const symbol = { namespace, offset, typeParams: [] };
    const member = { ...symbol, owner: name, access: 'public', public: true, instance: true };
    const setter = struct && !readonly ? 'public' : 'init';
    const fields = [];
    const args = header.slice(open + 1, closed ? -1 : undefined);
    let start = match.index + open + 1;
    for (const part of positions(args)) {
        const pair = positional.exec(part);
        if (!pair) {
            if (closed) return;
            break;
        }
        const [, base, nullable, array, id] = pair;
        if (base === 'void' || (nullable && scalar.test(base) && base !== 'string') ||
            typeParams.includes(id) || id === name) return;
        const type = (base + (nullable || '') + (array || '')).replace(/\s/g, '');
        const offset = start + part.lastIndexOf(id);
        fields.push({ ...member, kind: 'property', name: id, type, setter, offset });
        start += part.length + 1;
    }
    const kind = struct ? 'struct' : 'class';
    const owner = { ...symbol, kind, name, record: true, typeParams };
    rows.push(struct ? { ...owner, readonly } : { ...owner, sealed: true });
    for (const field of fields) rows.push(field);
    if (!closed) return;
    const params = fields.map(({ name, type }) => ({ name, type }));
    rows.push({ ...member, kind: 'constructor', name, params });
    const defaultCtor = struct && params.length ? rows.length : undefined;
    if (defaultCtor !== undefined) rows.push({ ...member, kind: 'constructor', name, params: [] });
    const self = typeParams.length ? name + '<' + typeParams.join(', ') + '>' : name;
    rows.push({ ...member, kind: 'method', name: 'Equals', type: 'bool', params: [{ type: self, name: 'other' }] },
        { ...member, kind: 'method', name: 'GetHashCode', type: 'int', params: [] },
        { ...member, kind: 'method', name: 'ToString', type: 'string', params: [] });
    const generated = new Map([['Equals', rows.length - 3], ['GetHashCode', rows.length - 2], ['ToString', rows.length - 1]]);
    if (params.length) rows.push({ ...member, kind: 'method', name: 'Deconstruct', type: 'void',
        params: params.map(({ name, type }) => ({ name, type: 'out ' + type })) });
    if (tail?.[1] === '{') return { ...owner, generated, defaultCtor };
}

function scan(source, offset, allowLiteral = false) {
    const code = maskSource(source, offset, allowLiteral);
    if (code === null) return null;
    const scopes = [{ namespace: '', imports: new Set(['']), depth: 0 }];
    let active = scopes[0];
    const rows = [];
    const locals = [];
    let depth = 0, owner, enclosing, method, activeMethod;
    for (const match of code.matchAll(declarations)) {
        const scope = scopes.at(-1);
        const [, directive, path, delimiter, unpack, binding, modifiers, record, raw, declared, generic, constructor] = match;
        if (unpack) {
            if (match.index > offset) continue;
            const iteration = binding === 'in';
            const names = [...unpack.matchAll(new RegExp(identifier, 'gu'))];
            const start = match.index + match[0].indexOf(unpack, match[0].indexOf('(') + 1);
            const from = match.index + match[0].length;
            const value = initializer(code, from, iteration);
            const pattern = { value, iteration, count: names.length };
            const array = iteration && value.startsWith('new') && inlineArray.exec(code.slice(from));
            if (array) {
                // A foreach binding starts after its input. A literal's closing
                // brace must not pop those names as if the loop body had ended.
                pattern.inputEnd = from + array[0].length;
                if (offset < pattern.inputEnd) continue;
                pattern.arraySeed = array[1] ? { type: array[1] } : arraySeed(array[2]);
            }
            for (const [position, part] of names.entries()) {
                const at = start + part.index;
                if (part[0] === '_' || at > offset) continue;
                locals.push({ name: part[0], namespace: scope.namespace, offset: at,
                    depth: iteration ? depth + 1 : depth, pattern, position });
            }
            continue;
        }
        if (record) {
            if (depth !== scope.depth) continue;
            const body = recordDeclarations(rows, match, code, scope.namespace, record, modifiers);
            if (body) {
                owner = { ...body, depth: depth + 1 };
                if (owner.offset <= offset) enclosing = owner;
            }
            continue;
        }
        if (match.groups.delegate) {
            const { result, delegate: name, params, args } = match.groups;
            const offset = match.index + match[0].indexOf(name, match[0].indexOf(result, 8) + result.length);
            const symbol = { namespace: scope.namespace, offset };
            rows.push({ ...symbol, kind: 'delegate', name, typeParams: splitType(params || '')[1] });
            const parameters = splitType('<' + args + '>')[1].flatMap(value => {
                const pair = /^(.+)\s+(\S+)$/.exec(value);
                return pair ? [{ type: pair[1].replace(/\s/g, ''), name: pair[2] }] : [];
            });
            rows.push({ ...symbol, owner: name, name: 'Invoke', kind: 'method', access: 'public',
                instance: true, type: result, typeParams: [], params: parameters });
            continue;
        }
        if (directive === 'using') {
            scope.imports.add(path);
            continue;
        }
        if (directive === 'namespace') {
            if (delimiter === '{') depth++;
            const namespace = scope.namespace ? scope.namespace + '.' + path : path;
            const imports = new Set(scope.imports);
            imports.add(namespace);
            scopes.push({ namespace, imports, depth });
            if (match.index < offset) active = scopes.at(-1);
            continue;
        }
        if (match[0] === '{') { depth++; continue; }
        if (match[0] === '}' || match[0] === ';') {
            if (match[0] === '}') {
                if (owner?.depth === depth) owner = undefined;
                if (scopes.length > 1 && scope.depth === depth) scopes.pop();
                depth--;
            } else if (!method || (owner ? owner.depth !== depth : depth !== 0)) {
                // An unbraced using or foreach body ends at this semicolon.
                if (match.index < offset) {
                    while (locals.at(-1)?.depth > depth &&
                        (locals.at(-1).resource || locals.at(-1).pattern?.iteration)) locals.pop();
                }
                continue;
            }
            if (!owner || owner.depth === depth) method = undefined;
            if (match.index < offset) {
                while (locals.length && locals.at(-1).depth > depth &&
                    !(locals.at(-1).pattern?.inputEnd > match.index)) locals.pop();
                enclosing = owner;
                active = scopes.at(-1);
                activeMethod = method;
            }
            continue;
        }
        if (reserved.has(raw)) continue;
        if (constructor && (owner?.name !== constructor || owner.depth !== depth || method)) continue;
        const type = constructor || raw.replace(/\s/g, '');
        const name = constructor || declared;
        const next = match.index + match[0].length;
        // A conditional such as "flag ? row : fallback" does not declare
        // a new row of type flag?. A nullable return type can precede a
        // method name only at member depth.
        if (type.endsWith('?') && (code[next] === ':' ||
            (code[next] === '(' && ((owner ? owner.depth !== depth : depth !== 0) || method)))) continue;
        const start = match.index + match[0].indexOf(name, modifiers.length + (raw?.length || 0));
        const typeParams = generic ? generic.slice(1, -1).split(',').map(s => s.trim()) : [];
        const symbol = { name, type, namespace: scope.namespace, typeParams, offset: start };
        if (type === 'enum') {
            rows.push({ ...symbol, kind: 'enum' });
            const block = /^[^;{}]*\{([^{}]*)/.exec(code.slice(next));
            if (!block) continue;
            const body = next + block[0].indexOf('{') + 1;
            for (const entry of block[1].matchAll(enumMember)) {
                const offset = body + entry.index + entry[0].length - entry[1].length;
                rows.push({ ...symbol, kind: 'field', access: 'public', instance: false,
                    owner: name, type: name, name: entry[1], offset });
            }
        } else if (type === 'class' || type === 'struct' || type === 'interface') {
            owner = { name, kind: type, depth: depth + 1 };
            if (start <= offset) enclosing = owner;
            if (code[next] === ':') {
                const list = /^[^{};]*/u.exec(code.slice(next + 1))[0];
                symbol.interfaces = list.match(new RegExp(typeName, 'gu')) || [];
            }
            const attrStart = Math.max(
                code.lastIndexOf(';', match.index - 1),
                code.lastIndexOf('{', match.index - 1),
                code.lastIndexOf('}', match.index - 1)
            ) + 1;
            const attrs = code.slice(attrStart, match.index);
            const comImport = (type === 'interface' || type === 'class') &&
                /\[\s*(?:[\w.]+\.)?ComImport(?:Attribute)?(?:\s*\(\s*\))?\s*[,\]]/.test(attrs);
            const coClass = type === 'interface' && comImport
                ? /\bCoClass(?:Attribute)?\s*\(\s*typeof\s*\(\s*(@?[\p{L}_][\p{L}\p{N}_.]*)\s*\)\s*\)/u.exec(attrs)?.[1]
                : undefined;
            rows.push({ ...symbol, kind: type, static: /\bstatic\b/.test(modifiers),
                abstract: /\babstract\b/.test(modifiers), sealed: /\bsealed\b/.test(modifiers),
                ...(type === 'struct' && /\breadonly\b/.test(modifiers) ? { readonly: true } : {}),
                ...(comImport ? { comImport: true } : {}), ...(coClass ? { coClass } : {}) });
        } else if (!owner && depth === 0 && !scope.namespace && !method && !constructor && code[next] === '(') {
            symbol.owner = '';
            symbol.instance = false;
            symbol.access = 'private';
            method = { ...symbol, kind: 'method', dispatch: 'normal',
                async: /\basync\b/.test(modifiers), external: /\bextern\b/.test(modifiers), params: [] };
            if (start <= offset) activeMethod = method;
            rows.push(method);
        } else if (owner?.depth === depth && !method) {
            symbol.owner = owner.name;
            symbol.instance = !/\b(?:static|const)\b/.test(modifiers);
            if (/\bconst\b/.test(modifiers)) symbol.const = true;
            symbol.access = owner.kind === 'interface' ? 'public'
                : /\b(public|internal|private|protected)\b/.exec(modifiers)?.[0] || 'private';
            if (code[next] === '(') {
                const dispatch = /\bsealed\b/.test(modifiers) ? 'sealed override'
                    : /\b(abstract|virtual|override)\b/.exec(modifiers)?.[0] || 'normal';
                method = { ...symbol, kind: constructor ? 'constructor' : 'method', dispatch,
                    async: /\basync\b/.test(modifiers), external: /\bextern\b/.test(modifiers), params: [] };
                if (start <= offset) activeMethod = method;
                const generated = constructor && /^\(\s*\)/.test(code.slice(next))
                    ? owner.defaultCtor : owner.generated?.get(name);
                if (generated !== undefined) rows[generated] = method;
                else rows.push(method);
            } else if (owner.record && (code.startsWith('=>', next) || code[next] === '{')) {
                method = { ...symbol, kind: 'property', setter: 'readonly' };
                if (start <= offset) activeMethod = method;
                rows.push(method);
            } else if (name === 'this' && code[next] === '[') {
                const index = /^\[\s*(\w+)\s+(\w+)\s*\]/.exec(code.slice(next));
                if (index) rows.push({ ...symbol, kind: 'indexer', params: [{ type: index[1], name: index[2] }] });
            } else {
                symbol.kind = code[next] === '{' ? 'property' : 'field';
                if (/\brequired\b/.test(modifiers)) symbol.required = true;
                if (symbol.kind === 'field' && symbol.const) symbol.setter = 'readonly';
                else if (symbol.kind === 'field' && /\breadonly\b/.test(modifiers)) symbol.setter = 'constructor';
                if (symbol.kind === 'property') {
                    // An incomplete edit can leave only a setter. The compiler
                    // accepts auto-properties with an unrestricted get accessor.
                    const accessors = /^\{([^{}]*)\}/u.exec(code.slice(next))?.[1];
                    if (accessors !== undefined && !/(?:^|;)\s*get\s*;/u.test(accessors)) symbol.unreadable = true;
                    const setter = /^\{\s*get\s*;\s*(init|set)\s*;/u.exec(code.slice(next))?.[1];
                    symbol.setter = setter === 'set' ? 'public' : setter;
                }
                rows.push(symbol);
                if (symbol.kind === 'field') {
                    followingFields(rows, symbol, code, next);
                }
            }
        } else {
            // Neither 'item with { ... }' nor 'item is { ... }' declares a local.
            if ((name === 'with' || name === 'is') && code[next] === '{') continue;
            const parameter = method && (owner ? owner.depth === depth : depth === 0);
            const mode = /\b(in|ref|out|params)\b/.exec(modifiers)?.[0];
            if (parameter) {
                const optional = code[next] === '=';
                method.params.push({ type: mode ? mode + ' ' + type : type, name, ...(optional ? { optional: true } : {}) });
            }
            if (!parameter && mode === 'out' && name === '_') continue;
            if (start > offset) continue;
            const iteration = code.startsWith('in', next);
            const resource = /\busing\s*\(\s*$/u.test(code.slice(0, match.index));
            if (type === 'var') {
                if (mode === 'out') symbol.out = match.index;
                else if (code[next] === '=' || iteration) {
                    symbol.iteration = iteration;
                    symbol.initializer = initializer(code, next + (iteration ? 2 : 1), iteration || resource);
                    const created = creation.exec(code.slice(next));
                    if (created) {
                        symbol.type = created[1] || '';
                        if (created[2]) {
                            const open = next + created[0].length - 1;
                            symbol.type += argumentsAt(code, code, open).length === 2 ? '[,]' : '[]';
                            if (!created[1]) symbol.arraySeed = arraySeed(code.slice(open));
                        }
                    }
                    else if (symbol.initializer.startsWith('"')) symbol.type = 'string';
                }
            }
            const caught = code[next] === ')' && /\bcatch\s*\(\s*$/u.test(code.slice(0, match.index));
            locals.push({ ...symbol, resource, depth: parameter || iteration || caught || resource ? depth + 1 : depth });
        }
    }
    return { code, source, offset, imports: active.imports, namespace: active.namespace,
        owner: enclosing?.name, instance: activeMethod?.instance, activeMethod, rows, locals };
}

module.exports = { scan, maskSource };
