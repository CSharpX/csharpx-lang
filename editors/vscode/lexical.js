'use strict';

// The active buffer can be syntactically incomplete. Keep offsets in UTF-16,
// mask comments and strings, then collect simple declarations near the cursor.
const ignored = /\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|@"(?:""|[^"])*(?:"|$)|"(?:\\[^\r\n]|[^"\\\r\n])*(?:"|\\?(?=\r|\n|$))/gu;
const identifier = String.raw`@?[\p{L}_][\p{L}\p{N}_]*`;
const qualified = String.raw`${identifier}(?:\.${identifier})*`;
const generic = String.raw`<(?:[\p{L}\p{N}_@.,\s\[\]]|<[^;{}<>]*>)+>`;
const typeName = qualified + '(?:' + generic + ')?';
const declarations = new RegExp(
    '[{}]|\\b(using|namespace)\\s+(' + qualified + ')\\s*([;{])|' +
    '(?<![.@\\p{L}\\p{N}_])(' + typeName + '(?:\\s*\\[\\s*\\]|\\*)?)\\s+(' +
    identifier + ')(' + generic + ')?\\s*(?=[=(;,){]|\\bin\\b)', 'gu');
const creation = new RegExp('^=\\s*new\\b\\s*(' + typeName + ')?\\s*(\\[)?', 'u');
const invocation = new RegExp('^=\\s*(' + typeName + ')\\s*\\(', 'u');
const reserved = new Set('using namespace new return if else for foreach while in break continue'.split(' '));

function inferredType(source) {
    if (/^=\s*(?:@?"|(?:System\.)?Console\.ReadLine\(|(?:System\.IO\.)?File\.ReadAllText\()/.test(source)) return 'string';
    const match = creation.exec(source);
    return match ? (match[1] || '') + (match[2] ? '[]' : '') : 'var';
}

function scan(source, offset) {
    let inside = false;
    const code = source.replace(ignored, (token, start) => {
        const end = start + token.length;
        const closed = token.startsWith('/') ? token.endsWith('*/')
            : token.length > (token.startsWith('@') ? 2 : 1) && token.endsWith('"');
        if (offset > start && (offset < end || (offset === end && !closed))) inside = true;
        return ' '.repeat(token.length);
    });
    if (inside) return null;
    const scopes = [{ namespace: '', imports: new Set(['']), depth: 0 }];
    let active = scopes[0];
    const rows = [];
    const locals = [];
    let depth = 0, owner, enclosing;
    for (const match of code.matchAll(declarations)) {
        const scope = scopes.at(-1);
        const [, directive, path, delimiter, raw, name, generic] = match;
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
        if (match[0] === '}') {
            if (owner?.depth === depth) owner = undefined;
            if (scopes.length > 1 && scope.depth === depth) scopes.pop();
            depth--;
            if (match.index < offset) {
                while (locals.length && locals.at(-1).depth > depth) locals.pop();
                enclosing = owner;
                active = scopes.at(-1);
            }
            continue;
        }
        if (reserved.has(raw)) continue;
        const type = raw.replace(/\s/g, '');
        const next = match.index + match[0].length;
        const start = match.index + match[0].indexOf(name, raw.length);
        const typeParams = generic ? generic.slice(1, -1).split(',').map(s => s.trim()) : [];
        const symbol = { name, type, namespace: scope.namespace, typeParams, offset: start };
        if (type === 'class' || type === 'struct') {
            owner = { name, kind: type, depth: depth + 1 };
            if (start <= offset) enclosing = owner;
            rows.push({ ...symbol, kind: type });
        } else if (owner?.depth === depth && code[next] === '(') {
            rows.push({ ...symbol, kind: 'method', owner: owner.name });
        } else if (owner?.depth === depth && (code[next] === ';' || (owner.kind === 'struct' && code[next] === ','))) {
            rows.push({ ...symbol, kind: 'field', owner: owner.name });
            const following = /,\s*(@?[\p{L}_][\p{L}\p{N}_]*)/uy;
            following.lastIndex = next;
            let field;
            while ((field = following.exec(code))) {
                rows.push({ ...symbol, name: field[1], kind: 'field', owner: owner.name,
                    offset: following.lastIndex - field[1].length });
            }
        } else if (start <= offset) {
            if (type === 'var') {
                symbol.type = inferredType(source.slice(next));
                if (symbol.type === 'var') symbol.call = invocation.exec(code.slice(next))?.[1];
                symbol.collection = /^in\s+(@?[\p{L}_][\p{L}\p{N}_]*)/u.exec(code.slice(next))?.[1];
            }
            const parameter = owner?.depth === depth || symbol.collection;
            locals.push({ ...symbol, depth: parameter ? depth + 1 : depth });
        }
    }
    return { code, imports: active.imports, namespace: active.namespace, owner: enclosing?.name, rows, locals };
}

module.exports = { scan };
