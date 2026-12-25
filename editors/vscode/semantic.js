'use strict';

const { qualify, splitType } = require('./types');
const { entryAt, candidates, declarations, libraryFileSet } = require('./completion');
const {
    RESERVED_KEYWORDS, NON_TYPE_WORDS, TYPE_KINDS, stripAt, unmaskedCode, buildDelimiters,
    prevNonSpace, nextNonSpace, findTopLevelChar, memberSlotContext, localBindings,
    findEnclosingLocal, declarationAt
} = require('./references');

const TOKEN_TYPES = [
    'namespace',     // 0
    'type',          // 1
    'class',         // 2
    'interface',     // 3
    'enum',          // 4
    'struct',        // 5
    'typeParameter', // 6
    'parameter',     // 7
    'variable',      // 8
    'property',      // 9
    'enumMember',    // 10
    'function',      // 11
    'method',        // 12
    'macro',         // 13
    'keyword',       // 14
    'modifier',      // 15
    'comment',       // 16
    'string',        // 17
    'number',        // 18
    'operator'       // 19
];

const TOKEN_MODIFIERS = [
    'declaration',    // 1 << 0
    'readonly',       // 1 << 1
    'static',         // 1 << 2
    'async',          // 1 << 3
    'defaultLibrary'  // 1 << 4
];

const SEMANTIC_LEGEND = {
    tokenTypes: TOKEN_TYPES,
    tokenModifiers: TOKEN_MODIFIERS
};

const TYPE_IDX = Object.fromEntries(TOKEN_TYPES.map((name, idx) => [name, idx]));
const MOD_DECLARATION = 1 << 0;
const MOD_READONLY = 1 << 1;
const MOD_STATIC = 1 << 2;
const MOD_ASYNC = 1 << 3;
const MOD_DEFAULT_LIBRARY = 1 << 4;

const MODIFIER_WORDS = new Set([
    'public', 'private', 'protected', 'internal', 'static', 'readonly', 'const', 'volatile',
    'async', 'extern', 'unsafe', 'abstract', 'virtual', 'override', 'sealed', 'partial',
    'required', 'scoped'
]);

const KEYWORD_WORDS = new Set([
    'as', 'await', 'base', 'bool', 'break', 'byte', 'case', 'catch', 'char', 'checked',
    'class', 'continue', 'decimal', 'default', 'delegate', 'do', 'double', 'else', 'enum',
    'event', 'explicit', 'false', 'finally', 'fixed', 'float', 'for', 'foreach', 'goto',
    'if', 'implicit', 'in', 'int', 'interface', 'is', 'lock', 'long', 'namespace', 'new',
    'nint', 'nuint', 'null', 'object', 'operator', 'out', 'params', 'ref', 'return', 'sbyte',
    'short', 'sizeof', 'stackalloc', 'string', 'struct', 'switch', 'this', 'throw', 'true',
    'try', 'typeof', 'uint', 'ulong', 'unchecked', 'ushort', 'using', 'var', 'void', 'while'
]);

const CONTEXTUAL_KEYWORDS = new Set([
    'record', 'with', 'init', 'get', 'set', 'when', 'where', 'from', 'select', 'group',
    'by', 'orderby', 'ascending', 'descending', 'let', 'join', 'on', 'equals', 'into',
    'and', 'or', 'not', 'global'
]);

const IDENT_STICKY = /@?[\p{L}_][\p{L}\p{N}_]*/uy;
const NUM_STICKY = /(?:0[xX][\da-fA-F_]+|0[bB][01_]+|(?:\d[\d_]*(?:\.\d[\d_]*)?|\.\d[\d_]*)(?:[eE][+-]?\d[\d_]*)?)(?:[fFdDmM]|[uU][lL]?|[lL][uU]?)?/uy;
const OP_STICKY = />>>=|<<=|>>=|\?\?=|=>|==|!=|<=|>=|&&|\|\||\?\?|\?\.|>>>|<<|>>|\+=|-=|\*=|\/=|%=|&=|\|=|\^=|\+\+|--|->|[+\-*\/%&|^~!=<>?]/uy;
const PREPROC_STICKY = /[ \t]*#[ \t]*(if|elif|else|endif|define|undef|region|endregion|error|warning|nullable|pragma|line)\b/uy;

