'use strict';

const { readFile, realpath } = require('node:fs/promises');
const path = require('node:path');
const { maskSource } = require('./lexical');
const { qualify, splitType } = require('./types');
const { entryAt, candidates, declarations } = require('./completion');
const { contains, keyOf, canonicalKey, openDocumentFor, targetFor, projectGraph } = require('./checks');

const RESERVED_KEYWORDS = new Set([
    'abstract', 'as', 'base', 'bool', 'break', 'byte', 'case', 'catch', 'char', 'checked',
    'class', 'const', 'continue', 'decimal', 'default', 'delegate', 'do', 'double', 'else',
    'enum', 'event', 'explicit', 'extern', 'false', 'finally', 'fixed', 'float', 'for',
    'foreach', 'goto', 'if', 'implicit', 'in', 'int', 'interface', 'internal', 'is', 'lock',
    'long', 'namespace', 'new', 'null', 'object', 'operator', 'out', 'override', 'params',
    'private', 'protected', 'public', 'readonly', 'ref', 'return', 'sbyte', 'sealed',
    'short', 'sizeof', 'stackalloc', 'static', 'string', 'struct', 'switch', 'this',
    'throw', 'true', 'try', 'typeof', 'uint', 'ulong', 'unchecked', 'unsafe', 'ushort',
    'using', 'virtual', 'void', 'volatile', 'while'
]);

const NON_TYPE_WORDS = new Set([
    'using', 'namespace', 'new', 'stackalloc', 'return', 'if', 'else', 'for', 'foreach',
    'while', 'in', 'break', 'continue', 'ref', 'out', 'checked', 'unchecked', 'try', 'catch',
    'finally', 'throw', 'await', 'switch', 'case', 'default', 'do', 'is', 'as', 'delegate',
    'from', 'where', 'select', 'group', 'by', 'orderby', 'ascending', 'descending', 'let',
    'join', 'on', 'equals', 'into', 'when', 'and', 'or', 'not', 'with', 'yield', 'goto',
    'lock', 'fixed', 'public', 'private', 'protected', 'internal', 'static', 'extern',
    'abstract', 'virtual', 'override', 'sealed', 'async', 'class', 'struct', 'interface',
    'enum', 'record', 'true', 'false', 'null'
]);

const TYPE_KINDS = new Set(['class', 'struct', 'interface', 'enum', 'delegate']);
const IDENT_SRC = String.raw`@?[\p{L}_][\p{L}\p{N}_]*`;
const QUALIFIED_SRC = String.raw`${IDENT_SRC}(?:\s*\.\s*${IDENT_SRC})*`;
const GENERIC_SRC = String.raw`<(?:[\p{L}\p{N}_@.,?\s\[\]]|<[^;{}<>]*>)+>`;
const TYPE_SRC = String.raw`${QUALIFIED_SRC}(?:\s*${GENERIC_SRC})?(?:\s*\?)?(?:\s*\[\s*,?\s*\](?:\s*\?)?)*|\b[\p{L}_][\p{L}\p{N}_]*\*`;
const IDENT_RE = new RegExp('^' + IDENT_SRC + '$', 'u');
const TOKEN_RE = new RegExp(IDENT_SRC, 'gu');

const stripAt = name => name?.startsWith('@') ? name.slice(1) : name;

function isValidIdentifier(name) {
    if (typeof name !== 'string' || !IDENT_RE.test(name)) return false;
    return name.startsWith('@') || !RESERVED_KEYWORDS.has(name);
}

// Mask preprocessor lines, comments, character literals, and string text while
// leaving every interpolated expression hole unmasked at its original UTF-16 offsets.
function unmaskedCode(source) {
    const token = /(?:^|(?<=[\r\n]))[ \t]*#[ \t]*(?:if|elif|else|endif|define|undef|region|endregion|error|warning)\b[^\r\n]*|\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|'(?:\\[^\r\n]|[^'\\\r\n])*(?:'|$)|\$*"""+|(?:\$@?|@\$)"|@"(?:""|[^"])*(?:"|$)|"(?:\\[^\r\n]|[^"\\\r\n])*(?:"|\\?(?=\r|\n|$))|[{}]/gu;
    const code = source.split('');

    function hide(start, end, quote = false) {
        for (let i = start; i < end; i++) {
            if (code[i] !== '\r' && code[i] !== '\n') code[i] = ' ';
        }
        if (quote && start < end) code[start] = '"';
    }

    function hole(start, depth, closeBraces = 1) {
        if (depth > 128) return source.length;
        let braces = 0, parens = 0, ternary = 0, formatStart = -1;
        token.lastIndex = start;
        let match;
        while ((match = token.exec(source))) {
            const index = match.index;
            for (let k = start; k < index; k++) {
                const ch = code[k];
                if (ch === '(' || ch === '[') parens++;
                else if ((ch === ')' || ch === ']') && parens > 0) parens--;
                else if (!braces && !parens) {
                    if (ch === '?') ternary++;
                    else if (ch === ':') {
                        if (ternary > 0) ternary--;
                        else if (formatStart < 0) formatStart = k;
                    }
                }
            }
            const text = match[0];
            if (text === '{') {
                braces++;
                start = token.lastIndex;
            } else if (text === '}') {
                if (!braces) {
                    if (closeBraces > 1) {
                        let run = 1;
                        while (source[index + run] === '}' && run < closeBraces) run++;
                        if (run < closeBraces) {
                            start = token.lastIndex;
                            continue;
                        }
                    }
                    if (formatStart >= 0) hide(formatStart, index, false);
                    hide(index, index + closeBraces, false);
                    return index + closeBraces;
                }
                braces--;
                start = token.lastIndex;
            } else if (text.includes('"""')) {
                start = rawString(index, text, depth + 1);
                token.lastIndex = start;
            } else if (text.startsWith('$') || text.startsWith('@$')) {
                start = interpolation(index, text, depth + 1);
                token.lastIndex = start;
            } else {
                const nonString = text.trimStart().startsWith('#') || text.startsWith('/') || text.startsWith("'");
                hide(index, token.lastIndex, !nonString);
                start = token.lastIndex;
            }
        }
        if (formatStart >= 0) hide(formatStart, source.length, false);
        return source.length;
    }

    function rawString(start, prefix, depth) {
        let dollars = 0;
        while (prefix[dollars] === '$') dollars++;
        const quotes = prefix.length - dollars;
        const closePat = '"'.repeat(quotes);
        hide(start, start + prefix.length, true);
        let i = start + prefix.length;
        while (i < source.length) {
            if (source.startsWith(closePat, i)) {
                let q = quotes;
                while (source[i + q] === '"') q++;
                if (q === quotes) {
                    hide(i, i + quotes, false);
                    i += quotes;
                    break;
                }
                hide(i, i + q, false);
                i += q;
                continue;
            }
            if (dollars > 0 && source[i] === '{') {
                let b = 0;
                while (source[i + b] === '{') b++;
                if (b >= dollars && b < 2 * dollars) {
                    hide(i, i + b, false);
                    i = hole(i + b, depth, dollars);
                    continue;
                }
                hide(i, i + b, false);
                i += b;
                continue;
            }
            if (code[i] !== '\r' && code[i] !== '\n') code[i] = ' ';
            i++;
        }
        return Math.min(i, source.length);
    }

    function interpolation(start, prefix, depth) {
        const verbatim = prefix.includes('@');
        hide(start, start + prefix.length, true);
        let i = start + prefix.length;
        while (i < source.length) {
            const c = source[i];
            if (!verbatim && (c === '\n' || c === '\r')) break;
            if ((!verbatim && c === '\\') || (verbatim && c === '"' && source[i + 1] === '"')
                || (c === '{' && source[i + 1] === '{')) {
                if (code[i] !== '\r' && code[i] !== '\n') code[i] = ' ';
                if (i + 1 < source.length && code[i + 1] !== '\r' && code[i + 1] !== '\n') code[i + 1] = ' ';
                i += 2;
                continue;
            }
            if (c === '"') {
                code[i] = ' ';
                i++;
                break;
            }
            if (c === '{') {
                code[i] = ' ';
                i = hole(i + 1, depth, 1);
                continue;
            }
            if (code[i] !== '\r' && code[i] !== '\n') code[i] = ' ';
            i++;
        }
        return i;
    }

    let match;
    while ((match = token.exec(source))) {
        const text = match[0];
        if (text === '{' || text === '}') continue;
        if (text.includes('"""')) {
            token.lastIndex = rawString(match.index, text, 0);
        } else if (text.startsWith('$') || text.startsWith('@$')) {
            token.lastIndex = interpolation(match.index, text, 0);
        } else {
            const nonString = text.trimStart().startsWith('#') || text.startsWith('/') || text.startsWith("'");
            hide(match.index, token.lastIndex, !nonString);
        }
    }
    return code.join('');
}

function tokenAt(doc, offset) {
    if (offset === undefined || offset < 0 || offset > doc.text.length) return null;
    if (maskSource(doc.text, offset, false) === null) return null;
    const code = doc._unmasked ??= unmaskedCode(doc.text);
    const left = /[@\p{L}\p{N}_]*$/u.exec(code.slice(0, offset))[0];
    const right = /^[@\p{L}\p{N}_]*/u.exec(code.slice(offset))[0];
    const raw = left + right;
    if (!raw || !IDENT_RE.test(raw)) return null;
    const start = offset - left.length;
    const end = offset + right.length;
    if (doc.text.slice(start, end) !== raw) return null;
    return { start, end, raw, name: stripAt(raw) };
}

