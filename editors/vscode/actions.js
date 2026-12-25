'use strict';

const { maskSource } = require('./lexical');
const { stripAt, buildDelimiters, prevNonSpace, enclosingBrace, localBindings } = require('./references');

const KNOWN_BCL_IMPORTS = new Map([
    // System
    ['Span', 'System'],
    ['ReadOnlySpan', 'System'],
    ['Memory', 'System'],
    ['ReadOnlyMemory', 'System'],
    ['Console', 'System'],
    ['Math', 'System'],
    ['MathF', 'System'],
    ['Option', 'System'],
    ['Result', 'System'],
    ['IntPtr', 'System'],
    ['UIntPtr', 'System'],
    ['Random', 'System'],
    ['Convert', 'System'],
    ['BitConverter', 'System'],
    ['Array', 'System'],
    ['Environment', 'System'],
    ['OperatingSystem', 'System'],
    ['IDisposable', 'System'],
    ['IAsyncDisposable', 'System'],
    ['Exception', 'System'],
    ['InvalidOperationException', 'System'],
    ['ArgumentException', 'System'],
    ['ArgumentNullException', 'System'],
    ['ArgumentOutOfRangeException', 'System'],
    ['FormatException', 'System'],
    ['NotSupportedException', 'System'],
    ['PlatformNotSupportedException', 'System'],
    ['TimeoutException', 'System'],
    ['ObjectDisposedException', 'System'],
    ['MustDispose', 'System'],
    ['MustDisposeAttribute', 'System'],
    ['FuzzTarget', 'System'],
    ['FuzzTargetAttribute', 'System'],
    ['Func', 'System'],
    ['Action', 'System'],
    ['Predicate', 'System'],
    ['Comparison', 'System'],

    // System.Runtime.Intrinsics
    ['Vector128', 'System.Runtime.Intrinsics'],
    ['Vector256', 'System.Runtime.Intrinsics'],
    ['Sse2', 'System.Runtime.Intrinsics'],
    ['Avx2', 'System.Runtime.Intrinsics'],
    ['AdvSimd', 'System.Runtime.Intrinsics'],

    // System.Buffers
    ['NativeBuffer', 'System.Buffers'],
    ['NativeArena', 'System.Buffers'],
    ['ArrayPool', 'System.Buffers'],
    ['MemoryPool', 'System.Buffers'],
    ['IMemoryOwner', 'System.Buffers'],

    // System.Buffers.Binary & System.Buffers.Text
    ['BinaryPrimitives', 'System.Buffers.Binary'],
    ['Utf8Parser', 'System.Buffers.Text'],

    // System.Runtime.InteropServices
    ['NativeMemory', 'System.Runtime.InteropServices'],
    ['NativeLibrary', 'System.Runtime.InteropServices'],
    ['Marshal', 'System.Runtime.InteropServices'],
    ['StructLayout', 'System.Runtime.InteropServices'],
    ['StructLayoutAttribute', 'System.Runtime.InteropServices'],
    ['LayoutKind', 'System.Runtime.InteropServices'],
    ['CallingConvention', 'System.Runtime.InteropServices'],
    ['Architecture', 'System.Runtime.InteropServices'],
    ['OSPlatform', 'System.Runtime.InteropServices'],
    ['RuntimeInformation', 'System.Runtime.InteropServices'],
    ['LinkerSection', 'System.Runtime.InteropServices'],
    ['LinkerSectionAttribute', 'System.Runtime.InteropServices'],
    ['PanicHandler', 'System.Runtime.InteropServices'],
    ['PanicHandlerAttribute', 'System.Runtime.InteropServices'],
    ['UnmanagedCallersOnly', 'System.Runtime.InteropServices'],
    ['UnmanagedCallersOnlyAttribute', 'System.Runtime.InteropServices'],

    // System.Runtime.CompilerServices
    ['InlineArray', 'System.Runtime.CompilerServices'],
    ['InlineArrayAttribute', 'System.Runtime.CompilerServices'],

    // System.Collections.Immutable
    ['ImmutableArray', 'System.Collections.Immutable'],

    // System.Collections.Generic
    ['List', 'System.Collections.Generic'],
    ['Dictionary', 'System.Collections.Generic'],
    ['Queue', 'System.Collections.Generic'],
    ['Stack', 'System.Collections.Generic'],
    ['PriorityQueue', 'System.Collections.Generic'],
    ['KeyValuePair', 'System.Collections.Generic'],
    ['IEnumerable', 'System.Collections.Generic'],
    ['IAsyncEnumerable', 'System.Collections.Generic'],

    // System.Collections.Concurrent
    ['ConcurrentQueue', 'System.Collections.Concurrent'],
    ['BlockingCollection', 'System.Collections.Concurrent'],

    // System.Threading & System.Threading.Tasks & Channels
    ['Volatile', 'System.Threading'],
    ['Interlocked', 'System.Threading'],
    ['CancellationToken', 'System.Threading'],
    ['CancellationTokenSource', 'System.Threading'],
    ['Task', 'System.Threading.Tasks'],
    ['ValueTask', 'System.Threading.Tasks'],
    ['Channel', 'System.Threading.Channels'],

    // System.Text.Json
    ['JsonSerializer', 'System.Text.Json'],
    ['JsonDocument', 'System.Text.Json'],
    ['JsonElement', 'System.Text.Json'],
    ['JsonSerializable', 'System.Text.Json.Serialization'],
    ['JsonSerializableAttribute', 'System.Text.Json.Serialization'],

    // System.IO, System.Linq, System.Numerics
    ['File', 'System.IO'],
    ['Path', 'System.IO'],
    ['Directory', 'System.IO'],
    ['MemoryStream', 'System.IO'],
    ['FileStream', 'System.IO'],
    ['Enumerable', 'System.Linq'],
    ['BitOperations', 'System.Numerics']
]);