function lexSource(source) {
    const tokens = [];

    function scanPreprocLine(lineStart, limit) {
        PREPROC_STICKY.lastIndex = lineStart;
        const m = PREPROC_STICKY.exec(source);
        if (!m) return -1;
        const directive = m[1];
        const hashIdx = source.indexOf('#', lineStart);
        const dirEnd = PREPROC_STICKY.lastIndex;
        let lineEnd = dirEnd;
        while (lineEnd < limit && source[lineEnd] !== '\r' && source[lineEnd] !== '\n') lineEnd++;
        tokens.push({ start: hashIdx, end: dirEnd, kind: 'macro' });

        let i = dirEnd;
        const parseExpr = directive === 'if' || directive === 'elif' || directive === 'define' || directive === 'undef';
        while (i < lineEnd) {
            const c = source[i];
            if (c === ' ' || c === '\t') { i++; continue; }
            if (c === '/' && source[i + 1] === '/') {
                tokens.push({ start: i, end: lineEnd, kind: 'comment' });
                break;
            }
            if (c === '/' && source[i + 1] === '*') {
                const close = source.indexOf('*/', i + 2);
                const end = close >= 0 ? Math.min(limit, close + 2) : lineEnd;
                tokens.push({ start: i, end, kind: 'comment' });
                i = end;
                continue;
            }
            if (parseExpr) {
                IDENT_STICKY.lastIndex = i;
                const id = IDENT_STICKY.exec(source);
                if (id && IDENT_STICKY.lastIndex <= lineEnd) {
                    const word = id[0];
                    if (word === 'true' || word === 'false') {
                        tokens.push({ start: i, end: IDENT_STICKY.lastIndex, kind: 'keyword' });
                    } else {
                        tokens.push({
                            start: i,
                            end: IDENT_STICKY.lastIndex,
                            kind: 'macro',
                            mods: directive === 'define' ? MOD_DECLARATION : 0
                        });
                    }
                    i = IDENT_STICKY.lastIndex;
                    continue;
                }
                OP_STICKY.lastIndex = i;
                const op = OP_STICKY.exec(source);
                if (op && OP_STICKY.lastIndex <= lineEnd) {
                    tokens.push({ start: i, end: OP_STICKY.lastIndex, kind: 'operator', text: op[0] });
                    i = OP_STICKY.lastIndex;
                    continue;
                }
            }
            i += (source.codePointAt(i) > 0xFFFF) ? 2 : 1;
        }
        return i > lineEnd ? i : lineEnd;
    }

    function scanRawString(start, limit, depth) {
        let dollars = 0;
        while (start + dollars < limit && source[start + dollars] === '$') dollars++;
        let quotes = 0;
        while (start + dollars + quotes < limit && source[start + dollars + quotes] === '"') quotes++;
        const closePat = '"'.repeat(quotes);
        let segStart = start;
        let i = start + dollars + quotes;
        while (i < limit) {
            if (source.startsWith(closePat, i)) {
                let q = quotes;
                while (i + q < limit && source[i + q] === '"') q++;
                if (q === quotes) {
                    i += quotes;
                    tokens.push({ start: segStart, end: i, kind: 'string' });
                    segStart = i;
                    break;
                }
                i += q;
                continue;
            }
            if (dollars > 0 && source[i] === '{') {
                let b = 0;
                while (i + b < limit && source[i + b] === '{') b++;
                if (b >= dollars && b < 2 * dollars) {
                    const extra = b - dollars;
                    const openBrace = i + extra;
                    if (openBrace > segStart) {
                        tokens.push({ start: segStart, end: openBrace, kind: 'string' });
                    }
                    const holeEnd = scanRange(openBrace + dollars, limit, depth + 1, dollars);
                    i = Math.min(limit, holeEnd + dollars);
                    segStart = i;
                    continue;
                }
                i += b;
                continue;
            }
            i++;
        }
        if (i > segStart) tokens.push({ start: segStart, end: Math.min(i, limit), kind: 'string' });
        return Math.min(i, limit);
    }

    function scanInterpolated(start, prefixLen, verbatim, limit, depth) {
        let segStart = start;
        let i = start + prefixLen;
        while (i < limit) {
            const c = source[i];
            if (!verbatim && (c === '\r' || c === '\n')) break;
            if ((!verbatim && c === '\\') || (verbatim && c === '"' && source[i + 1] === '"')
                || (c === '{' && source[i + 1] === '{') || (c === '}' && source[i + 1] === '}')) {
                i += 2;
                continue;
            }
            if (c === '"') {
                i++;
                tokens.push({ start: segStart, end: i, kind: 'string' });
                segStart = i;
                break;
            }
            if (c === '{') {
                if (i > segStart) tokens.push({ start: segStart, end: i, kind: 'string' });
                const holeEnd = scanRange(i + 1, limit, depth + 1, 1);
                i = holeEnd < limit ? holeEnd + 1 : limit;
                segStart = i;
                continue;
            }
            i++;
        }
        if (i > segStart) tokens.push({ start: segStart, end: Math.min(i, limit), kind: 'string' });
        return Math.min(i, limit);
    }

    function scanRange(start, limit, depth, closeBraces) {
        if (depth > 128) return limit;
        let i = start;
        let atLineStart = depth === 0 && start === 0;
        let braces = 0, parens = 0, ternary = 0;

        while (i < limit) {
            if (atLineStart && depth === 0) {
                const afterPre = scanPreprocLine(i, limit);
                if (afterPre >= 0) {
                    i = afterPre;
                    atLineStart = false;
                    continue;
                }
                atLineStart = false;
            }

            const c = source[i];
            if (c === '\r' || c === '\n') {
                i++;
                if (c === '\r' && source[i] === '\n') i++;
                if (depth === 0) atLineStart = true;
                continue;
            }
            if (c === ' ' || c === '\t') {
                i++;
                continue;
            }

            // Inside interpolation hole: check closing '}' or ':format'.
            if (depth > 0) {
                if (c === '}' && braces === 0) {
                    if (closeBraces > 1) {
                        let run = 1;
                        while (i + run < limit && source[i + run] === '}' && run < closeBraces) run++;
                        if (run === closeBraces) return i;
                    } else {
                        return i;
                    }
                }
                if (c === ':' && braces === 0 && parens === 0 && ternary === 0) {
                    // Format specifier until closing brace run.
                    const fmtStart = i + 1;
                    let k = fmtStart;
                    while (k < limit) {
                        if (source[k] === '}') {
                            let run = 1;
                            while (k + run < limit && source[k + run] === '}' && run < closeBraces) run++;
                            if (run === closeBraces) break;
                        }
                        if (closeBraces === 1 && (source[k] === '\r' || source[k] === '\n')) break;
                        k++;
                    }
                    tokens.push({ start: i, end: i + 1, kind: 'punct', text: ':' });
                    if (k > fmtStart) tokens.push({ start: fmtStart, end: k, kind: 'string' });
                    return k;
                }
            }

            // Comments.
            if (c === '/' && source[i + 1] === '/') {
                let end = i + 2;
                while (end < limit && source[end] !== '\r' && source[end] !== '\n') end++;
                tokens.push({ start: i, end, kind: 'comment' });
                i = end;
                continue;
            }
            if (c === '/' && source[i + 1] === '*') {
                const close = source.indexOf('*/', i + 2);
                const end = close >= 0 ? Math.min(limit, close + 2) : limit;
                tokens.push({ start: i, end, kind: 'comment' });
                i = end;
                continue;
            }

            // Raw strings ("""...""" or $"""...""").
            if (c === '$' || (c === '"' && source[i + 1] === '"' && source[i + 2] === '"')) {
                let d = 0;
                while (i + d < limit && source[i + d] === '$') d++;
                if (source[i + d] === '"' && source[i + d + 1] === '"' && source[i + d + 2] === '"') {
                    i = scanRawString(i, limit, depth);
                    continue;
                }
            }

            // Interpolated strings ($"...", $@"...", @$"...").
            if (c === '$' && source[i + 1] === '"') {
                i = scanInterpolated(i, 2, false, limit, depth);
                continue;
            }
            if ((c === '$' && source[i + 1] === '@' && source[i + 2] === '"') ||
                (c === '@' && source[i + 1] === '$' && source[i + 2] === '"')) {
                i = scanInterpolated(i, 3, true, limit, depth);
                continue;
            }

            // Verbatim string (@"...").
            if (c === '@' && source[i + 1] === '"') {
                let end = i + 2;
                while (end < limit) {
                    if (source[end] === '"') {
                        if (source[end + 1] === '"') { end += 2; continue; }
                        end++;
                        break;
                    }
                    end++;
                }
                tokens.push({ start: i, end, kind: 'string' });
                i = end;
                continue;
            }

            // Regular string ("...").
            if (c === '"') {
                let end = i + 1;
                while (end < limit && source[end] !== '\r' && source[end] !== '\n') {
                    if (source[end] === '\\') { end = Math.min(limit, end + 2); continue; }
                    if (source[end] === '"') { end++; break; }
                    end++;
                }
                tokens.push({ start: i, end, kind: 'string' });
                i = end;
                continue;
            }

            // Character literal ('...').
            if (c === "'") {
                let end = i + 1;
                while (end < limit && source[end] !== '\r' && source[end] !== '\n') {
                    if (source[end] === '\\') { end = Math.min(limit, end + 2); continue; }
                    if (source[end] === "'") { end++; break; }
                    end++;
                }
                tokens.push({ start: i, end, kind: 'string' });
                i = end;
                continue;
            }

            // Numbers.
            if ((c >= '0' && c <= '9') ||
                (c === '.' && source[i + 1] >= '0' && source[i + 1] <= '9' && !/[\p{L}\p{N}_]/u.test(source[i - 1] || ''))) {
                NUM_STICKY.lastIndex = i;
                const num = NUM_STICKY.exec(source);
                if (num) {
                    tokens.push({ start: i, end: NUM_STICKY.lastIndex, kind: 'number' });
                    i = NUM_STICKY.lastIndex;
                    continue;
                }
            }

            // Identifiers & keywords.
            IDENT_STICKY.lastIndex = i;
            const id = IDENT_STICKY.exec(source);
            if (id) {
                tokens.push({ start: i, end: IDENT_STICKY.lastIndex, kind: 'ident', text: id[0] });
                i = IDENT_STICKY.lastIndex;
                continue;
            }

            // Track nested delimiters for interpolation format specifiers.
            if (c === '{') {
                braces++;
                tokens.push({ start: i, end: i + 1, kind: 'punct', text: c });
                i++;
                continue;
            }
            if (c === '}') {
                if (braces > 0) braces--;
                tokens.push({ start: i, end: i + 1, kind: 'punct', text: c });
                i++;
                continue;
            }
            if (c === '(' || c === '[') {
                parens++;
                tokens.push({ start: i, end: i + 1, kind: 'punct', text: c });
                i++;
                continue;
            }
            if (c === ')' || c === ']') {
                if (parens > 0) parens--;
                tokens.push({ start: i, end: i + 1, kind: 'punct', text: c });
                i++;
                continue;
            }

            if (depth > 0 && !braces && !parens) {
                if (c === '?' && source[i + 1] !== '?' && source[i + 1] !== '.') ternary++;
            }

            // Operators.
            OP_STICKY.lastIndex = i;
            const op = OP_STICKY.exec(source);
            if (op) {
                tokens.push({ start: i, end: OP_STICKY.lastIndex, kind: 'operator', text: op[0] });
                i = OP_STICKY.lastIndex;
                continue;
            }

            // Other punctuation (; , . : etc.).
            if (';,.:'.includes(c)) {
                if (depth > 0 && c === ':' && !braces && !parens && ternary > 0) ternary--;
                tokens.push({ start: i, end: i + 1, kind: 'punct', text: c });
                i++;
                continue;
            }

            i += (source.codePointAt(i) > 0xFFFF) ? 2 : 1;
        }
        return limit;
    }

    scanRange(0, source.length, 0, 1);
    return tokens;
}

