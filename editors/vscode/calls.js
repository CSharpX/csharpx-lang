'use strict';

// Walk the masked buffer so that commas and parentheses in literals never
// change the active parameter. Preserve the original text for overload hints.
function activeCall(code, offset) {
    let depth = 0;
    for (let i = offset - 1; i >= 0; i--) {
        const c = code[i];
        if (c === ';' || (c === '{' && !depth)) return null;
        if (c === ')' || c === ']' || c === '}') depth++;
        if (c !== '(' && c !== '[' && c !== '{') continue;
        if (depth) { depth--; continue; }
        let end = i;
        while (end && /\s/.test(code[end - 1])) end--;
        if (c === '(' && code[end - 1] === '>') {
            while (end > 0) {
                const token = code[--end];
                if (token === '>') depth++;
                if (token === '<') depth--;
                if (!depth) break;
            }
        }
        return { open: i, end, generic: code.slice(end, i).trim() };
    }
    return null;
}

function argumentsAt(source, code, open, stop = code.length) {
    const values = [];
    let depth = 0, start = open + 1;
    for (let i = start; i <= stop; i++) {
        const c = code[i];
        const done = i === stop || (!depth && (c === ')' || c === ']' || c === ';'));
        if (done || (!depth && c === ',')) {
            const value = source.slice(start, i).trim();
            if (value || values.length || !done) values.push(value);
            if (done) break;
            start = i + 1;
        } else if ('([{<'.includes(c)) depth++;
        else if (depth && ')]}>'.includes(c) && !(c === '>' && code[i - 1] === '=')) depth--;
    }
    return values;
}

// Keep the low bits of 64-bit constants. Number would round ulong.MaxValue
// up to an invalid literal before overload resolution.
function integerLiteral(value) {
    const m = /^([+-]?)(0x[\da-f_]*[\da-f]|0b[01_]*[01]|\d(?:[\d_]*\d)?)(ul?|lu?)?$/i.exec(value);
    if (!m) return;
    const [, sign, digits, suffix = ''] = m;
    // Avoid feeding an unbounded paste into BigInt in the editor process.
    const prefix = /^0[xb]/i.exec(digits)?.[0] || '';
    const normalized = digits.slice(prefix.length).replace(/_/g, '').replace(/^0+/, '');
    if (normalized.length > 64) return;
    const magnitude = BigInt(prefix + (normalized || '0'));
    if (magnitude > 0xffffffffffffffffn) return;
    const long = /l/i.test(suffix);
    const unsigned = /u/i.test(suffix);
    if (sign === '-') {
        // Only an immediately negated signed literal can spell the signed minimum.
        if (!long && !unsigned && magnitude <= 0x80000000n) return { type: 'int', value: -magnitude };
        if (unsigned ? !long && magnitude <= 0xffffffffn : magnitude <= 0x8000000000000000n) {
            return { type: 'long', value: -magnitude };
        }
        return;
    }
    if (!long && !unsigned && magnitude <= 0x7fffffffn) return { type: 'int', value: magnitude };
    if (!long && magnitude <= 0xffffffffn) return { type: 'uint', value: magnitude };
    if (!unsigned && magnitude <= 0x7fffffffffffffffn) return { type: 'long', value: magnitude };
    return { type: 'ulong', value: magnitude };
}

function literalType(value) {
    if (value === '"' || value === 'null') return 'string';
    if (/^'(?:\\.|[^'\\\r\n])'$/.test(value)) return 'char';
    if (/^(true|false)$/.test(value)) return 'bool';
    const context = /^(?:un)?checked\s*\((.*)\)$/.exec(value);
    if (context) value = context[1].trim();
    const cast = /^\(\s*(byte|int|uint|long|ulong)\s*\)\s*(.*)$/.exec(value);
    if (cast && integerLiteral(cast[2])) return cast[1];
    const integer = integerLiteral(value);
    if (integer) return integer.type;
    if (/^[+-]?\d+$/.test(value)) return;
    if (/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:e[+-]?\d+)?[fd]?$/i.test(value)) {
        return /f$/i.test(value) ? 'float' : 'double';
    }
}

function splitNamedArgument(value) {
    const m = /^(@?[\p{L}_][\p{L}\p{N}_]*)\s*:\s*(?![:])([\s\S]*)$/u.exec(value);
    if (!m) return { name: null, expr: value };
    const name = m[1].startsWith('@') ? m[1].slice(1) : m[1];
    return { name, expr: m[2].trim() };
}

function argumentType(value, locals) {
    value = splitNamedArgument(value).expr;
    const argument = /^(in|ref|out)\s+([^\s]+)(?:\s+\S+)?$/u.exec(value);
    if (argument) {
        const type = locals.find(row => row.name === argument[2])?.type || argument[2];
        return argument[1] + ' ' + type;
    }
    if (/^(?:@|\$+|@\$|\$@)?"/.test(value)) return 'string';
    if (/^nameof\s*\(/.test(value)) return 'string';
    if (/^sizeof\s*\(/.test(value)) return 'int';
    const literal = literalType(value);
    if (literal && value !== 'null') return literal;
    const created = /^new\s+([\w.]+(?:<[^(){}]+>)?)\s*(\[)?/.exec(value);
    if (created) return created[1] + (created[2] ? '[]' : '');
    return locals.find(row => row.name === value)?.type;
}

function normalized(type) {
    return type.replace(/\bSystem\.(?:Text\.Json|Collections\.Generic|Threading(?:\.Tasks)?)\./g, '').replace(/\s/g, '');
}

// Prefer the right arity, then exact types when the arguments are simple.
// Leave conversions and ambiguous overloads to the compiler.
function bestOverload(options, args, locals) {
    const parsed = args.map(value => splitNamedArgument(value));
    const types = parsed.map(({ expr }) => argumentType(expr, locals));
    let best = 0, score = Infinity;
    for (const [i, entry] of options.entries()) {
        const params = entry.params || [];
        const lastParam = params.at(-1);
        const isParams = lastParam?.type?.startsWith('params ');
        const minArgs = params.filter((p, idx) => !p.optional && !(isParams && idx === params.length - 1)).length;
        const arityGap = args.length < minArgs
            ? minArgs - args.length
            : (!isParams && args.length > params.length ? args.length - params.length : 0);
        let distance = arityGap * (args.length + 2) + (args.length !== params.length ? 0.25 : 0);
        types.forEach((type, index) => {
            const label = parsed[index].name;
            let paramIndex = index;
            if (label) {
                paramIndex = params.findIndex(p => (p.name?.startsWith('@') ? p.name.slice(1) : p.name) === label);
                if (paramIndex < 0) {
                    distance += args.length + 1;
                    return;
                }
            } else if (isParams && index >= params.length) {
                paramIndex = params.length - 1;
            }
            if (!type || !params[paramIndex]) return;
            let actual = params[paramIndex].type;
            if (actual.startsWith('in ') && !type.startsWith('in ')) actual = actual.slice(3);
            if (actual.startsWith('params ') && !(index === params.length - 1 && type.endsWith('[]'))) {
                actual = actual.slice(7).replace(/\[\]$/, '');
            }
            if (type === 'out var' && actual.startsWith('out ')) return;
            if (params[paramIndex].full !== type && normalized(actual) !== normalized(type)) distance++;
        });
        if (distance < score) { best = i; score = distance; }
    }
    return best;
}

module.exports = { activeCall, argumentsAt, argumentType, bestOverload, integerLiteral, literalType, splitNamedArgument };