// Mask comments with spaces while filling string/character literal spans with '"'
// so delimiter balancing ignores strings/comments AND prevNonSpace lands on the
// authentic closing quote of a string literal rather than its opening quote.
function commentMaskedWithStringSpans(source) {
    const token = /(?:^|(?<=[\r\n]))[ \t]*#[ \t]*(?:if|elif|else|endif|define|undef|region|endregion|error|warning)\b[^\r\n]*|\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|'(?:\\[^\r\n]|[^'\\\r\n])*(?:'|$)|\$*"""+|(?:\$@?|@\$)"|@"(?:""|[^"])*(?:"|$)|"(?:\\[^\r\n]|[^"\\\r\n])*(?:"|\\?(?=\r|\n|$))/gu;
    const out = source.split('');

    function fillSpan(start, end, ch) {
        for (let i = start; i < end; i++) {
            if (out[i] !== '\r' && out[i] !== '\n') out[i] = ch;
        }
    }

    let match;
    while ((match = token.exec(source))) {
        const text = match[0];
        const start = match.index;
        if (text.includes('"""')) {
            let d = 0;
            while (text[d] === '$') d++;
            const quotes = text.length - d;
            const closePat = '"'.repeat(quotes);
            let i = start + text.length;
            while (i < source.length) {
                if (source.startsWith(closePat, i)) {
                    let q = quotes;
                    while (source[i + q] === '"') q++;
                    if (q === quotes) { i += quotes; break; }
                    i += q;
                    continue;
                }
                i++;
            }
            fillSpan(start, Math.min(i, source.length), '"');
            token.lastIndex = Math.min(i, source.length);
        } else if (text.startsWith('$') || text.startsWith('@$')) {
            const verbatim = text.includes('@');
            let i = start + text.length;
            let braces = 0;
            while (i < source.length) {
                const c = source[i];
                if (!verbatim && !braces && (c === '\r' || c === '\n')) break;
                if ((!verbatim && c === '\\') || (verbatim && !braces && c === '"' && source[i + 1] === '"')
                    || (!braces && ((c === '{' && source[i + 1] === '{') || (c === '}' && source[i + 1] === '}')))) {
                    i += 2;
                    continue;
                }
                if (c === '{') { braces++; i++; continue; }
                if (c === '}' && braces > 0) { braces--; i++; continue; }
                if (c === '"' && !braces) { i++; break; }
                i++;
            }
            fillSpan(start, i, '"');
            token.lastIndex = i;
        } else if (text.trimStart().startsWith('#') || text.startsWith('/')) {
            fillSpan(start, token.lastIndex, ' ');
        } else {
            fillSpan(start, token.lastIndex, '"');
        }
    }
    return out.join('');
}

function rangesOverlapLine(diagRange, reqRange) {
    if (!diagRange?.start || !reqRange?.start) return true;
    const dStart = diagRange.start.line;
    const dEnd = diagRange.end?.line ?? dStart;
    const rStart = reqRange.start.line;
    const rEnd = reqRange.end?.line ?? rStart;
    return dStart <= rEnd && rStart <= dEnd;
}