function buildDelimiters(code) {
    const closeOf = new Map();
    const openOf = new Map();
    const blocks = [];
    const stack = [];
    const pairs = { '(': ')', '[': ']', '{': '}' };
    const closers = new Set([')', ']', '}']);
    for (let i = 0; i < code.length; i++) {
        const ch = code[i];
        if (pairs[ch]) {
            stack.push({ ch, index: i });
        } else if (closers.has(ch)) {
            for (let k = stack.length - 1; k >= 0; k--) {
                if (pairs[stack[k].ch] === ch) {
                    const open = stack[k].index;
                    stack.length = k;
                    closeOf.set(open, i);
                    openOf.set(i, open);
                    if (ch === '}') blocks.push({ open, close: i });
                    break;
                }
            }
        }
    }
    return { closeOf, openOf, blocks };
}

function prevNonSpace(code, index) {
    let i = index - 1;
    while (i >= 0 && /\s/.test(code[i])) i--;
    return i;
}

function nextNonSpace(code, index) {
    let i = index;
    while (i < code.length && /\s/.test(code[i])) i++;
    return i < code.length ? i : -1;
}

function enclosingBrace(code, index, openOf) {
    let depth = 0;
    for (let i = index - 1; i >= 0; i--) {
        const ch = code[i];
        if (ch === '}' || ch === ')' || ch === ']') {
            const open = openOf.get(i);
            if (open !== undefined && open < index) {
                i = open;
                continue;
            }
            depth++;
        } else if (ch === '{') {
            if (depth === 0) return i;
            depth--;
        } else if ((ch === '(' || ch === '[') && depth === 0) {
            return -1;
        }
    }
    return -1;
}

const isPatternHeaderRe = new RegExp(String.raw`(?<![@.\p{L}\p{N}_])is(?:\s+not)?(?:\s+(?:${TYPE_SRC}))?\s*$`, 'u');
const initializerHeaderRe = /\b(?:with|new\b[^{};]*)\s*$/u;

function isPatternBrace(code, braceIndex, openOf) {
    let current = braceIndex;
    for (let depth = 0; depth < 32 && current >= 0; depth++) {
        const before = code.slice(0, current).trimEnd();
        if (isPatternHeaderRe.test(before)) return true;
        const colon = /:\s*(?:not)?$/.exec(before);
        if (!colon) return false;
        current = enclosingBrace(code, current, openOf);
    }
    return false;
}

function isInitializerBrace(code, braceIndex, openOf) {
    let current = braceIndex;
    for (let depth = 0; depth < 16 && current >= 0; depth++) {
        const before = code.slice(0, current);
        if (initializerHeaderRe.test(before)) return true;
        if (!/=\s*$/.test(before)) return false;
        current = enclosingBrace(code, current, openOf);
    }
    return false;
}

// Check if token at [start, end] is in a member-name syntactic slot rather than
// a variable expression slot (e.g. receiver.Member, { Member = ... }, { Member: ... }).
function memberSlotContext(code, start, end, openOf) {
    const prev = prevNonSpace(code, start);
    if (prev >= 0 && code[prev] === '.') return { kind: 'dot' };
    if (prev >= 0 && (code[prev] === '(' || code[prev] === ',')) {
        const next = nextNonSpace(code, end);
        if (next >= 0 && code[next] === ':' && code[next + 1] !== ':') {
            return { kind: 'namedArg' };
        }
    }
    if (prev >= 0 && (code[prev] === '{' || code[prev] === ',')) {
        const next = nextNonSpace(code, end);
        const brace = code[prev] === '{' ? prev : enclosingBrace(code, start, openOf);
        if (brace >= 0) {
            if (next >= 0 && code[next] === '=' && code[next + 1] !== '=' && code[next + 1] !== '>'
                && isInitializerBrace(code, brace, openOf)) {
                return { kind: 'initializer', brace };
            }
            if (isPatternBrace(code, brace, openOf)) {
                let cursor = next;
                while (cursor >= 0 && code[cursor] === '.') {
                    const m = new RegExp('^\\s*(' + IDENT_SRC + ')', 'u').exec(code.slice(cursor + 1));
                    if (!m) break;
                    cursor = nextNonSpace(code, cursor + 1 + m[0].length);
                }
                if (cursor >= 0 && code[cursor] === ':') return { kind: 'pattern', brace };
            }
        }
    }
    return null;
}

function splitTopLevelCommas(code, start, end) {
    const parts = [];
    let from = start, depth = 0;
    for (let i = start; i < end; i++) {
        const ch = code[i];
        if ('([<'.includes(ch)) depth++;
        else if (')]>'.includes(ch) && !(ch === '>' && code[i - 1] === '=')) {
            if (depth > 0) depth--;
        } else if (!depth && ch === ',') {
            parts.push({ start: from, end: i });
            from = i + 1;
        }
    }
    parts.push({ start: from, end });
    return parts;
}

function findTopLevelChar(code, start, limit, target, closeOf) {
    let angles = 0;
    for (let i = start; i < limit; i++) {
        const ch = code[i];
        if (ch === target && angles === 0) return i;
        if (ch === '(' || ch === '[' || ch === '{') {
            const close = closeOf.get(i);
            if (close !== undefined && close < limit) { i = close; continue; }
            return limit;
        }
        if (ch === '<') angles++;
        else if (ch === '>' && code[i - 1] !== '=' && angles > 0) angles--;
    }
    return -1;
}

function statementEnd(code, from, limit, closeOf) {
    let i = nextNonSpace(code, from);
    if (i < 0 || i >= limit) return limit;
    if (code[i] === '{') {
        const close = closeOf.get(i);
        let end = close !== undefined ? Math.min(limit, close + 1) : limit;
        const after = nextNonSpace(code, end);
        if (after >= 0 && after < limit && /^else\b/.test(code.slice(after, limit))) {
            return statementEnd(code, after + 4, limit, closeOf);
        }
        return end;
    }
    for (let k = i; k < limit; k++) {
        const ch = code[k];
        if (ch === '(' || ch === '[' || ch === '{') {
            const close = closeOf.get(k);
            if (close === undefined || close >= limit) return limit;
            k = close;
            if (ch === '{') {
                const after = nextNonSpace(code, k + 1);
                if (after >= 0 && after < limit && /^else\b/.test(code.slice(after, limit))) {
                    return statementEnd(code, after + 4, limit, closeOf);
                }
                return k + 1;
            }
            continue;
        }
        if (ch === ';') return k + 1;
        if (ch === '}') return k;
    }
    return limit;
}

function expressionEnd(code, from, limit, closeOf) {
    const first = nextNonSpace(code, from);
    if (first >= 0 && first < limit && code[first] === '{') {
        const close = closeOf.get(first);
        return close !== undefined ? Math.min(limit, close + 1) : limit;
    }
    for (let i = from; i < limit; i++) {
        const ch = code[i];
        if (ch === '(' || ch === '[' || ch === '{') {
            const close = closeOf.get(i);
            if (close === undefined || close >= limit) return limit;
            i = close;
            continue;
        }
        if (ch === ')' || ch === ']' || ch === '}' || ch === ',' || ch === ';') return i;
    }
    return limit;
}

function extractParamBinding(code, segStart, segEnd) {
    let end = segEnd;
    let depth = 0;
    for (let i = segStart; i < segEnd; i++) {
        const ch = code[i];
        if ('([<'.includes(ch)) depth++;
        else if (')]>'.includes(ch) && depth > 0) depth--;
        else if (!depth && ch === '=') { end = i; break; }
    }
    const slice = code.slice(segStart, end);
    const trimmed = slice.trimEnd();
    if (!trimmed) return null;
    const match = new RegExp('(' + IDENT_SRC + ')$', 'u').exec(trimmed);
    if (!match) return null;
    const raw = match[1];
    const name = stripAt(raw);
    if (name === '_' || (!raw.startsWith('@') && RESERVED_KEYWORDS.has(name))) return null;
    const declStart = segStart + match.index;
    return { name, declStart, declEnd: declStart + raw.length };
}

function extractTypedBinding(code, segStart, segEnd) {
    let end = segEnd;
    let depth = 0;
    for (let i = segStart; i < segEnd; i++) {
        const ch = code[i];
        if ('([<{'.includes(ch)) depth++;
        else if (')]}>'.includes(ch) && depth > 0) depth--;
        else if (!depth && ch === '=' && code[i + 1] !== '=' && code[i + 1] !== '>') { end = i; break; }
    }
    const head = code.slice(segStart, end).trimEnd();
    if (!head) return null;
    const match = new RegExp(
        String.raw`^\s*(?:(?:await|using|const|readonly|ref|out|params|scoped)\s+)*(${TYPE_SRC})\s+(${IDENT_SRC})$`,
        'u'
    ).exec(head);
    if (!match) return null;
    const baseWord = /^@?[\p{L}_][\p{L}\p{N}_]*/u.exec(match[1].trim())?.[0];
    if (!baseWord || NON_TYPE_WORDS.has(baseWord)) return null;
    const raw = match[2];
    const name = stripAt(raw);
    if (name === '_' || (!raw.startsWith('@') && RESERVED_KEYWORDS.has(name))) return null;
    const declStart = segStart + head.length - raw.length;
    return { name, declStart, declEnd: declStart + raw.length };
}

