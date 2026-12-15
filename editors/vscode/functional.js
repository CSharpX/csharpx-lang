'use strict';

// A single declaration stands in for the Func and Action families. The
// variadic parameters here affect editor signatures, never compiler symbols.
function invokeMember(row, owner, args) {
    if (owner.namespace !== 'System' || !['Func', 'Action'].includes(owner.name)) return row;
    const inputs = args.slice();
    const type = owner.name === 'Action' ? 'void' : inputs.pop() || 'TResult';
    const params = inputs.map((type, index) => ({ type, name: 'arg' + (inputs.length > 1 ? index + 1 : '') }));
    return { ...row, type, params };
}

const name = String.raw`@?[\p{L}_][\p{L}\p{N}_]*`;
const lambda = new RegExp(String.raw`(?:(${name})|\(([^();{}]*)\))\s*=>`, 'gu');
const range = new RegExp(String.raw`\b(?:from|join)\s+(${name})\s+in\s+(.+?)\s+(?=(?:where|orderby|select|group|from|join|let|on)\b)`, 'gsu');

// Consider only parameters whose expression still encloses the cursor.
// The masked code and all recorded offsets count UTF-16 code units.
function parametersAt(code, offset, parameterTypes, elementType) {
    const prefix = code.slice(Math.max(0, code.lastIndexOf(';', offset - 1) + 1), offset);
    const start = offset - prefix.length;
    const rows = [];
    for (const query of prefix.matchAll(range)) {
        const type = elementType(query[2]);
        if (type) rows.push({ name: query[1], type, offset: start + query.index + query[0].indexOf(query[1], 4) });
    }
    for (const match of prefix.matchAll(lambda)) {
        let depth = 0, closed = false;
        for (const ch of prefix.slice(match.index + match[0].length)) {
            if ('([{'.includes(ch)) depth++;
            if (')]}'.includes(ch)) depth--;
            if (depth < 0 || (!depth && ch === ',')) { closed = true; break; }
        }
        if (closed) continue;
        const types = parameterTypes(start + match.index);
        let from = 0;
        const parameters = match[1] || match[2];
        for (const [i, param] of parameters.split(',').entries()) {
            const words = param.trim().split(/\s+/);
            const name = words.pop();
            const type = words.pop() || types?.[i];
            if (!name || !type) continue;
            const at = match[0].indexOf(name, from);
            rows.push({ name, type, offset: start + match.index + at });
            from = at + name.length;
        }
    }
    return rows;
}

module.exports = { invokeMember, parametersAt };