function collectExistingUsings(doc) {
    const masked = maskSource(doc.text) || '';
    const existing = new Set();
    for (const m of masked.matchAll(/\b(?:global\s+)?using\s+([@\p{L}_][\p{L}\p{N}_@.]*)\s*;/gu)) {
        existing.add(m[1].replace(/\s/g, ''));
    }
    return existing;
}

function topUsingInsertLine(lines) {
    let line = 0;
    while (line < lines.length && /^[ \t]*#[ \t]*(?:define|undef)\b/.test(lines[line])) {
        line++;
    }
    return line;
}

function inferMissingNamespaces(diag, lines) {
    const code = String(diag.code || '');
    const msg = String(diag.message || '');
    const found = new Set();

    // 1. Direct compiler hint: "import System to use ..."
    const importHint = /\bimport\s+((?:System|Microsoft)(?:\.[\w]+)*)\b/i.exec(msg);
    if (importHint) {
        const rawNs = importHint[1];
        const normalized = rawNs[0].toUpperCase() + rawNs.slice(1);
        found.add(normalized);
    }

    const isUnresolvedIssue = code === 'CSXX2028' || code === 'CSXX2030' ||
        /\b(?:import|using|unresolved|unknown|undeclared|not found|could not be found|does not exist|cannot find|missing)\b/i.test(msg);

    if (!isUnresolvedIssue) return [...found];

    // 2. Quoted or generic type names inside the diagnostic message.
    for (const m of msg.matchAll(/['"`]?([A-Z][\w]*)\s*(?:<|['"`]|\b)/g)) {
        const ns = KNOWN_BCL_IMPORTS.get(m[1]);
        if (ns) found.add(ns);
    }

    // 3. Token at/on the diagnostic line in the source buffer.
    const lineIdx = diag.range?.start?.line ?? -1;
    const lineText = lines[lineIdx] || '';
    if (lineText) {
        const col = diag.range?.start?.character ?? 0;
        const left = /[@\p{L}\p{N}_]*$/u.exec(lineText.slice(0, col))[0];
        const right = /^[@\p{L}\p{N}_]*/u.exec(lineText.slice(col))[0];
        const atCursor = stripAt(left + right);
        if (atCursor && KNOWN_BCL_IMPORTS.has(atCursor)) {
            found.add(KNOWN_BCL_IMPORTS.get(atCursor));
        }
        if (!found.size) {
            for (const m of lineText.matchAll(/\b([A-Z][\w]*)\b/g)) {
                const ns = KNOWN_BCL_IMPORTS.get(m[1]);
                if (ns) found.add(ns);
            }
        }
    }

    if (!found.size && (code === 'CSXX2028' || code === 'CSXX2030')) {
        found.add('System');
    }
    return [...found];
}

function findMustDisposeLine(doc, diag, lines) {
    const diagLine = diag.range?.start?.line ?? 0;
    const candidate = lines[diagLine] ?? '';
    const trimmed = candidate.trimStart();
    const isDeclLine = trimmed &&
        !trimmed.startsWith('}') &&
        !trimmed.startsWith('return') &&
        !/^(?:await\s+)?using\b/.test(trimmed) &&
        /=(?![=>])/.test(trimmed);
    if (isDeclLine) return diagLine;

    // Otherwise search by variable name mentioned in the diagnostic message.
    const varMatch = /['"`]([@\p{L}_][\p{L}\p{N}_]*)['"`]/u.exec(String(diag.message || ''));
    if (varMatch) {
        const targetName = stripAt(varMatch[1]);
        const bindings = localBindings(doc);
        const diagOffset = doc.offsetAt(diag.range?.start || { line: diagLine, character: 0 }) ?? doc.text.length;
        let best = null;
        for (const b of bindings) {
            if (b.name === targetName && b.declStart <= diagOffset) {
                if (!best || b.declStart > best.declStart) best = b;
            }
        }
        if (best) {
            const line = doc.positionAt(best.declStart).line;
            const text = (lines[line] || '').trimStart();
            if (!/^(?:await\s+)?using\b/.test(text)) return line;
        }
    }
    return undefined;
}

function hasDiscardArm(masked, openBrace, closeBrace, closeOf) {
    let i = openBrace + 1;
    let armStart = true;
    while (i < closeBrace) {
        const c = masked[i];
        if (/\s/.test(c)) { i++; continue; }
        if (c === '(' || c === '[' || c === '{') {
            const close = closeOf.get(i);
            i = close !== undefined ? close + 1 : i + 1;
            armStart = false;
            continue;
        }
        if (c === ',') {
            armStart = true;
            i++;
            continue;
        }
        if (armStart && c === '_' && !/[\p{L}\p{N}_]/u.test(masked[i + 1] || '')) {
            const rest = masked.slice(i + 1, closeBrace).trimStart();
            if (rest.startsWith('=>')) return true;
        }
        armStart = false;
        i++;
    }
    return false;
}

function buildSwitchExhaustiveEdits(doc, diag, lines, eol) {
    const masked = commentMaskedWithStringSpans(doc.text);
    const { closeOf, openOf } = buildDelimiters(masked);
    const diagLine = diag.range?.start?.line ?? 0;
    const lineStartOffset = doc.offsetAt({ line: diagLine, character: 0 }) ?? 0;
    const diagOffset = doc.offsetAt(diag.range?.start || { line: diagLine, character: 0 }) ?? lineStartOffset;

    let openBrace = -1;
    // 1. Check if diagOffset is inside or on a `switch { ... }` block.
    if (masked[diagOffset] === '}' && openOf.has(diagOffset)) {
        const candidate = openOf.get(diagOffset);
        if (/\bswitch\s*$/u.test(masked.slice(0, candidate))) openBrace = candidate;
    }
    if (openBrace < 0) {
        let cur = diagOffset;
        for (let depth = 0; depth < 8 && cur >= 0; depth++) {
            const enc = enclosingBrace(masked, cur, openOf);
            if (enc < 0) break;
            if (/\bswitch\s*$/u.test(masked.slice(0, enc))) { openBrace = enc; break; }
            cur = enc;
        }
    }
    // 2. Otherwise search forward from the start of diagLine for `switch {`.
    if (openBrace < 0) {
        const switchRe = /\bswitch\s*\{/gu;
        switchRe.lastIndex = lineStartOffset;
        const m = switchRe.exec(masked);
        if (m) openBrace = m.index + m[0].length - 1;
    }
    if (openBrace < 0) return null;
    const closeBrace = closeOf.get(openBrace);
    if (closeBrace === undefined || closeBrace <= openBrace) return null;
    if (hasDiscardArm(masked, openBrace, closeBrace, closeOf)) return null;

    const openPos = doc.positionAt(openBrace);
    const closePos = doc.positionAt(closeBrace);
    const prev = prevNonSpace(masked, closeBrace);

    // Empty switch expression: `x switch { }`
    if (prev === openBrace) {
        if (openPos.line === closePos.line) {
            return [{
                range: { start: doc.positionAt(openBrace + 1), end: closePos },
                newText: ' _ => default '
            }];
        }
        const closeIndent = /^[ \t]*/.exec(lines[closePos.line] || '')[0];
        const armIndent = closeIndent + '    ';
        return [{
            range: { start: { line: closePos.line, character: 0 }, end: { line: closePos.line, character: 0 } },
            newText: `${armIndent}_ => default${eol}`
        }];
    }

    const hasComma = masked[prev] === ',';
    const afterPrevPos = doc.positionAt(prev + 1);

    // Single-line switch expression: `x switch { 1 => "a" }`
    if (openPos.line === closePos.line) {
        const trailingSpace = prev + 1 === closeBrace && doc.text[openBrace + 1] === ' ' ? ' ' : '';
        const newText = (hasComma ? ' _ => default' : ', _ => default') + trailingSpace;
        return [{
            range: { start: afterPrevPos, end: afterPrevPos },
            newText
        }];
    }

    // Multi-line switch expression.
    const armLine = doc.positionAt(prev).line;
    const closeIndent = /^[ \t]*/.exec(lines[closePos.line] || '')[0];
    const armIndent = armLine > openPos.line
        ? (/^[ \t]*/.exec(lines[armLine] || '')[0] || (closeIndent + '    '))
        : (closeIndent + '    ');

    const between = doc.text.slice(prev + 1, closeBrace);
    const hasTrailingComment = /\/\//.test(between) || /\/\*/.test(between);
    if (hasTrailingComment) {
        const edits = [];
        if (!hasComma) {
            edits.push({ range: { start: afterPrevPos, end: afterPrevPos }, newText: ',' });
        }
        edits.push({
            range: { start: { line: closePos.line, character: 0 }, end: { line: closePos.line, character: 0 } },
            newText: `${armIndent}_ => default${eol}`
        });
        return edits;
    }

    return [{
        range: { start: afterPrevPos, end: afterPrevPos },
        newText: `${hasComma ? '' : ','}${eol}${armIndent}_ => default`
    }];
}

function codeActions(doc, range, context = {}, cachedDiagnostics = []) {
    if (!doc || !doc.text) return [];
    if (Array.isArray(context?.only) && context.only.length > 0) {
        if (!context.only.some(k => k === 'quickfix' || 'quickfix'.startsWith(k + '.'))) {
            return [];
        }
    }

    const merged = new Map();
    const keyFor = d => JSON.stringify([
        d.code ?? '',
        d.message ?? '',
        d.range?.start?.line ?? -1,
        d.range?.start?.character ?? -1
    ]);

    for (const d of context?.diagnostics || []) {
        if (d && rangesOverlapLine(d.range, range)) merged.set(keyFor(d), d);
    }
    for (const d of cachedDiagnostics || []) {
        if (d && rangesOverlapLine(d.range, range)) {
            const k = keyFor(d);
            if (!merged.has(k)) merged.set(k, d);
        }
    }
    if (!merged.size) return [];

    const eol = doc.text.includes('\r\n') ? '\r\n' : '\n';
    const lines = doc.text.split(/\r?\n/);
    const existingUsings = collectExistingUsings(doc);
    const insertLine = topUsingInsertLine(lines);
    const actions = [];
    const seenTitles = new Set();

    for (const diag of merged.values()) {
        const code = String(diag.code || '');
        const msg = String(diag.message || '');

        // 1. CSXX2034: undisposed [MustDispose] / linear handle -> prefix local declaration line with `using `.
        if (code === 'CSXX2034' || /\[?MustDispose\]?|undisposed|must be disposed|linear (?:handle|resource|value)/i.test(msg)) {
            const targetLine = findMustDisposeLine(doc, diag, lines);
            if (targetLine !== undefined) {
                const rawLine = lines[targetLine] || '';
                const indentLen = /^[ \t]*/.exec(rawLine)[0].length;
                const title = "Add 'using' declaration";
                const dedupKey = `${title}@${targetLine}`;
                if (!seenTitles.has(dedupKey)) {
                    seenTitles.add(dedupKey);
                    actions.push({
                        title,
                        kind: 'quickfix',
                        diagnostics: [diag],
                        isPreferred: true,
                        changes: [{
                            file: doc.file,
                            edits: [{
                                range: {
                                    start: { line: targetLine, character: indentLen },
                                    end: { line: targetLine, character: indentLen }
                                },
                                newText: 'using '
                            }]
                        }]
                    });
                }
            }
            continue;
        }

        // 2. CSXX2036: non-exhaustive `switch` expression missing discard arm -> insert `_ => default`.
        if (code === 'CSXX2036' || /non-exhaustive|not exhaustive/i.test(msg) ||
            (/\bswitch\b/i.test(msg) && /exhaust|discard|missing.*arm|_ =>/i.test(msg))) {
            const edits = buildSwitchExhaustiveEdits(doc, diag, lines, eol);
            if (edits?.length) {
                const title = "Add '_ => default' discard arm";
                const posKey = `${title}@${edits[0].range.start.line}:${edits[0].range.start.character}`;
                if (!seenTitles.has(posKey)) {
                    seenTitles.add(posKey);
                    actions.push({
                        title,
                        kind: 'quickfix',
                        diagnostics: [diag],
                        isPreferred: true,
                        changes: [{ file: doc.file, edits }]
                    });
                }
            }
            continue;
        }

        // 3. Missing `using System;` and unresolved known BCL types -> insert `using <Namespace>;\n` at top of file.
        for (const ns of inferMissingNamespaces(diag, lines)) {
            if (existingUsings.has(ns)) continue;
            const title = `Add using ${ns};`;
            if (seenTitles.has(title)) continue;
            seenTitles.add(title);
            actions.push({
                title,
                kind: 'quickfix',
                diagnostics: [diag],
                isPreferred: true,
                changes: [{
                    file: doc.file,
                    edits: [{
                        range: {
                            start: { line: insertLine, character: 0 },
                            end: { line: insertLine, character: 0 }
                        },
                        newText: `using ${ns};${eol}`
                    }]
                }]
            });
        }
    }

    return actions;
}

module.exports = { codeActions, KNOWN_BCL_IMPORTS };