function extractDeclaratorList(code, segStart, segEnd) {
    const items = splitTopLevelCommas(code, segStart, segEnd);
    if (!items.length) return [];
    const first = extractTypedBinding(code, items[0].start, items[0].end);
    if (!first) return [];
    const results = [first];
    for (let i = 1; i < items.length; i++) {
        const part = items[i];
        let end = part.end, depth = 0;
        for (let k = part.start; k < part.end; k++) {
            const ch = code[k];
            if ('([{<'.includes(ch)) depth++;
            else if (')]}>'.includes(ch) && depth > 0) depth--;
            else if (!depth && ch === '=') { end = k; break; }
        }
        const m = new RegExp(String.raw`^\s*(${IDENT_SRC})\s*$`, 'u').exec(code.slice(part.start, end));
        if (!m) continue;
        const raw = m[1];
        const name = stripAt(raw);
        if (name === '_' || (!raw.startsWith('@') && RESERVED_KEYWORDS.has(name))) continue;
        const offset = part.start + code.slice(part.start, end).indexOf(raw);
        results.push({ name, declStart: offset, declEnd: offset + raw.length });
    }
    return results;
}

function localBindings(doc) {
    if (doc._localBindings) return doc._localBindings;
    const code = doc._unmasked ??= unmaskedCode(doc.text);
    const { closeOf, openOf, blocks } = doc._delimiters ??= buildDelimiters(code);
    const bindings = [];
    const typeSpans = [];
    const handledParens = new Set();

    function enclosingType(pos) {
        let best = null;
        for (const span of typeSpans) {
            if (pos >= span.start && pos < span.end) {
                if (!best || (span.end - span.start) < (best.end - best.start)) best = span;
            }
        }
        return best;
    }

    function isSwitchBrace(braceIndex) {
        if (braceIndex < 0) return false;
        return /\bswitch\s*$/u.test(code.slice(0, braceIndex));
    }

    function addBinding(name, declStart, declEnd, scopes, kind = 'variable', readonly = false) {
        if (!name || name === '_') return;
        bindings.push({ name, declStart, declEnd, scopes, ownerType: enclosingType(declStart), kind, readonly });
    }

    function blockEndAt(pos, regionStart, regionEnd, fallbackEnd) {
        let bestClose = fallbackEnd, bestSpan = Infinity;
        for (const { open, close } of blocks) {
            if (open >= regionStart && close < regionEnd && open < pos && pos <= close) {
                const span = close - open;
                if (span < bestSpan) {
                    bestSpan = span;
                    bestClose = close + 1;
                }
            }
        }
        return bestClose;
    }

    function scanExecutable(start, end, outerEnd, allowStatements = true) {
        if (start >= end) return;
        const slice = code.slice(start, end);

        // 1. Lambdas: x => body or (a, int b) => body (excluding switch expression arms).
        const lambdaRe = new RegExp(
            String.raw`(?<![@.\p{L}\p{N}_])(?:(?:\b(?:static|async)\s+)*)(?:(${IDENT_SRC})|(\([^();{}]*\)))\s*=>`,
            'gu'
        );
        for (const match of slice.matchAll(lambdaRe)) {
            const absStart = start + match.index;
            if (isSwitchBrace(enclosingBrace(code, absStart, openOf))) continue;
            const arrowEnd = absStart + match[0].length;
            const bodyEnd = expressionEnd(code, arrowEnd, end, closeOf);
            if (match[1]) {
                const raw = match[1];
                const name = stripAt(raw);
                if (!raw.startsWith('@') && RESERVED_KEYWORDS.has(name)) continue;
                const at = absStart + match[0].indexOf(raw);
                addBinding(name, at, at + raw.length, [[at, bodyEnd]], 'parameter');
            } else if (match[2]) {
                const openParen = absStart + match[0].indexOf('(');
                const closeParen = openParen + match[2].length - 1;
                handledParens.add(openParen);
                for (const seg of splitTopLevelCommas(code, openParen + 1, closeParen)) {
                    const param = extractParamBinding(code, seg.start, seg.end);
                    if (param) addBinding(param.name, param.declStart, param.declEnd, [[openParen, bodyEnd]], 'parameter');
                }
            }
        }

        // 2. LINQ query range variables: from x in ..., join y in ..., let z = ..., into g.
        const fromRe = new RegExp(String.raw`(?<![@.\p{L}\p{N}_])from\s+(${IDENT_SRC})\s+in\b`, 'gu');
        const visitedQueries = [];
        for (const match of slice.matchAll(fromRe)) {
            const qStart = start + match.index;
            if (visitedQueries.some(([a, b]) => qStart >= a && qStart < b)) continue;
            const qEnd = expressionEnd(code, qStart, end, closeOf);
            visitedQueries.push([qStart, qEnd]);
            const clauseRe = new RegExp(
                String.raw`(?<![@.\p{L}\p{N}_])(?:(from|join)\s+(${IDENT_SRC})\s+in\b|(let)\s+(${IDENT_SRC})\s*=|(into)\s+(${IDENT_SRC})\b)`,
                'gu'
            );
            const clauses = [];
            for (const c of code.slice(qStart, qEnd).matchAll(clauseRe)) {
                const at = qStart + c.index;
                // Only consider clauses at top-level paren/brace depth of this query.
                let depth = 0;
                for (let k = qStart; k < at; k++) {
                    if ('([{'.includes(code[k])) depth++;
                    else if (')]}'.includes(code[k]) && depth > 0) depth--;
                }
                if (depth !== 0) continue;
                const kind = c[1] || c[3] || c[5];
                const raw = c[2] || c[4] || c[6];
                const idStart = at + c[0].lastIndexOf(raw);
                clauses.push({ kind, name: stripAt(raw), declStart: idStart, declEnd: idStart + raw.length, at });
            }
            for (let idx = 0; idx < clauses.length; idx++) {
                const item = clauses[idx];
                let scopeLimit = qEnd;
                if (item.kind === 'join' && clauses[idx + 1]?.kind === 'into') {
                    // Group join: join y in seq on ... equals ... into groupVar.
                    const groupClause = clauses[idx + 1];
                    addBinding(item.name, item.declStart, item.declEnd, [[item.declStart, groupClause.at]]);
                    for (let m = idx + 2; m < clauses.length; m++) {
                        if (clauses[m].kind === 'into' && clauses[m - 1]?.kind !== 'join') {
                            scopeLimit = clauses[m].at;
                            break;
                        }
                    }
                    addBinding(groupClause.name, groupClause.declStart, groupClause.declEnd,
                        [[groupClause.declStart, scopeLimit]]);
                    idx++;
                    continue;
                }
                for (let m = idx + 1; m < clauses.length; m++) {
                    if (clauses[m].kind === 'into' && clauses[m - 1]?.kind !== 'join') {
                        scopeLimit = clauses[m].at;
                        break;
                    }
                }
                addBinding(item.name, item.declStart, item.declEnd, [[item.declStart, scopeLimit]]);
            }
        }

        // 3. Inline out variables and 'is Type name' pattern variables.
        const outRe = new RegExp(String.raw`(?<![@.\p{L}\p{N}_])out\s+(${TYPE_SRC})\s+(${IDENT_SRC})\b`, 'gu');
        for (const match of slice.matchAll(outRe)) {
            const abs = start + match.index;
            // Skip method signature 'out Type param' (handled in parameter scanner).
            const enclosingOpen = (() => {
                for (const p of handledParens) {
                    const c = closeOf.get(p);
                    if (c !== undefined && abs > p && abs < c) return p;
                }
                return -1;
            })();
            if (enclosingOpen >= 0) continue;
            const raw = match[2];
            const name = stripAt(raw);
            if (name === '_' || (!raw.startsWith('@') && RESERVED_KEYWORDS.has(name))) continue;
            const declStart = abs + match[0].lastIndexOf(raw);
            const scopeEnd = blockEndAt(declStart, start, end, outerEnd);
            addBinding(name, declStart, declEndOf(declStart, raw), [[declStart, scopeEnd]]);
        }

        const isVarRe = new RegExp(
            String.raw`(?<![@.\p{L}\p{N}_])is\s+(?!not\b|null\b|true\b|false\b)(${TYPE_SRC})\s+(${IDENT_SRC})(?!\s*\.)\b`,
            'gu'
        );
        for (const match of slice.matchAll(isVarRe)) {
            const abs = start + match.index;
            const baseWord = /^@?[\p{L}_][\p{L}\p{N}_]*/u.exec(match[1].trim())?.[0];
            if (!baseWord || NON_TYPE_WORDS.has(baseWord)) continue;
            const raw = match[2];
            const name = stripAt(raw);
            if (name === '_' || NON_TYPE_WORDS.has(name) || (!raw.startsWith('@') && RESERVED_KEYWORDS.has(name))) continue;
            const declStart = abs + match[0].lastIndexOf(raw);
            const scopeEnd = blockEndAt(declStart, start, end, outerEnd);
            addBinding(name, declStart, declStart + raw.length, [[declStart, scopeEnd]]);
        }

        if (!allowStatements) return;

        // 4. Control headers: foreach, for, parenthesized using, catch.
        const controlRe = /(?<![@.\p{L}\p{N}_])(foreach|for|catch|(?:await\s+)?using)\s*\(/gu;
        for (const match of slice.matchAll(controlRe)) {
            const abs = start + match.index;
            const openParen = abs + match[0].length - 1;
            const closeParen = closeOf.get(openParen);
            if (closeParen === undefined || closeParen >= end) continue;
            handledParens.add(openParen);
            const keyword = match[1].replace(/^await\s+/, '');
            const bodyEnd = statementEnd(code, closeParen + 1, end, closeOf);

            if (keyword === 'foreach') {
                // Find top-level 'in' inside foreach (...).
                let inIndex = -1, depth = 0;
                for (let i = openParen + 1; i < closeParen; i++) {
                    const ch = code[i];
                    if ('([<'.includes(ch)) depth++;
                    else if (')]>'.includes(ch) && depth > 0) depth--;
                    else if (!depth && /^in\b/.test(code.slice(i, closeParen)) &&
                        !/[@.\p{L}\p{N}_]/u.test(code[i - 1] || '')) {
                        inIndex = i;
                        break;
                    }
                }
                if (inIndex < 0) continue;
                const leftSlice = code.slice(openParen + 1, inIndex);
                const tuple = /^\s*var\s*\(([^()]+)\)\s*$/u.exec(leftSlice);
                if (tuple) {
                    const tupleOpen = openParen + 1 + leftSlice.indexOf('(') + 1;
                    for (const id of tuple[1].matchAll(TOKEN_RE)) {
                        const raw = id[0];
                        const name = stripAt(raw);
                        if (name === '_') continue;
                        const declStart = tupleOpen + id.index;
                        addBinding(name, declStart, declStart + raw.length, [[closeParen + 1, bodyEnd]]);
                    }
                } else {
                    const item = extractTypedBinding(code, openParen + 1, inIndex);
                    if (item) addBinding(item.name, item.declStart, item.declEnd, [[closeParen + 1, bodyEnd]]);
                }
            } else if (keyword === 'for') {
                const firstSemi = findTopLevelChar(code, openParen + 1, closeParen, ';', closeOf);
                if (firstSemi > openParen + 1) {
                    for (const item of extractDeclaratorList(code, openParen + 1, firstSemi)) {
                        addBinding(item.name, item.declStart, item.declEnd, [[item.declStart, bodyEnd]]);
                    }
                }
            } else if (keyword === 'using') {
                for (const item of extractDeclaratorList(code, openParen + 1, closeParen)) {
                    addBinding(item.name, item.declStart, item.declEnd, [[item.declStart, bodyEnd]]);
                }
            } else if (keyword === 'catch') {
                const item = extractTypedBinding(code, openParen + 1, closeParen);
                if (item) addBinding(item.name, item.declStart, item.declEnd, [[item.declStart, bodyEnd]]);
            }
        }

        // 5. Standalone deconstruction: var (a, b) = expr;
        const unpackRe = /(?<![@.\p{L}\p{N}_])var\s*\(([^();{}]+)\)\s*=(?![=>])/gu;
        for (const match of slice.matchAll(unpackRe)) {
            const abs = start + match.index;
            const tupleOpen = abs + match[0].indexOf('(');
            if ([...handledParens].some(p => {
                const c = closeOf.get(p);
                return c !== undefined && tupleOpen > p && tupleOpen < c;
            })) continue;
            const scopeEnd = blockEndAt(abs, start, end, outerEnd);
            for (const id of match[1].matchAll(TOKEN_RE)) {
                const raw = id[0];
                const name = stripAt(raw);
                if (name === '_') continue;
                const declStart = tupleOpen + 1 + id.index;
                addBinding(name, declStart, declStart + raw.length, [[declStart, scopeEnd]]);
            }
        }

        // 6. Block-scoped local declaration statements (outside parens/brackets).
        const localStmtRe = new RegExp(
            String.raw`(?<![@.\p{L}\p{N}_])((?:(?:await|using|const|readonly)\s+)*)(${TYPE_SRC})\s+(${IDENT_SRC})\s*(?=[=,;])`,
            'gu'
        );
        for (const match of slice.matchAll(localStmtRe)) {
            const abs = start + match.index;
            // Must not be inside (...) or [...]
            let insideGroup = false;
            for (let k = abs - 1; k >= start; k--) {
                const ch = code[k];
                if (ch === ')' || ch === ']' || ch === '}') {
                    const open = openOf.get(k);
                    if (open !== undefined && open >= start) { k = open; continue; }
                    break;
                }
                if (ch === '(' || ch === '[') { insideGroup = true; break; }
                if (ch === '{' || ch === ';') break;
            }
            if (insideGroup) continue;
            // Must follow statement boundary ({, }, ;, :, or closing ')' of if/while/for/etc. or start).
            const prev = prevNonSpace(code, abs);
            if (prev >= start && !'{};:)' .includes(code[prev])) {
                const elseMatch = /\belse$/.test(code.slice(start, prev + 1));
                if (!elseMatch) continue;
            }
            const typeText = match[2].trim();
            const baseWord = /^@?[\p{L}_][\p{L}\p{N}_]*/u.exec(typeText)?.[0];
            if (!baseWord || NON_TYPE_WORDS.has(baseWord)) continue;
            const afterName = nextNonSpace(code, abs + match[0].length);
            if (afterName < 0) continue;
            if (code[afterName] === '=' && (code[afterName + 1] === '=' || code[afterName + 1] === '>')) continue;
            if (typeText.endsWith('?') && code[afterName] === ':') continue;
            const isConst = /\bconst\b/.test(match[1]);
            const semi = findTopLevelChar(code, abs, end, ';', closeOf);
            const stmtLimit = semi >= 0 ? semi : end;
            const scopeEnd = blockEndAt(abs, start, end, outerEnd);
            for (const item of extractDeclaratorList(code, abs, stmtLimit)) {
                addBinding(item.name, item.declStart, item.declEnd, [[item.declStart, scopeEnd]], 'variable', isConst);
            }
        }

        // 7. Top-level / local function parameters: ReturnType FuncName(<params>) { ... } | => ...;
        const localFuncRe = new RegExp(
            String.raw`(?<![@.\p{L}\p{N}_])(?:(?:static|async|unsafe|extern)\s+)*(${TYPE_SRC})\s+(${IDENT_SRC})(?:\s*${GENERIC_SRC})?\s*\(`,
            'gu'
        );
        for (const match of slice.matchAll(localFuncRe)) {
            const abs = start + match.index;
            const openParen = abs + match[0].length - 1;
            if (handledParens.has(openParen)) continue;
            const closeParen = closeOf.get(openParen);
            if (closeParen === undefined || closeParen >= end) continue;
            const typeWord = /^@?[\p{L}_][\p{L}\p{N}_]*/u.exec(match[1].trim())?.[0];
            const fnName = stripAt(match[2]);
            if (!typeWord || NON_TYPE_WORDS.has(typeWord) || RESERVED_KEYWORDS.has(fnName)) continue;
            const afterParen = nextNonSpace(code, closeParen + 1);
            if (afterParen < 0 || afterParen >= end) continue;
            let bodyEnd = -1;
            if (code[afterParen] === '{') {
                const cb = closeOf.get(afterParen);
                bodyEnd = cb !== undefined ? cb + 1 : end;
            } else if (code[afterParen] === '=' && code[afterParen + 1] === '>') {
                const semi = findTopLevelChar(code, afterParen + 2, end, ';', closeOf);
                bodyEnd = semi >= 0 ? semi + 1 : end;
            }
            if (bodyEnd < 0) continue;
            handledParens.add(openParen);
            for (const seg of splitTopLevelCommas(code, openParen + 1, closeParen)) {
                const param = extractParamBinding(code, seg.start, seg.end);
                if (param) addBinding(param.name, param.declStart, param.declEnd, [[openParen, bodyEnd]], 'parameter');
            }
        }
    }

    function declEndOf(declStart, raw) {
        return declStart + raw.length;
    }

    function scanTypeBody(openBrace, closeBrace, typeKind) {
        let pos = openBrace + 1;
        while (pos < closeBrace) {
            const next = nextNonSpace(code, pos);
            if (next < 0 || next >= closeBrace) break;
            pos = next;
            if (code[pos] === ';') { pos++; continue; }
            if (code[pos] === '{') {
                const c = closeOf.get(pos);
                pos = c !== undefined ? c + 1 : closeBrace;
                continue;
            }
            // Skip attributes [...] at member start.
            while (code[pos] === '[') {
                const c = closeOf.get(pos);
                if (c === undefined) return;
                pos = nextNonSpace(code, c + 1);
                if (pos < 0 || pos >= closeBrace) return;
            }

            // Detect nested type / enum / delegate / record inside a type body.
            const nestedHeader = new RegExp(
                String.raw`^(?:(?:public|internal|private|protected|static|abstract|sealed|readonly|unsafe|partial|new)\s+)*` +
                String.raw`(enum|delegate|record(?:\s+(?:class|struct))?|class|struct|interface)\s+(${IDENT_SRC})`,
                'u'
            ).exec(code.slice(pos, closeBrace));
            if (nestedHeader) {
                const keyword = nestedHeader[1];
                let cursor = pos + nestedHeader[0].length;
                if (keyword.startsWith('record')) {
                    const afterName = nextNonSpace(code, cursor);
                    if (afterName >= 0 && code[afterName] === '<') {
                        const gt = findTopLevelChar(code, afterName + 1, closeBrace, '>', closeOf);
                        if (gt >= 0) cursor = gt + 1;
                    }
                    const paren = nextNonSpace(code, cursor);
                    if (paren >= 0 && code[paren] === '(') {
                        handledParens.add(paren);
                        const cp = closeOf.get(paren);
                        if (cp !== undefined) cursor = cp + 1;
                    }
                }
                while (cursor < closeBrace && code[cursor] !== '{' && code[cursor] !== ';') cursor++;
                if (code[cursor] === '{') {
                    const endBrace = closeOf.get(cursor) ?? closeBrace;
                    typeSpans.push({ start: pos, end: endBrace + 1 });
                    if (keyword !== 'enum') {
                        const kind = keyword.includes('interface') ? 'interface'
                            : keyword.includes('struct') ? 'struct' : 'class';
                        scanTypeBody(cursor, endBrace, kind);
                    }
                    pos = endBrace + 1;
                } else {
                    typeSpans.push({ start: pos, end: cursor + 1 });
                    pos = cursor + 1;
                }
                continue;
            }

            // Scan member header up to '=', '=>', '{', '(', '[', or ';'.
            let cursor = pos, firstParen = -1, firstBracket = -1, isIndexer = false;
            while (cursor < closeBrace) {
                const ch = code[cursor];
                if (ch === '<') {
                    const gt = findTopLevelChar(code, cursor + 1, closeBrace, '>', closeOf);
                    if (gt >= 0) { cursor = gt + 1; continue; }
                }
                if (ch === '(') { firstParen = cursor; break; }
                if (ch === '[' && /\bthis\s*$/.test(code.slice(pos, cursor))) {
                    firstBracket = cursor;
                    isIndexer = true;
                    break;
                }
                if (ch === '{' || ch === ';' || ch === '=') break;
                cursor++;
            }

            if (firstParen >= 0 || isIndexer) {
                const openGroup = isIndexer ? firstBracket : firstParen;
                const closeGroup = closeOf.get(openGroup);
                if (closeGroup === undefined || closeGroup >= closeBrace) { pos = openGroup + 1; continue; }
                handledParens.add(openGroup);
                let after = closeGroup + 1;
                const initRanges = [];
                // Constructor initializer ': this(...)' or ': base(...)' and 'where' clauses.
                while (after < closeBrace) {
                    const ch = code[after];
                    if (ch === '{' || ch === ';') break;
                    if (ch === '=' && code[after + 1] === '>') break;
                    if (ch === '(' || ch === '[') {
                        const c = closeOf.get(after);
                        if (c === undefined) break;
                        initRanges.push([after + 1, c]);
                        after = c + 1;
                        continue;
                    }
                    after++;
                }
                let bodyEnd = after + 1;
                if (code[after] === '{') {
                    const closeBody = closeOf.get(after) ?? closeBrace;
                    bodyEnd = closeBody + 1;
                    for (const [is, ie] of initRanges) scanExecutable(is, ie, bodyEnd, false);
                    if (isIndexer) scanPropertyBody(after, closeBody);
                    else scanExecutable(after + 1, closeBody, bodyEnd, true);
                    pos = bodyEnd;
                } else if (code[after] === '=' && code[after + 1] === '>') {
                    const semi = findTopLevelChar(code, after + 2, closeBrace, ';', closeOf);
                    bodyEnd = semi >= 0 ? semi + 1 : closeBrace;
                    for (const [is, ie] of initRanges) scanExecutable(is, ie, bodyEnd, false);
                    scanExecutable(after + 2, bodyEnd, bodyEnd, false);
                    pos = bodyEnd;
                } else {
                    pos = Math.min(closeBrace, after + 1);
                }
                for (const seg of splitTopLevelCommas(code, openGroup + 1, closeGroup)) {
                    const param = extractParamBinding(code, seg.start, seg.end);
                    if (param) addBinding(param.name, param.declStart, param.declEnd, [[openGroup, bodyEnd]], 'parameter');
                }
                continue;
            }

            if (code[cursor] === '=' && code[cursor + 1] === '>') {
                // Expression-bodied property: public T Echo => expr;
                const semi = findTopLevelChar(code, cursor + 2, closeBrace, ';', closeOf);
                const endExpr = semi >= 0 ? semi + 1 : closeBrace;
                scanExecutable(cursor + 2, endExpr, endExpr, false);
                pos = endExpr;
                continue;
            }

            if (code[cursor] === '{') {
                // Property with { get; set; } or { get { ... } set { ... } } [= init;]
                const endProp = closeOf.get(cursor) ?? closeBrace;
                scanPropertyBody(cursor, endProp);
                let tail = nextNonSpace(code, endProp + 1);
                if (tail >= 0 && tail < closeBrace && code[tail] === '=') {
                    const semi = findTopLevelChar(code, tail + 1, closeBrace, ';', closeOf);
                    const endInit = semi >= 0 ? semi + 1 : closeBrace;
                    scanExecutable(tail + 1, endInit, endInit, false);
                    pos = endInit;
                } else {
                    pos = endProp + 1;
                }
                continue;
            }

            if (code[cursor] === '=') {
                // Stored field initializer(s): public int Fee = Add(1, 2), Tax = 2;
                const semi = findTopLevelChar(code, cursor + 1, closeBrace, ';', closeOf);
                const endField = semi >= 0 ? semi + 1 : closeBrace;
                scanExecutable(cursor + 1, endField, endField, false);
                pos = endField;
                continue;
            }

            pos = cursor + 1;
        }
    }

    function scanPropertyBody(openBrace, closeBrace) {
        const accessorRe = /\b(get|set|init)\s*(\{|=>)/gu;
        const slice = code.slice(openBrace + 1, closeBrace);
        for (const match of slice.matchAll(accessorRe)) {
            const abs = openBrace + 1 + match.index;
            const kind = match[1];
            const delim = abs + match[0].length - match[2].length;
            if (match[2] === '{') {
                const closeAcc = closeOf.get(delim) ?? closeBrace;
                if (kind === 'set' || kind === 'init') {
                    addBinding('value', delim, delim, [[delim + 1, closeAcc + 1]], 'parameter');
                }
                scanExecutable(delim + 1, closeAcc, closeAcc + 1, true);
            } else {
                const semi = findTopLevelChar(code, delim + 2, closeBrace, ';', closeOf);
                const endAcc = semi >= 0 ? semi + 1 : closeBrace;
                if (kind === 'set' || kind === 'init') {
                    addBinding('value', delim, delim, [[delim + 2, endAcc]], 'parameter');
                }
                scanExecutable(delim + 2, endAcc, endAcc, false);
            }
        }
    }

    function scanContainer(start, end) {
        // Partition [start, end] into namespace blocks, type declarations, and top-level executable slices.
        let pos = start;
        let execStart = start;
        const flushExec = upto => {
            if (upto > execStart) scanExecutable(execStart, upto, end, true);
        };

        while (pos < end) {
            const next = nextNonSpace(code, pos);
            if (next < 0 || next >= end) break;
            pos = next;
            if (code[pos] === '[') {
                const c = closeOf.get(pos);
                if (c === undefined) break;
                pos = c + 1;
                continue;
            }
            const slice = code.slice(pos, end);
            const nsMatch = new RegExp(String.raw`^namespace\s+${QUALIFIED_SRC}\s*([;{])`, 'u').exec(slice);
            if (nsMatch && (pos === start || !/[@.\p{L}\p{N}_]/u.test(code[pos - 1]))) {
                flushExec(pos);
                const delim = pos + nsMatch[0].length - 1;
                if (nsMatch[1] === '{') {
                    const closeNs = closeOf.get(delim) ?? end;
                    scanContainer(delim + 1, closeNs);
                    pos = closeNs + 1;
                } else {
                    pos = delim + 1;
                }
                execStart = pos;
                continue;
            }

            const usingDir = new RegExp(String.raw`^using\s+${QUALIFIED_SRC}\s*;`, 'u').exec(slice);
            if (usingDir && (pos === start || !/[@.\p{L}\p{N}_]/u.test(code[pos - 1]))) {
                flushExec(pos);
                pos += usingDir[0].length;
                execStart = pos;
                continue;
            }

            const typeHeader = new RegExp(
                String.raw`^(?:(?:public|internal|private|protected|static|abstract|sealed|readonly|unsafe|partial)\s+)*` +
                String.raw`(enum|delegate|record(?:\s+(?:class|struct))?|class|struct|interface)\s+(${IDENT_SRC})`,
                'u'
            ).exec(slice);
            if (typeHeader && (pos === start || !/[@.\p{L}\p{N}_]/u.test(code[pos - 1]))) {
                flushExec(pos);
                const keyword = typeHeader[1];
                let cursor = pos + typeHeader[0].length;
                if (keyword.startsWith('record')) {
                    const afterName = nextNonSpace(code, cursor);
                    if (afterName >= 0 && code[afterName] === '<') {
                        const gt = findTopLevelChar(code, afterName + 1, end, '>', closeOf);
                        if (gt >= 0) cursor = gt + 1;
                    }
                    const paren = nextNonSpace(code, cursor);
                    if (paren >= 0 && code[paren] === '(') {
                        handledParens.add(paren);
                        const cp = closeOf.get(paren);
                        if (cp !== undefined) cursor = cp + 1;
                    }
                }
                while (cursor < end && code[cursor] !== '{' && code[cursor] !== ';') {
                    if (code[cursor] === '(') {
                        const cp = closeOf.get(cursor);
                        if (cp !== undefined) { handledParens.add(cursor); cursor = cp + 1; continue; }
                    }
                    cursor++;
                }
                if (code[cursor] === '{') {
                    const closeType = closeOf.get(cursor) ?? end;
                    typeSpans.push({ start: pos, end: closeType + 1 });
                    if (keyword !== 'enum') {
                        const kind = keyword.includes('interface') ? 'interface'
                            : keyword.includes('struct') ? 'struct' : 'class';
                        scanTypeBody(cursor, closeType, kind);
                    }
                    pos = closeType + 1;
                } else {
                    const endDecl = Math.min(end, cursor + 1);
                    typeSpans.push({ start: pos, end: endDecl });
                    pos = endDecl;
                }
                execStart = pos;
                continue;
            }

            // Step over top-level statement or block so inner declarations inside blocks stay in exec slice.
            if (code[pos] === '{' || code[pos] === '(') {
                const c = closeOf.get(pos);
                pos = c !== undefined ? c + 1 : pos + 1;
            } else {
                const semi = code.indexOf(';', pos);
                const brace = code.indexOf('{', pos);
                const stop = [semi, brace].filter(x => x >= pos && x < end);
                pos = stop.length ? Math.min(...stop) + (Math.min(...stop) === semi ? 1 : 0) : end;
                if (pos < end && code[pos] === '{') {
                    const c = closeOf.get(pos);
                    pos = c !== undefined ? c + 1 : end;
                }
            }
        }
        flushExec(end);
    }

    scanContainer(0, code.length);
    doc._typeSpans = typeSpans;
    doc._handledParens = handledParens;
    doc._localBindings = bindings;
    return bindings;
}

function bindingSpan(binding) {
    let min = binding.declStart, max = binding.declEnd;
    for (const [s, e] of binding.scopes) {
        if (s < min) min = s;
        if (e > max) max = e;
    }
    return max - min;
}

function findEnclosingLocal(doc, tok) {
    const code = doc._unmasked ??= unmaskedCode(doc.text);
    const { openOf } = doc._delimiters ??= buildDelimiters(code);
    if (memberSlotContext(code, tok.start, tok.end, openOf)) return null;
    // Never treat a type or member declaration token as a local variable.
    if (declarationAt(doc, tok)) return null;

    const bindings = localBindings(doc);
    const typeSpans = doc._typeSpans || [];
    let tokType = null;
    for (const span of typeSpans) {
        if (tok.start >= span.start && tok.end <= span.end) {
            if (!tokType || (span.end - span.start) < (tokType.end - tokType.start)) tokType = span;
        }
    }
    let best = null, bestSpan = Infinity;
    for (const b of bindings) {
        if (b.name !== tok.name) continue;
        if (b.ownerType !== tokType) continue;
        const onDecl = tok.start === b.declStart && tok.end === b.declEnd;
        const inScope = onDecl || b.scopes.some(([s, e]) => tok.start >= s && tok.end <= e);
        if (!inScope) continue;
        const span = bindingSpan(b);
        if (span < bestSpan || (span === bestSpan && b.declStart >= (best?.declStart ?? -1))) {
            best = b;
            bestSpan = span;
        }
    }
    if (!best) return null;
    // Exclude 'value' implicit setter keyword from user rename/references when declStart === declEnd.
    if (best.declStart === best.declEnd) return null;
    return best;
}

function collectLocalReferences(doc, binding, includeDeclaration) {
    const code = doc._unmasked ??= unmaskedCode(doc.text);
    const { openOf } = doc._delimiters ??= buildDelimiters(code);
    const ranges = [];
    const seen = new Set();
    const push = (start, end) => {
        const key = start + ':' + end;
        if (seen.has(key)) return;
        seen.add(key);
        ranges.push({ file: doc.file, range: { start: doc.positionAt(start), end: doc.positionAt(end) }, offset: start });
    };

    if (includeDeclaration) push(binding.declStart, binding.declEnd);

    TOKEN_RE.lastIndex = 0;
    let match;
    while ((match = TOKEN_RE.exec(code))) {
        const start = match.index;
        const raw = match[0];
        const end = start + raw.length;
        if (stripAt(raw) !== binding.name) continue;
        if (start === binding.declStart && end === binding.declEnd) continue;
        if (!binding.scopes.some(([s, e]) => start >= s && end <= e)) continue;
        if (doc.text.slice(start, end) !== raw) continue;
        const resolved = findEnclosingLocal(doc, { start, end, raw, name: binding.name });
        if (resolved === binding) push(start, end);
    }
    ranges.sort((a, b) => a.offset - b.offset);
    return ranges.map(({ file, range }) => ({ file, range }));
}

// Return the authentic user source declaration row in doc at tok, skipping
// compiler-synthesized methods (Deconstruct/Equals/GetHashCode/ToString/Invoke)
// and preferring a record type declaration over its primary constructor.
function declarationAt(doc, tok) {
    const rows = doc.declarations();
    let fallbackCtor = null;
    for (const row of rows) {
        if (row.offset !== tok.start) continue;
        if (stripAt(row.name) !== tok.name) continue;
        if (doc.text.slice(row.offset, row.offset + row.name.length) !== row.name) continue;
        if (row.kind === 'constructor' && rows.some(r => !r.owner && r.offset === row.offset && r.name === row.name)) {
            fallbackCtor = row;
            continue;
        }
        return row;
    }
    return fallbackCtor;
}

function isGeneratedSymbol(symbol, docByKey) {
    if (!symbol) return false;
    if (symbol.kind !== 'method' || !symbol.owner) return false;
    if (symbol.offset !== undefined) {
        const doc = symbol.file ? docByKey.get(keyOf(symbol.file)) : null;
        if (!doc) return false;
        const slice = doc.text.slice(symbol.offset);
        return slice.startsWith(symbol.owner) && !/^[\p{L}\p{N}_]/u.test(slice.slice(symbol.owner.length));
    }
    return false;
}

async function loadProjectFiles(doc, project, documents, symbolsReader, token) {
    const { Snapshot } = require('./documents');
    const byKey = new Map();
    const snapshots = [];

    async function addSnapshot(snap) {
        const cKey = await canonicalKey(snap);
        const nKey = keyOf(snap.file);
        if (byKey.has(cKey) || byKey.has(nKey)) return;
        byKey.set(cKey, snap);
        byKey.set(nKey, snap);
        snapshots.push(snap);
    }

    await addSnapshot(doc);

    let compilerRows = [];
    if (project) {
        compilerRows = await symbolsReader.read(doc.file, project.root, project.compiler, documents, token);
    }

    let target = doc.file;
    try {
        target = await targetFor(doc.file, project?.root);
    } catch {
        // Ambiguous manifest directory; stay scoped to open/discovered files.
    }

    const graph = await projectGraph(target, documents);
    const candidateFiles = new Set(graph.files);
    for (const row of compilerRows) {
        if (row.file?.endsWith('.csxx')) candidateFiles.add(row.file);
    }

    for (const file of candidateFiles) {
        const open = await openDocumentFor(file, documents);
        if (open) {
            await addSnapshot(open);
            continue;
        }
        const raw = await readFile(file, 'utf8').catch(() => null);
        if (raw === null) continue;
        await addSnapshot(new Snapshot(file, raw.replace(/^\uFEFF/, ''), 0, false));
    }

    return { snapshots, byKey, compilerRows };
}

function buildRowsByFile(snapshots, compilerRows, byKey) {
    // PrefercompilerRows metadata when a file is clean on disk (preserves exact
    // compiler-resolved properties/interfaces), falling back to lexical declarations()
    // for dirty buffers or when no compiler is configured.
    const compilerBySnap = new Map();
    for (const row of compilerRows) {
        const snap = byKey.get(keyOf(row.file));
        if (!snap || snap.dirty) continue;
        let list = compilerBySnap.get(snap);
        if (!list) {
            list = [];
            compilerBySnap.set(snap, list);
        }
        list.push(row);
    }
    const perSnap = new Map();
    for (const snap of snapshots) {
        perSnap.set(snap, compilerBySnap.get(snap) || snap.declarations());
    }
    const otherRowsFor = targetSnap => {
        const rows = [];
        for (const [snap, list] of perSnap) {
            if (snap !== targetSnap) rows.push(...list);
        }
        // Include any compilerRows from files not on disk (e.g. virtual test stubs).
        for (const row of compilerRows) {
            if (!byKey.has(keyOf(row.file))) rows.push(row);
        }
        return rows;
    };
    return { perSnap, otherRowsFor };
}

function resolveUsageSymbol(snap, tok, otherRows) {
    const decl = declarationAt(snap, tok);
    if (decl) return { symbol: decl, isDeclaration: true };

    const code = snap._unmasked ??= unmaskedCode(snap.text);
    const { openOf } = snap._delimiters ??= buildDelimiters(code);

    // If this token resolves to an enclosing local/parameter, it is NOT a project symbol.
    if (findEnclosingLocal(snap, tok)) return null;

    const typeSpans = snap._typeSpans || [];
    let tokType = null;
    for (const span of typeSpans) {
        if (tok.start >= span.start && tok.end <= span.end) {
            if (!tokType || (span.end - span.start) < (tokType.end - tokType.start)) tokType = span;
        }
    }
    const scopedSource = tokType ? {
        scanAt(off, allowLiteral) {
            const buf = snap.scanAt(off, allowLiteral);
            return buf && {
                ...buf,
                locals: buf.locals.filter(l => l.offset >= tokType.start && l.offset < tokType.end)
            };
        }
    } : snap;

    const slot = memberSlotContext(code, tok.start, tok.end, openOf);
    const entry = entryAt(scopedSource, tok.start, otherRows);
    if (entry) {
        if (entry.kind === 'Keyword' || entry.kind === 'Module') return null;
        if (entry.kind === 'Variable') return null;
        const sym = entry.symbol;
        if (sym && stripAt(entry.label) === tok.name) {
            return { symbol: sym, entryKind: entry.kind, isDeclaration: false };
        }
    }

    // Fallback 1: Plain class object initializer { Prop = value } where entryAt
    // skipped non-init/non-required classes.
    if (slot?.kind === 'initializer') {
        const buffer = scopedSource.scanAt(tok.start, false);
        if (buffer) {
            const before = code.slice(0, slot.brace).trimEnd();
            const copy = /\s+with$/.exec(before);
            const receiver = (copy ? before.slice(0, copy.index) : before).replace(/^\s*.*?\bnew\s+/su, 'new ');
            const newMatch = /\bnew\s+([@\p{L}\p{N}_.<>,?\s]+?)(?:\s*\([^;{}]*\))?$/u.exec(before);
            const targetExpr = copy ? before.slice(0, copy.index).trimEnd()
                : newMatch ? 'new ' + newMatch[1].trim() + '()' : receiver;
            const list = candidates(buffer, otherRows, targetExpr);
            const found = list.find(e => stripAt(e.label) === tok.name && ['Field', 'Property'].includes(e.kind));
            if (found?.symbol) return { symbol: found.symbol, entryKind: found.kind, isDeclaration: false };
        }
    }

    // Fallback 2: Typed property pattern 'expr is Order { Freight: > 0 }'.
    if (slot?.kind === 'pattern') {
        const buffer = scopedSource.scanAt(tok.start, false);
        if (buffer) {
            const before = code.slice(0, slot.brace).trimEnd();
            const typed = new RegExp(String.raw`(?<![@.\p{L}\p{N}_])is(?:\s+not)?\s+(${TYPE_SRC})$`, 'u').exec(before);
            if (typed) {
                const idx = declarations(buffer, otherRows);
                const [typeName] = splitType(typed[1].trim());
                const owner = idx.types.get(qualify(buffer.namespace, typeName)) || idx.types.get(typeName) || idx.unique.get(typeName);
                const member = owner?.members.find(m => stripAt(m.name) === tok.name && ['field', 'property'].includes(m.kind));
                if (member) return { symbol: member, entryKind: 'Property', isDeclaration: false };
            }
        }
    }

    // Fallback 3: Type after 'new' for interfaces, abstract classes, or delegates (e.g. new ICounter[4]).
    const prev = prevNonSpace(code, tok.start);
    if (prev >= 0 && /\bnew$/.test(code.slice(0, prev + 1))) {
        const buffer = scopedSource.scanAt(tok.start, false);
        if (buffer) {
            const list = candidates(buffer, otherRows, undefined);
            const found = list.find(e => stripAt(e.label) === tok.name && e.symbol && TYPE_KINDS.has(e.symbol.kind));
            if (found) return { symbol: found.symbol, entryKind: found.kind, isDeclaration: false };
        }
    }

    return null;
}

function isUserProjectSymbol(symbol, doc, byKey) {
    if (!symbol) return false;
    if (symbol.file) {
        if (!symbol.file.endsWith('.csxx')) return false;
        const snap = byKey.get(keyOf(symbol.file));
        if (snap && symbol.kind === 'method' && symbol.owner) {
            if (symbol.offset !== undefined) {
                const text = snap.text.slice(symbol.offset);
                if (text.startsWith(symbol.owner) && !/^[\p{L}\p{N}_]/u.test(text.slice(symbol.owner.length))) {
                    return false;
                }
            } else if (symbol.line !== undefined) {
                const lineText = snap.text.split(/\r?\n/)[symbol.line - 1] || '';
                const bytes = Buffer.from(lineText);
                const tail = bytes.subarray(Math.max(0, (symbol.column || 1) - 1)).toString();
                if (tail.startsWith(symbol.owner) && !/^[\p{L}\p{N}_]/u.test(tail.slice(symbol.owner.length))) {
                    return false;
                }
            }
        }
        return true;
    }
    if (symbol.offset !== undefined) {
        if (!doc.file.endsWith('.csxx')) return false;
        const text = doc.text.slice(symbol.offset);
        if (symbol.kind === 'method' && symbol.owner && text.startsWith(symbol.owner)
            && !/^[\p{L}\p{N}_]/u.test(text.slice(symbol.owner.length))) {
            return false;
        }
        return true;
    }
    return false;
}

// Build connected inheritance/interface type family keys 'ns.TypeName' for polymorphic methods.
function buildRelatedOwners(targetNs, targetOwner, allRows) {
    const typeRows = allRows.filter(r => TYPE_KINDS.has(r.kind));
    const byFull = new Map();
    const byShort = new Map();
    for (const r of typeRows) {
        const full = qualify(r.namespace, stripAt(r.name));
        byFull.set(full, r);
        const short = stripAt(r.name);
        if (!byShort.has(short)) byShort.set(short, []);
        byShort.get(short).push(r);
    }

    const edges = new Map();
    const link = (a, b) => {
        if (!edges.has(a)) edges.set(a, new Set());
        if (!edges.has(b)) edges.set(b, new Set());
        edges.get(a).add(b);
        edges.get(b).add(a);
    };

    for (const r of typeRows) {
        const childFull = qualify(r.namespace, stripAt(r.name));
        for (const rawBase of r.interfaces || []) {
            const [baseName] = splitType(rawBase.trim());
            const clean = baseName.split('.').map(stripAt).join('.');
            const baseRow = byFull.get(qualify(r.namespace, clean)) || byFull.get(clean)
                || (byShort.get(clean)?.length === 1 ? byShort.get(clean)[0] : null);
            if (baseRow) link(childFull, qualify(baseRow.namespace, stripAt(baseRow.name)));
        }
    }

    const rootKey = qualify(targetNs, stripAt(targetOwner));
    const related = new Set([rootKey]);
    const queue = [rootKey];
    while (queue.length) {
        const cur = queue.shift();
        for (const next of edges.get(cur) || []) {
            if (!related.has(next)) {
                related.add(next);
                queue.push(next);
            }
        }
    }
    return related;
}

function normParamType(type) {
    return (type || '').replace(/\bSystem\.(?:Text\.Json|Collections\.Generic|Threading(?:\.Tasks)?)\./g, '').replace(/\s/g, '');
}

function declarationOffsetInSnap(snap, row) {
    if (row.offset !== undefined) return row.offset;
    if (row.line !== undefined && row.column !== undefined) {
        const line = row.line - 1;
        const lineText = snap.text.split(/\r?\n/)[line];
        if (lineText === undefined) return -1;
        const bytes = Buffer.from(lineText);
        const character = bytes.subarray(0, row.column - 1).toString().length;
        return snap.offsetAt({ line, character }) ?? -1;
    }
    return -1;
}

function createSymbolMatcher(target, allRows, forRename) {
    const ns = target.namespace || '';
    const name = stripAt(target.name);
    const owner = stripAt(target.owner || '');

    // For rename, constructors rename together with their declaring type.
    if (TYPE_KINDS.has(target.kind) || (forRename && target.kind === 'constructor')) {
        const typeName = target.kind === 'constructor' ? owner : name;
        return {
            searchName: typeName,
            matchesDeclaration(row, snap) {
                if ((row.namespace || '') !== ns) return false;
                if (!row.owner && TYPE_KINDS.has(row.kind) && stripAt(row.name) === typeName) return true;
                if (forRename && row.kind === 'constructor' && stripAt(row.owner) === typeName) {
                    // Only include explicit constructor declarations whose offset differs from the record header.
                    const off = declarationOffsetInSnap(snap, row);
                    const raw = stripAt(snap.text.slice(off, off + row.name.length));
                    return off >= 0 && raw === typeName;
                }
                return false;
            },
            matchesUsage(sym) {
                if ((sym.namespace || '') !== ns) return false;
                if (!sym.owner && TYPE_KINDS.has(sym.kind) && stripAt(sym.name) === typeName) return true;
                if (sym.kind === 'constructor' && stripAt(sym.owner) === typeName) return true;
                return false;
            }
        };
    }

    if (target.kind === 'constructor') {
        // Check if positional record primary constructor (no separate explicit ctor header):
        const ownerType = allRows.find(r => !r.owner && (r.namespace || '') === ns && stripAt(r.name) === owner);
        if (ownerType?.record && (target.offset !== undefined ? target.offset === ownerType.offset
            : target.line === ownerType.line && target.column === ownerType.column)) {
            return createSymbolMatcher(ownerType, allRows, false);
        }
        const arity = target.params?.length ?? 0;
        const paramSig = (target.params || []).map(p => normParamType(p.type)).join(',');
        return {
            searchName: owner,
            matchesDeclaration(row) {
                if (row.kind !== 'constructor' || (row.namespace || '') !== ns || stripAt(row.owner) !== owner) return false;
                if ((row.params?.length ?? 0) !== arity) return false;
                return (row.params || []).map(p => normParamType(p.type)).join(',') === paramSig;
            },
            matchesUsage(sym) {
                if (sym.kind !== 'constructor' || (sym.namespace || '') !== ns || stripAt(sym.owner) !== owner) return false;
                if ((sym.params?.length ?? 0) !== arity) return false;
                return (sym.params || []).map(p => normParamType(p.type)).join(',') === paramSig;
            }
        };
    }

    if (target.kind === 'method') {
        const related = buildRelatedOwners(ns, owner, allRows);
        const arity = target.params?.length ?? 0;
        const typeArity = target.typeParams?.length ?? 0;
        const paramSig = (target.params || []).map(p => normParamType(p.type)).join(',');
        const sameOwnerOverloads = allRows.filter(r => r.kind === 'method' && (r.namespace || '') === ns
            && stripAt(r.owner) === owner && stripAt(r.name) === name);
        const uniqueNameOnOwner = sameOwnerOverloads.length <= 1;

        const matchMethod = (sym, uncalled = false) => {
            if (sym.kind !== 'method' || stripAt(sym.name) !== name) return false;
            const symOwnerKey = qualify(sym.namespace || '', stripAt(sym.owner || ''));
            if (!related.has(symOwnerKey)) return false;
            if (uncalled && uniqueNameOnOwner) return true;
            if ((sym.params?.length ?? 0) !== arity || (sym.typeParams?.length ?? 0) !== typeArity) return false;
            if (symOwnerKey === qualify(ns, owner) && !uniqueNameOnOwner) {
                return (sym.params || []).map(p => normParamType(p.type)).join(',') === paramSig;
            }
            return true;
        };

        return {
            searchName: name,
            matchesDeclaration: row => matchMethod(row, false),
            matchesUsage: (sym, uncalled) => matchMethod(sym, uncalled)
        };
    }

    // Field, property, or enum member.
    return {
        searchName: name,
        matchesDeclaration(row) {
            return (row.namespace || '') === ns && stripAt(row.owner) === owner && stripAt(row.name) === name
                && ['field', 'property'].includes(row.kind);
        },
        matchesUsage(sym) {
            return (sym.namespace || '') === ns && stripAt(sym.owner) === owner && stripAt(sym.name) === name
                && ['field', 'property'].includes(sym.kind);
        }
    };
}

async function resolveTarget(doc, offset, project, documents, symbolsReader, token) {
    const tok = tokenAt(doc, offset);
    if (!tok) return null;

    // 1. Check local variable / parameter in current buffer first (fast, zero I/O).
    const local = findEnclosingLocal(doc, tok);
    if (local) return { kind: 'local', tok, binding: local };

    // 2. Load project files and resolve project-wide symbol.
    const { snapshots, byKey, compilerRows } = await loadProjectFiles(doc, project, documents, symbolsReader, token);
    if (token?.isCancellationRequested) return null;
    const { perSnap, otherRowsFor } = buildRowsByFile(snapshots, compilerRows, byKey);
    const otherRows = otherRowsFor(doc);
    const resolved = resolveUsageSymbol(doc, tok, otherRows);
    if (!resolved?.symbol) return null;
    if (!isUserProjectSymbol(resolved.symbol, doc, byKey)) return null;
    if (isGeneratedSymbol(resolved.symbol, byKey)) return null;

    const allRows = [];
    for (const rows of perSnap.values()) allRows.push(...rows);
    return { kind: 'project', tok, symbol: resolved.symbol, snapshots, byKey, perSnap, otherRowsFor, allRows };
}

function collectProjectReferences(resolved, includeDeclaration, forRename = false) {
    const { symbol, snapshots, otherRowsFor, allRows } = resolved;
    const matcher = createSymbolMatcher(symbol, allRows, forRename);
    const targetName = matcher.searchName;
    const results = [];

    for (const snap of snapshots) {
        if (!snap.text.includes(targetName)) continue;
        const code = snap._unmasked ??= unmaskedCode(snap.text);
        const declRows = snap.declarations();
        const otherRows = otherRowsFor(snap);
        const seenOffsets = new Set();
        const fileItems = [];

        const record = (start, end) => {
            if (seenOffsets.has(start)) return;
            seenOffsets.add(start);
            fileItems.push({
                file: snap.file,
                offset: start,
                range: { start: snap.positionAt(start), end: snap.positionAt(end) }
            });
        };

        // Check declarations in this file.
        const declOffsets = new Set();
        for (const row of declRows) {
            if (row.offset === undefined) continue;
            if (stripAt(row.name) !== targetName) continue;
            if (snap.text.slice(row.offset, row.offset + row.name.length) !== row.name) continue;
            // Skip synthetic primary record constructor duplicate at exact record header offset.
            if (row.kind === 'constructor' && !forRename &&
                declRows.some(r => !r.owner && r.offset === row.offset && r.name === row.name)) {
                if (TYPE_KINDS.has(symbol.kind)) continue;
            }
            if (matcher.matchesDeclaration(row, snap)) {
                declOffsets.add(row.offset);
                if (includeDeclaration || forRename) {
                    record(row.offset, row.offset + row.name.length);
                }
            }
        }

        // Scan identifier tokens in this file for usages.
        TOKEN_RE.lastIndex = 0;
        let match;
        while ((match = TOKEN_RE.exec(code))) {
            const start = match.index;
            if (declOffsets.has(start)) continue;
            const raw = match[0];
            if (stripAt(raw) !== targetName) continue;
            const end = start + raw.length;
            if (snap.text.slice(start, end) !== raw) continue;
            const usage = resolveUsageSymbol(snap, { start, end, raw, name: targetName }, otherRows);
            if (!usage?.symbol || usage.isDeclaration) continue;
            const nextCh = nextNonSpace(code, end);
            const uncalled = nextCh < 0 || (code[nextCh] !== '(' && code[nextCh] !== '<');
            if (matcher.matchesUsage(usage.symbol, uncalled)) {
                record(start, end);
            }
        }

        fileItems.sort((a, b) => a.offset - b.offset);
        for (const { file, range } of fileItems) results.push({ file, range });
    }
    return results;
}

async function findReferences(doc, offset, project, documents, symbolsReader, token, includeDeclaration = true) {
    const target = await resolveTarget(doc, offset, project, documents, symbolsReader, token);
    if (!target) return [];
    if (target.kind === 'local') return collectLocalReferences(doc, target.binding, includeDeclaration);
    return collectProjectReferences(target, includeDeclaration, false);
}

async function prepareRename(doc, offset, project, documents, symbolsReader, token) {
    const target = await resolveTarget(doc, offset, project, documents, symbolsReader, token);
    if (!target) return null;
    const { tok } = target;
    return {
        range: { start: doc.positionAt(tok.start), end: doc.positionAt(tok.end) },
        placeholder: tok.raw
    };
}

async function renameSymbol(doc, offset, newName, project, documents, symbolsReader, token) {
    if (!isValidIdentifier(newName)) {
        const error = new Error(`Invalid CSharpX identifier '${newName ?? ''}'.`);
        error.code = -32602;
        throw error;
    }
    const target = await resolveTarget(doc, offset, project, documents, symbolsReader, token);
    if (!target) return null;
    const locations = target.kind === 'local'
        ? collectLocalReferences(doc, target.binding, true)
        : collectProjectReferences(target, true, true);
    if (!locations.length) return null;
    const grouped = new Map();
    for (const { file, range } of locations) {
        let edits = grouped.get(file);
        if (!edits) {
            edits = [];
            grouped.set(file, edits);
        }
        edits.push({ range, newText: newName });
    }
    return [...grouped.entries()].map(([file, edits]) => ({ file, edits }));
}

module.exports = {
    RESERVED_KEYWORDS,
    NON_TYPE_WORDS,
    TYPE_KINDS,
    stripAt,
    isValidIdentifier,
    unmaskedCode,
    buildDelimiters,
    prevNonSpace,
    nextNonSpace,
    enclosingBrace,
    findTopLevelChar,
    memberSlotContext,
    localBindings,
    findEnclosingLocal,
    declarationAt,
    findReferences,
    prepareRename,
    renameSymbol
};
