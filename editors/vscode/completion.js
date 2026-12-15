'use strict';

// Symbolic kinds are shared by VS Code and the standalone LSP adapter.
const item = (label, kind, detail) => ({ label, kind, detail });
const methods = (...signatures) =>
    signatures.map(s => item(s.split('(')[0], 'Method', s));
const property = (label, detail) => item(label, 'Property', detail);
const keywords = 'using public private internal static extern class struct void return if else for foreach in while break continue new var int long float double bool string true false null';
const globals = [
    ...keywords.split(' ').map(word => item(word, 'Keyword', 'CSharpX keyword')),
    item('System', 'Module', 'Namespace'),
    ...['Console', 'File', 'Math'].map(name => item(name, 'Class', 'Standard library')),
    item('args', 'Variable', 'string[]')
];
const members = new Map([
    ['System', [item('IO', 'Module'), item('Console', 'Class'), item('Math', 'Class')]],
    ['IO', [item('File', 'Class')]],
    ['Console', [...methods('ReadLine()', 'Write(value)', 'WriteLine(value)'), property('Error', 'Standard error')]],
    ['Console.Error', methods('Write(value)', 'WriteLine(value)')],
    ['File', methods('ReadAllText(path)', 'WriteAllText(path, contents)', 'AppendAllText(path, contents)', 'Exists(path)')],
    ['Math', methods('Sqrt(value)', 'Abs(value)', 'Min(x, y)', 'Max(x, y)')],
    ...['int', 'long', 'double', 'float', 'Int32', 'Int64', 'Double', 'Single'].map(type => [type, methods('Parse(text)')])
]);

// Completion is lexical. Keep offsets in UTF-16 and mask comments and string
// bodies before scanning. Only the compiler decides what is actually in scope.
const ignored = /\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|@"(?:""|[^"])*(?:"|$)|"(?:\\[^\r\n]|[^"\\\r\n])*(?:"|\\?(?=\r|\n|$))/gu;
const declarations = /\b(class|struct|[\p{L}_][\p{L}\p{N}_]*(?:\s*\[\s*\])?)\s+(@?[\p{L}_][\p{L}\p{N}_]*)\s*(?=[=(;,){]|\bin\b)/gu;

function inferredType(source) {
    if (/^=\s*(?:@?"|(?:System\.)?Console\.ReadLine\(|(?:System\.IO\.)?File\.ReadAllText\()/.test(source)) return 'string';
    const creation = /^=\s*new\s*([\p{L}\p{N}_]*)\s*(\[)?/u.exec(source);
    if (!creation) return 'var';
    return creation[1] + (creation[2] ? '[]' : '');
}

function complete(source, offset) {
    let inside = false;
    const code = source.replace(ignored, (token, start) => {
        const end = start + token.length;
        const closed = token.startsWith('/') ? token.endsWith('*/')
            : token.length > (token.startsWith('@') ? 2 : 1) && token.endsWith('"');
        if (offset > start && (offset < end || (offset === end && !closed))) {
            inside = true;
        }
        return ' '.repeat(token.length);
    });
    if (inside) return [];

    const prefix = code.slice(0, offset);
    const word = /[@\p{L}\p{N}_]*$/u.exec(prefix)[0];
    const receiver = /([\p{L}\p{N}_@.]+)\.\s*$/u.exec(prefix.slice(0, offset - word.length))?.[1];
    const symbols = new Map(globals.map(entry => [entry.label, entry]));
    const types = new Map();
    for (const [, kind, name] of code.matchAll(/\b(class|struct)\s+(@?[\p{L}_][\p{L}\p{N}_]*)/gu)) {
        types.set(name, []);
        symbols.set(name, item(name, kind === 'class' ? 'Class' : 'Struct', kind));
    }
    let owner;
    for (const match of code.matchAll(declarations)) {
        const [, raw, name] = match;
        const type = raw.replace(/\s/g, '');
        const next = match.index + match[0].length;
        if (type === 'class' || type === 'struct') {
            owner = types.get(name);
        } else if (code[next] === '(' && !['return', 'new'].includes(type)) {
            const method = item(name, 'Method', type + ' ' + name + '(...)');
            owner?.push(method);
            symbols.set(name, method);
        } else if (/^(int|long|bool|string|float|double|var)(\[\])?$/.test(type) || types.has(type)) {
            if (owner && code[next] === ';') owner.push(item(name, 'Field', type));
            if (match.index < offset) {
                const detail = type === 'var' ? inferredType(source.slice(next)) : type;
                symbols.set(name, item(name, 'Variable', detail));
            }
        }
    }

    let candidates = [...symbols.values()];
    if (receiver) {
        const type = symbols.get(receiver)?.detail;
        const base = receiver.replace(/^System\.(?:IO\.)?/, '');
        candidates = members.get(base) || types.get(receiver) || types.get(type) || [];
        if (type === 'string' || type?.endsWith('[]')) {
            candidates = [property('Length', 'int')];
        }
    }
    return candidates.filter(({ label }) => label.toLowerCase().startsWith(word.toLowerCase()));
}

module.exports = { complete };
