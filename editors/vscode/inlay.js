'use strict';

const { splitType } = require('./types');
const { argumentsAt, literalType, splitNamedArgument } = require('./calls');
const { candidates, resolveCall } = require('./completion');
const {
    RESERVED_KEYWORDS, NON_TYPE_WORDS, stripAt, unmaskedCode, buildDelimiters,
    prevNonSpace, findTopLevelChar, localBindings
} = require('./references');

const TYPE_HINT = 1;
const PARAMETER_HINT = 2;

const NUMERIC_RANK = ['byte', 'short', 'ushort', 'int', 'uint', 'long', 'ulong', 'float', 'double', 'decimal'];

const NON_CALL_KEYWORDS = new Set([
    'if', 'for', 'foreach', 'while', 'switch', 'catch', 'using', 'lock', 'fixed',
    'when', 'sizeof', 'typeof', 'nameof', 'checked', 'unchecked', 'default',
    'return', 'throw', 'await', 'case', 'var', 'new'
]);

function splitTopLevelBinary(code, opPattern) {
    let depth = 0;
    for (let i = 0; i < code.length; i++) {
        const ch = code[i];
        if ('([{'.includes(ch)) { depth++; continue; }
        if (')]}'.includes(ch)) { if (depth > 0) depth--; continue; }
        if (depth !== 0) continue;
        const match = opPattern.exec(code.slice(i));
        if (match && match.index === 0) {
            return {
                op: match[0],
                left: code.slice(0, i).trim(),
                right: code.slice(i + match[0].length).trim()
            };
        }
    }
    return null;
}

function widerNumeric(left, right) {
    const a = NUMERIC_RANK.indexOf(left);
    const b = NUMERIC_RANK.indexOf(right);
    if (a < 0 || b < 0) return null;
    if ((left === 'uint' && right === 'int') || (left === 'int' && right === 'uint')) return 'long';
    return NUMERIC_RANK[Math.max(a, b)];
}

