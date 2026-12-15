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

function literalType(value) {
    if (value === '"' || value === 'null') return 'string';
    if (/^(true|false)$/.test(value)) return 'bool';
    const integer = /^[+-]?(?:0x[\da-f_]+|0b[01_]+|\d[\d_]*)(l?)$/i.exec(value);
    if (integer) return integer[1] ? 'long' : 'int';
    if (/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:e[+-]?\d+)?[fd]?$/i.test(value)) {
        return /f$/i.test(value) ? 'float' : 'double';
    }
}

function argumentType(value, locals) {
    const argument = /^(ref|out)\s+([^\s]+)(?:\s+\S+)?$/u.exec(value);
    if (argument) {
        const type = locals.find(row => row.name === argument[2])?.type || argument[2];
        return argument[1] + ' ' + type;
    }
    if (/^(?:@|\$@?|@\$)?"/.test(value)) return 'string';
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
    const types = args.map(value => argumentType(value, locals));
    let best = 0, score = Infinity;
    for (const [i, entry] of options.entries()) {
        const params = entry.params || [];
        let distance = Math.abs(params.length - args.length) * (args.length + 1);
        types.forEach((type, index) => {
            if (!type || !params[index]) return;
            const actual = params[index].type;
            if (type === 'out var' && actual.startsWith('out ')) return;
            if (normalized(actual) !== normalized(type)) distance++;
        });
        if (distance < score) { best = i; score = distance; }
    }
    return best;
}

module.exports = { activeCall, argumentsAt, bestOverload, literalType };
