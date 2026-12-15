'use strict';

// The active buffer can be syntactically incomplete. Keep offsets in UTF-16,
// mask comments and strings, then collect simple declarations near the cursor.
const ignored = /\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|@"(?:""|[^"])*(?:"|$)|"(?:\\[^\r\n]|[^"\\\r\n])*(?:"|\\?(?=\r|\n|$))/gu;
const identifier = String.raw`@?[\p{L}_][\p{L}\p{N}_]*`;
const qualified = String.raw`${identifier}(?:\.${identifier})*`;
const generic = String.raw`<(?:[\p{L}\p{N}_@.,\s\[\]]|<[^;{}<>]*>)+>`;
const typeName = qualified + '(?:' + generic + ')?';
const declarations = new RegExp(
    '[{};]|\\b(using|namespace)\\s+(' + qualified + ')\\s*([;{])|' +
    '(?<![.@\\p{L}\\p{N}_])((?:(?:public|internal|private|protected|static|extern|unsafe|' +
    'abstract|virtual|override|sealed|async|ref|out)\\s+)*)' +
    '(?:(' + typeName + '(?:\\s*\\[\\s*\\]|\\*)?)\\s+(' + identifier + ')(' + generic +
    ')?\\s*(?=[=(;,){:\\[]|\\bin\\b)|(' + identifier + ')\\s*(?=\\())', 'gu');
const creation = new RegExp('^=\\s*new\\b\\s*(' + typeName + ')?\\s*(\\[)?', 'u');
const reserved = new Set('using namespace new return if else for foreach while in break continue ref out try catch finally throw await'.split(' '));

// Preserve nested calls and subscripts when inferring a local's type.
// Strings and comments have already been masked at this point.
function initializer(code, start, iteration) {
    let depth = 0;
    for (let i = start; i < code.length; i++) {
        if (code[i] === ';' || code[i] === '{' || code[i] === '}') {
            return code.slice(start, i).trim();
        }
        if (code[i] === '(') depth++;
        if (code[i] === ')') {
            if (iteration && !depth) return code.slice(start, i).trim();
            depth--;
        }
    }
    return code.slice(start).trim();
}

function scan(source, offset, allowLiteral = false) {
    let inside = false;
    const code = source.replace(ignored, (token, start) => {
        const end = start + token.length;
        const closed = token.startsWith('/') ? token.endsWith('*/')
            : token.length > (token.startsWith('@') ? 2 : 1) && token.endsWith('"');
        if (offset > start && (offset < end || (offset === end && !closed))) {
            inside = !allowLiteral || token.startsWith('/');
        }
        // Keep one quote as a literal receiver token for "text".Trim().
        return token.startsWith('/') ? ' '.repeat(token.length) : '"' + ' '.repeat(token.length - 1);
    });
    if (inside) return null;
    const scopes = [{ namespace: '', imports: new Set(['']), depth: 0 }];
    let active = scopes[0];
    const rows = [];
    const locals = [];
    let depth = 0, owner, enclosing, method, activeMethod;
    for (const match of code.matchAll(declarations)) {
        const scope = scopes.at(-1);
        const [, directive, path, delimiter, modifiers, raw, declared, generic, constructor] = match;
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
            } else if (!method || owner?.depth !== depth) {
                continue;
            }
            if (!owner || owner.depth === depth) method = undefined;
            if (match.index < offset) {
                while (locals.length && locals.at(-1).depth > depth) locals.pop();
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
        const start = match.index + match[0].indexOf(name, modifiers.length + (raw?.length || 0));
        const typeParams = generic ? generic.slice(1, -1).split(',').map(s => s.trim()) : [];
        const symbol = { name, type, namespace: scope.namespace, typeParams, offset: start };
        if (type === 'class' || type === 'struct' || type === 'interface') {
            owner = { name, kind: type, depth: depth + 1 };
            if (start <= offset) enclosing = owner;
            if (code[next] === ':') {
                const list = /^[^{};]*/u.exec(code.slice(next + 1))[0];
                symbol.interfaces = list.match(new RegExp(typeName, 'gu')) || [];
            }
            rows.push({ ...symbol, kind: type, static: /\bstatic\b/.test(modifiers),
                abstract: /\babstract\b/.test(modifiers), sealed: /\bsealed\b/.test(modifiers) });
        } else if (owner?.depth === depth && !method) {
            symbol.owner = owner.name;
            symbol.instance = !/\bstatic\b/.test(modifiers);
            symbol.access = owner.kind === 'interface' ? 'public'
                : /\b(public|internal|private|protected)\b/.exec(modifiers)?.[0] || 'private';
            if (code[next] === '(') {
                const dispatch = /\bsealed\b/.test(modifiers) ? 'sealed override'
                    : /\b(abstract|virtual|override)\b/.exec(modifiers)?.[0] || 'normal';
                method = { ...symbol, kind: constructor ? 'constructor' : 'method', dispatch,
                    async: /\basync\b/.test(modifiers), external: /\bextern\b/.test(modifiers), params: [] };
                if (start <= offset) activeMethod = method;
                rows.push(method);
            } else if (name === 'this' && code[next] === '[') {
                const index = /^\[\s*(\w+)\s+(\w+)\s*\]/.exec(code.slice(next));
                if (index) rows.push({ ...symbol, kind: 'indexer', params: [{ type: index[1], name: index[2] }] });
            } else {
                symbol.kind = code[next] === '{' ? 'property' : 'field';
                rows.push(symbol);
                const following = /,\s*(@?[\p{L}_][\p{L}\p{N}_]*)/uy;
                following.lastIndex = next;
                let field;
                while ((field = following.exec(code))) {
                    rows.push({ ...symbol, name: field[1], offset: following.lastIndex - field[1].length });
                }
            }
        } else {
            const parameter = method && owner.depth === depth;
            const mode = /\b(ref|out)\b/.exec(modifiers)?.[0];
            if (parameter) method.params.push({ type: mode ? mode + ' ' + type : type, name });
            if (start > offset) continue;
            const iteration = code.startsWith('in', next);
            if (type === 'var') {
                if (mode === 'out') symbol.out = match.index;
                else if (code[next] === '=' || iteration) {
                    symbol.iteration = iteration;
                    symbol.initializer = initializer(code, next + (iteration ? 2 : 1), iteration);
                    const created = creation.exec(code.slice(next));
                    if (created) symbol.type = (created[1] || '') + (created[2] ? '[]' : '');
                    else if (symbol.initializer.startsWith('"')) symbol.type = 'string';
                }
            }
            const caught = code[next] === ')' && /\bcatch\s*\(\s*$/u.test(code.slice(0, match.index));
            locals.push({ ...symbol, depth: parameter || iteration || caught ? depth + 1 : depth });
        }
    }
    return { code, source, imports: active.imports, namespace: active.namespace,
        owner: enclosing?.name, instance: activeMethod?.instance, rows, locals };
}

module.exports = { scan };