function fallbackExprType(rawExpr, maskedExpr, localsByName) {
    const expr = maskedExpr.trim();
    if (!expr || expr === 'null' || expr === 'default') return null;

    const lit = literalType(expr);
    if (lit && expr !== 'null') return lit;
    if (expr.startsWith('"') || expr.startsWith('$') || /^nameof\s*\(/.test(expr)) return 'string';
    if (/^sizeof\s*\(/.test(expr)) return 'int';
    if (/^typeof\s*\(/.test(expr)) return 'Type';

    const def = /^default\s*\(\s*([^()]+)\s*\)$/u.exec(rawExpr.trim());
    if (def) return def[1].trim();

    if (/^!\s*[\p{L}_@(!\d"']/u.test(expr)) return 'bool';

    // Collection expression [e1, e2, ...]
    if (expr.startsWith('[') && expr.endsWith(']')) {
        const items = argumentsAt(rawExpr.trim(), expr, 0);
        if (!items.length || !items[0]) return null;
        const itemTypes = items.map(it => {
            const clean = it.trim();
            return literalType(clean) || localsByName.get(clean);
        });
        if (itemTypes.every(t => t && t === itemTypes[0])) return itemTypes[0] + '[]';
        return null;
    }

    // Ternary cond ? left : right
    const qMark = splitTopLevelBinary(expr, /^\?(?![?.])/);
    if (qMark) {
        const branches = splitTopLevelBinary(qMark.right, /^:(?!:)/);
        if (branches) {
            const lt = fallbackExprType(branches.left, branches.left, localsByName) || localsByName.get(branches.left);
            const rt = fallbackExprType(branches.right, branches.right, localsByName) || localsByName.get(branches.right);
            if (lt && lt === rt) return lt;
            return null;
        }
    }

    // Boolean comparisons / logical expressions.
    if (splitTopLevelBinary(expr, /^(?:\|\||&&|==|!=|<=|>=|\bis\b)/)) return 'bool';
    const cmp = splitTopLevelBinary(expr, /^[<>](?![=<>])/);
    if (cmp && cmp.left && cmp.right && !/[<>]/.test(cmp.right)) {
        const lt = fallbackExprType(cmp.left, cmp.left, localsByName) || localsByName.get(cmp.left);
        const rt = fallbackExprType(cmp.right, cmp.right, localsByName) || localsByName.get(cmp.right);
        if (lt && rt) return 'bool';
    }

    // Additive / string concatenation / arithmetic.
    const add = splitTopLevelBinary(expr, /^[+-](?![+-=])/);
    if (add && add.left && add.right) {
        const lt = fallbackExprType(add.left, add.left, localsByName) || localsByName.get(add.left);
        const rt = fallbackExprType(add.right, add.right, localsByName) || localsByName.get(add.right);
        if (add.op === '+' && (lt === 'string' || rt === 'string')) return 'string';
        return widerNumeric(lt, rt);
    }

    const mul = splitTopLevelBinary(expr, /^[*\/%](?!=)/);
    if (mul && mul.left && mul.right) {
        const lt = fallbackExprType(mul.left, mul.left, localsByName) || localsByName.get(mul.left);
        const rt = fallbackExprType(mul.right, mul.right, localsByName) || localsByName.get(mul.right);
        return widerNumeric(lt, rt);
    }

    return localsByName.get(expr) || null;
}

function formatDisplayType(type, imports, namespace) {
    if (!type) return null;
    const activeImports = new Set([...(imports || []), namespace || '']);
    return type.replace(/\b((?:System|Microsoft)(?:\.[\w]+)+)\.([@\p{L}_][\p{L}\p{N}_]*)/gu, (full, ns, short) =>
        activeImports.has(ns) ? short : full
    ).replace(/,\s*(?=[@\p{L}_])/gu, ', ');
}

function hasUnresolvedPlaceholder(type, allowedTypeParams) {
    if (!type || type === 'var' || type === 'void' || type === 'null' || type.includes('...')) return true;
    for (const m of type.matchAll(/\bT[A-Z][\w]*\b|\bT\b/g)) {
        if (!allowedTypeParams.has(m[0])) return true;
    }
    return false;
}

function argumentSpansAt(source, code, openParen, closeParen) {
    const spans = [];
    let depth = 0;
    let segStart = openParen + 1;
    for (let i = segStart; i <= closeParen; i++) {
        const c = code[i];
        const done = i === closeParen;
        if (done || (!depth && c === ',')) {
            let s = segStart, e = i;
            while (s < e && /\s/.test(source[s])) s++;
            while (e > s && /\s/.test(source[e - 1])) e--;
            if (e > s) {
                spans.push({
                    start: s,
                    end: e,
                    text: source.slice(s, e),
                    code: code.slice(s, e)
                });
            } else if (!done || spans.length) {
                spans.push({ start: s, end: s, text: '', code: '' });
            }
            if (done) break;
            segStart = i + 1;
        } else if ('([{<'.includes(c)) {
            depth++;
        } else if (depth && ')]}>'.includes(c) && !(c === '>' && code[i - 1] === '=')) {
            depth--;
        }
    }
    return spans;
}

function isObviousArgument(arg, paramName, calleeName, paramCount) {
    if (!arg.text || !paramName || paramName === '_') return true;
    if (splitNamedArgument(arg.text).name) return true;
    if ((calleeName === 'Write' || calleeName === 'WriteLine') && paramCount === 1 && paramName === 'value') {
        return true;
    }
    // Lambda arguments (x => ..., (a, b) => ...) make delegate parameters self-evident.
    if (/^(?:(?:static|async)\s+)*(?:[@\p{L}_][\p{L}\p{N}_]*|\([^()]*\))\s*=>/u.test(arg.code)) {
        return true;
    }
    const cleaned = arg.text.replace(/^(?:(?:ref|out|in)\s+)?(?:var\s+)?/u, '').trim();
    const identMatch = /^(?:[@\p{L}_][\p{L}\p{N}_]*\s*(?:\??\.\s*))*([@\p{L}_][\p{L}\p{N}_]*)$/u.exec(cleaned);
    if (identMatch) {
        const argIdent = stripAt(identMatch[1]).toLowerCase();
        const target = paramName.toLowerCase();
        if (argIdent === target) return true;
        if (argIdent.length >= 4 && target.endsWith(argIdent)) return true;
    }
    return false;
}

function inlayHints(doc, range, projectRows = []) {
    if (!doc || !doc.text) return [];
    const source = doc.text;
    const startOffset = range?.start ? (doc.offsetAt(range.start) ?? 0) : 0;
    const endOffset = range?.end ? (doc.offsetAt(range.end) ?? source.length) : source.length;

    const code = doc._unmasked ??= unmaskedCode(source);
    const { closeOf, openOf } = doc._delimiters ??= buildDelimiters(code);
    localBindings(doc);
    const handledParens = doc._handledParens || new Set();
    const typeSpans = doc._typeSpans || [];

    const hints = [];

    // 1. Inferred type hints (: TypeName) for `var name = expr;` local declarations.
    const varDeclRe = /(?<![@.\p{L}\p{N}_])var\s+(@?[\p{L}_][\p{L}\p{N}_]*)\s*=(?![=>])/gu;
    for (const match of code.matchAll(varDeclRe)) {
        const rawName = match[1];
        const name = stripAt(rawName);
        if (name === '_' || (!rawName.startsWith('@') && RESERVED_KEYWORDS.has(name))) continue;
        const nameStart = match.index + match[0].indexOf(rawName, 3);
        const nameEnd = nameStart + rawName.length;
        if (nameEnd < startOffset || nameEnd > endOffset) continue;
        if (source.slice(nameStart, nameEnd) !== rawName) continue;

        let tokType = null;
        for (const span of typeSpans) {
            if (nameStart >= span.start && nameEnd <= span.end) {
                if (!tokType || (span.end - span.start) < (tokType.end - tokType.start)) tokType = span;
            }
        }

        const eqEnd = match.index + match[0].length;
        const semi = findTopLevelChar(code, eqEnd, code.length, ';', closeOf);
        const probeOffset = semi >= 0 ? semi : nameEnd;
        const buffer = doc.scanAt(probeOffset, false);
        if (!buffer) continue;
        if (tokType) {
            buffer.locals = buffer.locals.filter(l => l.offset >= tokType.start && l.offset < tokType.end);
        }

        // Run local type inference across buffer.locals.
        candidates(buffer, projectRows);
        const localRow = buffer.locals.find(r => r.offset === nameStart) ||
            buffer.locals.findLast?.(r => r.name === rawName && r.offset <= nameStart);

        let inferred = localRow?.type;
        if (!inferred || inferred === 'var') {
            const exprEnd = semi >= 0 ? semi : code.length;
            const rawInit = source.slice(eqEnd, exprEnd).trim();
            const maskedInit = code.slice(eqEnd, exprEnd).trim();
            const localsByName = new Map();
            for (const l of buffer.locals) {
                if (l.offset < nameStart && l.type && l.type !== 'var') localsByName.set(l.name, l.type);
            }
            inferred = fallbackExprType(rawInit, maskedInit, localsByName);
        }

        const allowedTypeParams = new Set([
            ...(buffer.activeMethod?.typeParams || []),
            ...(buffer.rows.find(r => !r.owner && r.name === buffer.owner)?.typeParams || [])
        ]);
        const imports = projectRows.implicitImports?.length
            ? new Set([...projectRows.implicitImports, ...buffer.imports]) : buffer.imports;
        const displayType = formatDisplayType(inferred, imports, buffer.namespace);
        if (!displayType || hasUnresolvedPlaceholder(displayType, allowedTypeParams)) continue;

        hints.push({
            offset: nameEnd,
            hint: {
                position: doc.positionAt(nameEnd),
                label: `: ${displayType}`,
                kind: TYPE_HINT
            }
        });
    }

    // 2. Parameter name inlay hints (paramName:) for non-obvious call arguments.
    for (let openParen = 0; openParen < code.length; openParen++) {
        if (code[openParen] !== '(') continue;
        if (handledParens.has(openParen)) continue;
        const closeParen = closeOf.get(openParen) ?? code.length;
        if (closeParen < startOffset || openParen > endOffset) continue;

        // Skip lambda parameter list `(a, b) =>`
        const afterClose = code.slice(closeParen + 1).trimStart();
        if (afterClose.startsWith('=>')) continue;

        // Inspect callee token immediately before `(` (or before `<...>`).
        let calleeEnd = prevNonSpace(code, openParen) + 1;
        if (calleeEnd <= 0) continue;
        if (code[calleeEnd - 1] === '>') {
            let depth = 0, pos = calleeEnd;
            while (pos > 0) {
                const ch = code[--pos];
                if (ch === '>') depth++;
                else if (ch === '<') {
                    depth--;
                    if (!depth) {
                        calleeEnd = prevNonSpace(code, pos) + 1;
                        break;
                    }
                } else if (ch === ';' || ch === '{' || ch === '}') {
                    calleeEnd = 0;
                    break;
                }
            }
        }
        if (calleeEnd <= 0) continue;
        const calleeMatch = /(@?[\p{L}_][\p{L}\p{N}_]*)$/u.exec(code.slice(0, calleeEnd));
        if (!calleeMatch) continue;
        const calleeRaw = calleeMatch[1];
        const calleeWord = stripAt(calleeRaw);
        if (!calleeRaw.startsWith('@') && NON_CALL_KEYWORDS.has(calleeWord)) continue;

        // Ensure this is a call site and not an unbraced/abstract method or delegate declaration.
        const beforeCalleeIdx = prevNonSpace(code, calleeEnd - calleeRaw.length);
        if (beforeCalleeIdx >= 0) {
            const ch = code[beforeCalleeIdx];
            if (ch !== '.' && ch !== ':') {
                const prevWord = /(@?[\p{L}_][\p{L}\p{N}_]*)$/u.exec(code.slice(0, beforeCalleeIdx + 1))?.[1];
                if (prevWord && prevWord !== 'new' && prevWord !== 'return' && prevWord !== 'await' &&
                    prevWord !== 'throw' && prevWord !== 'case' && prevWord !== 'else' &&
                    prevWord !== 'and' && prevWord !== 'or' && prevWord !== 'not') {
                    // Preceded by a return type or modifier word (`void Foo(...)`, `int[] Bar(...)`, `T Baz(...)`).
                    continue;
                }
                if (ch === ']' || ch === '>' || ch === '?' || ch === '*') {
                    // Preceded by array/generic/nullable/pointer return type (`int[] Foo(...)`, `Task<int> Bar(...)`).
                    const openBr = openOf.get(beforeCalleeIdx);
                    if (ch !== ']' || (openBr !== undefined && prevNonSpace(code, openBr) === openBr - 1)) {
                        if (ch === '>' || ch === '?' || ch === '*' || /^\[\s*,?\s*\]$/.test(code.slice(openBr, beforeCalleeIdx + 1))) {
                            continue;
                        }
                    }
                }
            }
        }

        const argSpans = argumentSpansAt(source, code, openParen, closeParen);
        if (!argSpans.length || (argSpans.length === 1 && !argSpans[0].text)) continue;

        const resolved = resolveCall(doc, openParen, projectRows);
        if (!resolved?.params?.length) continue;

        const { params, calleeName } = resolved;
        const lastParam = params.at(-1);
        const isParams = Boolean(lastParam?.type?.startsWith('params '));

        for (let idx = 0; idx < argSpans.length; idx++) {
            const arg = argSpans[idx];
            if (arg.start < startOffset || arg.start > endOffset) continue;
            if (idx >= params.length) break;
            if (isParams && idx === params.length - 1 && argSpans.length > params.length) break;
            const paramName = stripAt(params[idx]?.name || '');
            if (isObviousArgument(arg, paramName, calleeName, params.length)) continue;

            hints.push({
                offset: arg.start,
                hint: {
                    position: doc.positionAt(arg.start),
                    label: `${paramName}:`,
                    kind: PARAMETER_HINT,
                    paddingRight: true
                }
            });
        }
    }

    hints.sort((a, b) => a.offset - b.offset);
    return hints.map(entry => entry.hint);
}

module.exports = { inlayHints, TYPE_HINT, PARAMETER_HINT };