function isStdlibNamespace(ns) {
    return Boolean(ns && (ns === 'System' || ns.startsWith('System.') || ns === 'Microsoft' || ns.startsWith('Microsoft.')));
}

function isStdlibSymbol(symbol, entry) {
    if (symbol?.file) return libraryFileSet.has(symbol.file);
    if (!symbol && entry?.detail === 'Standard library') return true;
    if (!symbol && entry && ['Method', 'Property'].includes(entry.kind)) return true;
    return false;
}

function collectDirectiveTokens(code) {
    const map = new Map();
    const directiveRe = /\b(?:global\s+)?(using|namespace)\s+(@?[\p{L}_][\p{L}\p{N}_]*(?:\s*\.\s*@?[\p{L}_][\p{L}\p{N}_]*)*)\s*(?=[;{])/gu;
    for (const match of code.matchAll(directiveRe)) {
        const kind = match[1];
        const qualifiedText = match[2];
        const cleanPath = qualifiedText.replace(/\s/g, '').split('.').map(stripAt).join('.');
        const qOffset = match.index + match[0].indexOf(qualifiedText, kind.length);
        const mods = kind === 'namespace'
            ? MOD_DECLARATION
            : (isStdlibNamespace(cleanPath) ? MOD_DEFAULT_LIBRARY : 0);
        for (const seg of qualifiedText.matchAll(/@?[\p{L}_][\p{L}\p{N}_]*/gu)) {
            map.set(qOffset + seg.index, { type: 'namespace', mods });
        }
    }
    return map;
}

function collectTypeParamScopes(doc, code, closeOf, declRows) {
    const declMap = new Map();
    const scopes = [];
    for (const row of declRows) {
        if (!row.typeParams?.length || row.offset === undefined) continue;
        // Skip synthesized record methods pointing at record name.
        if (row.kind === 'method' && row.owner && doc.text.slice(row.offset).startsWith(row.owner) && row.name !== row.owner) continue;
        const afterName = nextNonSpace(code, row.offset + row.name.length);
        if (afterName < 0 || code[afterName] !== '<') continue;
        const closeAngle = findTopLevelChar(code, afterName + 1, code.length, '>', closeOf);
        if (closeAngle < 0) continue;
        const paramNames = new Set(row.typeParams.map(stripAt));
        const slice = code.slice(afterName + 1, closeAngle);
        for (const m of slice.matchAll(/@?[\p{L}_][\p{L}\p{N}_]*/gu)) {
            const pName = stripAt(m[0]);
            if (paramNames.has(pName)) {
                declMap.set(afterName + 1 + m.index, { type: 'typeParameter', mods: MOD_DECLARATION });
            }
        }
        // Compute lexical end of this generic declaration.
        let cursor = closeAngle + 1;
        while (cursor < code.length) {
            const ch = code[cursor];
            if (ch === '(') {
                const cp = closeOf.get(cursor);
                if (cp !== undefined) { cursor = cp + 1; continue; }
            }
            if (ch === '{') {
                const cb = closeOf.get(cursor);
                cursor = cb !== undefined ? cb + 1 : code.length;
                break;
            }
            if (ch === '=' && code[cursor + 1] === '>') {
                const semi = findTopLevelChar(code, cursor + 2, code.length, ';', closeOf);
                cursor = semi >= 0 ? semi + 1 : code.length;
                break;
            }
            if (ch === ';') {
                cursor++;
                break;
            }
            cursor++;
        }
        scopes.push({ start: afterName, end: cursor, names: paramNames });
    }
    return { declMap, scopes };
}

function collectGenericBracketIndices(code, closeOf, rawTokens, classifiedByStart) {
    const genericAngles = new Set();
    for (let idx = 0; idx < rawTokens.length; idx++) {
        const tok = rawTokens[idx];
        if (tok.kind !== 'operator' || tok.text !== '<') continue;
        const prev = rawTokens[idx - 1];
        if (!prev || prev.kind !== 'ident') continue;
        const prevClass = classifiedByStart.get(prev.start);
        if (prevClass && (prevClass.type === 'variable' || prevClass.type === 'parameter' || prevClass.type === 'number')) {
            continue;
        }
        const close = findTopLevelChar(code, tok.start + 1, Math.min(code.length, tok.start + 256), '>', closeOf);
        if (close < 0) continue;
        const inner = code.slice(tok.start + 1, close);
        if (!/^[\p{L}\p{N}_@.,?\s\[\]*<>]+$/u.test(inner)) continue;
        genericAngles.add(tok.start);
        genericAngles.add(close);
    }
    return genericAngles;
}

function classifyDeclarationRow(row, ownerKinds) {
    let mods = MOD_DECLARATION;
    if (row.kind === 'class') {
        if (row.static) mods |= MOD_STATIC;
        return { type: 'class', mods };
    }
    if (row.kind === 'struct') {
        if (row.readonly) mods |= MOD_READONLY;
        return { type: 'struct', mods };
    }
    if (row.kind === 'interface') return { type: 'interface', mods };
    if (row.kind === 'enum') return { type: 'enum', mods };
    if (row.kind === 'delegate') return { type: 'type', mods };
    if (row.kind === 'constructor') {
        const ownerKind = ownerKinds.get(qualify(row.namespace, row.owner));
        return { type: ownerKind === 'struct' ? 'struct' : 'class', mods };
    }
    if (row.kind === 'method') {
        if (row.async) mods |= MOD_ASYNC;
        if (!row.owner) return { type: 'function', mods };
        if (row.instance === false) mods |= MOD_STATIC;
        return { type: 'method', mods };
    }
    if (row.kind === 'property') {
        if (row.instance === false) mods |= MOD_STATIC;
        if (!row.setter || row.setter === 'readonly') mods |= MOD_READONLY;
        return { type: 'property', mods };
    }
    if (row.kind === 'field') {
        const ownerKind = ownerKinds.get(qualify(row.namespace, row.owner));
        if (ownerKind === 'enum') {
            return { type: 'enumMember', mods: mods | MOD_STATIC | MOD_READONLY };
        }
        if (row.instance === false) mods |= MOD_STATIC;
        if (row.const || row.setter === 'readonly' || row.setter === 'constructor') mods |= MOD_READONLY;
        return { type: 'property', mods };
    }
    return null;
}

function classifyResolvedEntry(entry, index) {
    const sym = entry.symbol;
    let mods = isStdlibSymbol(sym, entry) ? MOD_DEFAULT_LIBRARY : 0;
    if (entry.kind === 'Module') {
        if (isStdlibNamespace(entry.namespace)) mods |= MOD_DEFAULT_LIBRARY;
        return { type: 'namespace', mods };
    }
    if (entry.kind === 'Class') {
        if (sym?.static || entry.detail === 'Standard library') mods |= MOD_STATIC;
        return { type: 'class', mods };
    }
    if (entry.kind === 'Struct') {
        if (sym?.readonly) mods |= MOD_READONLY;
        return { type: 'struct', mods };
    }
    if (entry.kind === 'Interface') return { type: 'interface', mods };
    if (entry.kind === 'Enum') return { type: 'enum', mods };
    if (entry.kind === 'Function') return { type: 'type', mods };
    if (entry.kind === 'Constructor') {
        const owner = sym && index.types.get(qualify(sym.namespace, sym.owner || sym.name));
        const kind = owner?.row?.kind === 'struct' ? 'struct' : 'class';
        if (owner?.row?.readonly) mods |= MOD_READONLY;
        if (owner?.row && isStdlibSymbol(owner.row)) mods |= MOD_DEFAULT_LIBRARY;
        return { type: kind, mods };
    }
    if (entry.kind === 'EnumMember') {
        return { type: 'enumMember', mods: mods | MOD_STATIC | MOD_READONLY };
    }
    if (entry.kind === 'Property' || entry.kind === 'Field') {
        if (sym?.instance === false || !sym) mods |= MOD_STATIC;
        if (sym && (sym.const || sym.setter === 'readonly' || sym.setter === 'constructor' || (sym.kind === 'property' && !sym.setter))) {
            mods |= MOD_READONLY;
        }
        return { type: 'property', mods };
    }
    if (entry.kind === 'Method') {
        if (sym?.async) mods |= MOD_ASYNC;
        if (sym && !sym.owner && !sym.namespace && !isStdlibSymbol(sym)) {
            return { type: 'function', mods };
        }
        if (sym?.instance === false || !sym) mods |= MOD_STATIC;
        return { type: 'method', mods };
    }
    if (entry.kind === 'Variable') {
        if (entry.label === 'args' && !sym) return { type: 'variable', mods: MOD_DEFAULT_LIBRARY };
        return { type: 'variable', mods };
    }
    return null;
}

function isInsideAttribute(code, pos, openOf) {
    for (let i = pos - 1; i >= 0; i--) {
        const ch = code[i];
        if (ch === ')' || ch === ']' || ch === '}') {
            const open = openOf.get(i);
            if (open !== undefined) { i = open; continue; }
            return false;
        }
        if (ch === '(') continue;
        if (ch === '[') {
            const prev = prevNonSpace(code, i);
            return prev < 0 || '{};,)[]'.includes(code[prev]);
        }
        if (ch === ';' || ch === '{' || ch === '}') return false;
    }
    return false;
}

function collectLocalFunctions(code, closeOf, typeSpans, declRows) {
    const declMap = new Map();
    const callNames = new Map();
    const memberOffsets = new Set(declRows.map(r => r.offset));
    const fnRe = /(?<![@.\p{L}\p{N}_])((?:(?:static|async|unsafe|extern)\s+)*)(@?[\p{L}_][\p{L}\p{N}_.]*(?:\s*<[^;{}()]+>)?(?:\s*\[\s*,?\s*\])?(?:\s*\?)?)\s+(@?[\p{L}_][\p{L}\p{N}_]*)(?:\s*<[^;{}()]+>)?\s*\(/gu;
    for (const match of code.matchAll(fnRe)) {
        const abs = match.index;
        const modifiers = match[1] || '';
        const retType = match[2].trim();
        const rawName = match[3];
        const fnName = stripAt(rawName);
        const retBase = /^@?[\p{L}_][\p{L}\p{N}_]*/u.exec(retType)?.[0];
        if (!retBase || NON_TYPE_WORDS.has(retBase) || RESERVED_KEYWORDS.has(fnName)) continue;
        const openParen = abs + match[0].length - 1;
        const closeParen = closeOf.get(openParen);
        if (closeParen === undefined) continue;
        const afterParen = nextNonSpace(code, closeParen + 1);
        if (afterParen < 0) continue;
        const hasBody = code[afterParen] === '{' || (code[afterParen] === '=' && code[afterParen + 1] === '>');
        if (!hasBody) continue;
        const nameOffset = abs + match[0].lastIndexOf(rawName, match[0].length - 2);
        if (memberOffsets.has(nameOffset)) continue;
        let inTypeRoot = false;
        for (const span of typeSpans) {
            if (nameOffset > span.start && nameOffset < span.end) {
                let depth = 0;
                for (let k = span.start; k < nameOffset; k++) {
                    if (code[k] === '{') depth++;
                    else if (code[k] === '}') depth--;
                }
                if (depth <= 1) { inTypeRoot = true; break; }
            }
        }
        if (inTypeRoot) continue;
        const mods = (/\basync\b/.test(modifiers) ? MOD_ASYNC : 0) | (/\bstatic\b/.test(modifiers) ? MOD_STATIC : 0);
        declMap.set(nameOffset, { type: 'function', mods: mods | MOD_DECLARATION });
        callNames.set(fnName, { type: 'function', mods });
    }
    return { declMap, callNames };
}

function semanticTokens(doc, projectRows = []) {
    if (!doc || !doc.text) return { data: [] };
    const source = doc.text;
    const code = doc._unmasked ??= unmaskedCode(source);
    const { closeOf, openOf } = doc._delimiters ??= buildDelimiters(code);
    const declRows = doc.declarations();
    localBindings(doc);
    const typeSpans = doc._typeSpans || [];

    const baseBuffer = doc.scanAt(source.length, false) || { rows: declRows, imports: new Set(['']), namespace: '' };
    const index = declarations(baseBuffer, projectRows);

    const ownerKinds = new Map();
    for (const [full, info] of index.types) ownerKinds.set(full, info.row.kind);
    for (const row of declRows) {
        if (!row.owner && TYPE_KINDS.has(row.kind)) ownerKinds.set(qualify(row.namespace, row.name), row.kind);
    }

    const directiveTokens = collectDirectiveTokens(code);
    const { declMap: typeParamDecls, scopes: typeParamScopes } = collectTypeParamScopes(doc, code, closeOf, declRows);
    const { declMap: localFnDecls, callNames: localFnCalls } = collectLocalFunctions(code, closeOf, typeSpans, declRows);

    const rawTokens = lexSource(source);
    const classifiedByStart = new Map();

    for (let idx = 0; idx < rawTokens.length; idx++) {
        const tok = rawTokens[idx];
        if (tok.kind !== 'ident') continue;
        const raw = tok.text;
        const escaped = raw.startsWith('@');
        const name = stripAt(raw);

        // 1. Namespace / using directive segments.
        const dirHit = directiveTokens.get(tok.start);
        if (dirHit) {
            classifiedByStart.set(tok.start, dirHit);
            continue;
        }

        // 2. Generic type parameter declaration (<T, U>).
        const tpDecl = typeParamDecls.get(tok.start);
        if (tpDecl) {
            classifiedByStart.set(tok.start, tpDecl);
            continue;
        }

        // 2b. Local / top-level function declaration.
        const fnDecl = localFnDecls.get(tok.start);
        if (fnDecl) {
            classifiedByStart.set(tok.start, fnDecl);
            continue;
        }

        // 3. Authentic type or member declaration in this file.
        const decl = declarationAt(doc, { start: tok.start, end: tok.end, raw, name });
        if (decl) {
            const info = classifyDeclarationRow(decl, ownerKinds);
            if (info) {
                classifiedByStart.set(tok.start, info);
                continue;
            }
        }

        const prevTok = rawTokens[idx - 1];
        const afterDot = prevTok?.kind === 'punct' && prevTok.text === '.' ||
            prevTok?.kind === 'operator' && prevTok.text === '?.';
        const slot = memberSlotContext(code, tok.start, tok.end, openOf);

        // 4. Named call argument label (paramName: expr).
        if (slot?.kind === 'namedArg') {
            classifiedByStart.set(tok.start, { type: 'parameter', mods: 0 });
            continue;
        }

        // 5. Enclosing local variable or parameter binding.
        if (!afterDot && !slot) {
            const binding = findEnclosingLocal(doc, { start: tok.start, end: tok.end, raw, name });
            if (binding) {
                let mods = tok.start === binding.declStart ? MOD_DECLARATION : 0;
                if (binding.readonly) mods |= MOD_READONLY;
                classifiedByStart.set(tok.start, {
                    type: binding.kind === 'parameter' ? 'parameter' : 'variable',
                    mods
                });
                continue;
            }
        }

        // 6. Modifiers and keywords (only when unescaped and not after '.').
        if (!escaped && !afterDot && !slot) {
            if (MODIFIER_WORDS.has(name)) {
                classifiedByStart.set(tok.start, { type: 'modifier', mods: 0 });
                continue;
            }
            if (KEYWORD_WORDS.has(name)) {
                classifiedByStart.set(tok.start, { type: 'keyword', mods: 0 });
                continue;
            }
            if (CONTEXTUAL_KEYWORDS.has(name)) {
                classifiedByStart.set(tok.start, { type: 'keyword', mods: 0 });
                continue;
            }
        }

        // 7. Active generic type parameter usage.
        if (!afterDot && !slot) {
            if (typeParamScopes.some(s => tok.start >= s.start && tok.end <= s.end && s.names.has(name))) {
                classifiedByStart.set(tok.start, { type: 'typeParameter', mods: 0 });
                continue;
            }
        }

        // 8. Scoped project / stdlib / member resolution via entryAt.
        let tokType = null;
        for (const span of typeSpans) {
            if (tok.start >= span.start && tok.end <= span.end) {
                if (!tokType || (span.end - span.start) < (tokType.end - tokType.start)) tokType = span;
            }
        }
        const scopedSource = tokType ? {
            scanAt(off, allowLiteral) {
                const buf = doc.scanAt(off, allowLiteral);
                return buf && {
                    ...buf,
                    locals: buf.locals.filter(l => l.offset >= tokType.start && l.offset < tokType.end)
                };
            }
        } : doc;

        if (!afterDot && !slot && localFnCalls.has(name)) {
            const nextIdx = nextNonSpace(code, tok.end);
            if (nextIdx >= 0 && (code[nextIdx] === '(' || code[nextIdx] === '<')) {
                classifiedByStart.set(tok.start, localFnCalls.get(name));
                continue;
            }
        }

        const entry = entryAt(scopedSource, tok.start, projectRows);
        if (entry && stripAt(entry.label) === name) {
            const info = classifyResolvedEntry(entry, index);
            if (info) {
                classifiedByStart.set(tok.start, info);
                continue;
            }
        }

        // 9. Object initializer { Prop = ... } and property pattern { Prop: ... } fallback.
        if (slot?.kind === 'initializer') {
            const buffer = scopedSource.scanAt(tok.start, false);
            if (buffer) {
                const before = code.slice(0, slot.brace).trimEnd();
                const copy = /\s+with$/.exec(before);
                const newMatch = /\bnew\s+([@\p{L}\p{N}_.<>,?\s]+?)(?:\s*\([^;{}]*\))?$/u.exec(before);
                const targetExpr = copy ? before.slice(0, copy.index).trimEnd()
                    : newMatch ? 'new ' + newMatch[1].trim() + '()' : before;
                const found = candidates(buffer, projectRows, targetExpr)
                    .find(e => stripAt(e.label) === name && ['Field', 'Property'].includes(e.kind));
                if (found) {
                    classifiedByStart.set(tok.start, classifyResolvedEntry(found, index));
                    continue;
                }
            }
        }
        if (slot?.kind === 'pattern') {
            classifiedByStart.set(tok.start, { type: 'property', mods: 0 });
            continue;
        }

        // 10. Attribute short name fallback: [MustDispose], [StructLayout(...)], [InlineArray(4)], etc.
        if (!afterDot && isInsideAttribute(code, tok.start, openOf)) {
            const attrName = name.endsWith('Attribute') ? name : name + 'Attribute';
            const attrType = index.unique.get(attrName) ||
                index.types.get('System.' + attrName) ||
                index.types.get('System.Runtime.InteropServices.' + attrName) ||
                index.types.get('System.Runtime.CompilerServices.' + attrName) ||
                index.types.get('System.Text.Json.Serialization.' + attrName);
            if (attrType) {
                const mods = isStdlibSymbol(attrType.row) ? MOD_DEFAULT_LIBRARY : 0;
                classifiedByStart.set(tok.start, { type: 'class', mods });
                continue;
            }
        }

        // 11. Direct unambiguous type lookup (e.g. new ICounter[4] or unimported unambiguous reference).
        if (!afterDot) {
            const directType = index.types.get(qualify(baseBuffer.namespace, name)) || index.unique.get(name);
            if (directType?.row && TYPE_KINDS.has(directType.row.kind)) {
                const kind = directType.row.kind === 'delegate' ? 'type' : directType.row.kind;
                let mods = isStdlibSymbol(directType.row) ? MOD_DEFAULT_LIBRARY : 0;
                if (directType.row.static) mods |= MOD_STATIC;
                if (directType.row.readonly) mods |= MOD_READONLY;
                classifiedByStart.set(tok.start, { type: kind, mods });
            }
        }
    }

    const genericAngles = collectGenericBracketIndices(code, closeOf, rawTokens, classifiedByStart);

    // Flatten into single-line UTF-16 tokens and delta-encode.
    const starts = doc.lineStarts();
    const singleLine = [];

    function emitSpan(start, end, typeName, mods) {
        if (end <= start) return;
        const typeIdx = TYPE_IDX[typeName];
        if (typeIdx === undefined) return;
        const startPos = doc.positionAt(start);
        const endPos = doc.positionAt(end);
        if (startPos.line === endPos.line) {
            const len = end - start;
            if (len > 0) singleLine.push({ line: startPos.line, character: startPos.character, length: len, type: typeIdx, mods });
            return;
        }
        for (let ln = startPos.line; ln <= endPos.line; ln++) {
            const segStart = ln === startPos.line ? start : starts[ln];
            let lineLimit = starts[ln + 1] ?? source.length;
            while (lineLimit > segStart && (source[lineLimit - 1] === '\r' || source[lineLimit - 1] === '\n')) {
                lineLimit--;
            }
            const segEnd = ln === endPos.line ? Math.min(end, lineLimit) : lineLimit;
            if (segEnd > segStart) {
                singleLine.push({
                    line: ln,
                    character: segStart - starts[ln],
                    length: segEnd - segStart,
                    type: typeIdx,
                    mods
                });
            }
        }
    }

    for (const tok of rawTokens) {
        if (tok.kind === 'punct') continue;
        if (tok.kind === 'operator') {
            if ((tok.text === '<' || tok.text === '>') && genericAngles.has(tok.start)) continue;
            emitSpan(tok.start, tok.end, 'operator', 0);
        } else if (tok.kind === 'comment') {
            emitSpan(tok.start, tok.end, 'comment', 0);
        } else if (tok.kind === 'string') {
            emitSpan(tok.start, tok.end, 'string', 0);
        } else if (tok.kind === 'number') {
            emitSpan(tok.start, tok.end, 'number', 0);
        } else if (tok.kind === 'macro') {
            emitSpan(tok.start, tok.end, 'macro', tok.mods || 0);
        } else if (tok.kind === 'keyword') {
            emitSpan(tok.start, tok.end, 'keyword', 0);
        } else if (tok.kind === 'ident') {
            const info = classifiedByStart.get(tok.start);
            if (info) emitSpan(tok.start, tok.end, info.type, info.mods || 0);
        }
    }

    singleLine.sort((a, b) => a.line - b.line || a.character - b.character);
    const data = [];
    let prevLine = 0, prevChar = 0;
    for (const item of singleLine) {
        const deltaLine = item.line - prevLine;
        const deltaStart = deltaLine === 0 ? item.character - prevChar : item.character;
        if (deltaLine < 0 || (deltaLine === 0 && deltaStart < 0)) continue;
        data.push(deltaLine, deltaStart, item.length, item.type, item.mods);
        prevLine = item.line;
        prevChar = item.character;
    }
    return { data };
}

module.exports = { SEMANTIC_LEGEND, TOKEN_TYPES, TOKEN_MODIFIERS, semanticTokens };
