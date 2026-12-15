'use strict';

const qualify = (namespace, name) => namespace ? namespace + '.' + name : name;
const parameters = row => row.typeParams?.length ? '<' + row.typeParams.join(', ') + '>' : '';

function splitType(type) {
    const start = type.indexOf('<');
    if (start < 0) return [type, []];
    const args = [];
    let depth = 0, from = start + 1;
    for (let i = from; i < type.length; i++) {
        if (depth === 0 && (type[i] === ',' || type[i] === '>')) {
            args.push(type.slice(from, i).trim());
            from = i + 1;
        }
        if (type[i] === '<' || type[i] === '[') depth++;
        if (type[i] === '>' || type[i] === ']') depth--;
    }
    return [type.slice(0, start), args];
}

function specialize(type, parameters = [], args) {
    return type.replace(/@?[\p{L}_][\p{L}\p{N}_]*/gu, name => args[parameters.indexOf(name)] || name);
}

function hierarchy(types, visible, buffer) {
    // A saved declaration may rely on a using directive from a different file.
    // Keep an unqualified fallback only when there is a single candidate.
    const unique = new Map();
    for (const type of types.values()) {
        const name = type.row.name;
        unique.set(name, unique.has(name) ? null : type);
    }
    function resolve(name, namespace) {
        return types.get(qualify(namespace, name)) || types.get(visible.get(name)?.type) || types.get(name);
    }

    // For example, Book.Entries can return List<Entry> even if only the
    // source file declaring Book imports System.Collections.Generic.
    function resultType(type, symbol) {
        if (!symbol?.file) return type;
        return type.replace(/@?[\p{L}_][\p{L}\p{N}_.]*/gu, name => {
            if (resolve(name, buffer.namespace)) return name;
            const owner = types.get(qualify(symbol.namespace, name)) || unique.get(name);
            return owner ? qualify(owner.row.namespace, name) : name;
        });
    }

    // Follow only the first declared base, and only if it is a class.
    // Stop on cycles even while an unfinished edit has broken the hierarchy.
    function lineage(type, namespace) {
        let [name, args] = splitType(type);
        let owner = resolve(name, namespace);
        const chain = [];
        const seen = new Set();
        while (owner && !seen.has(owner)) {
            seen.add(owner);
            const row = owner.row;
            const full = qualify(row.namespace, row.name);
            chain.push({ owner, args, type: args.length ? full + '<' + args.join(', ') + '>' : full });
            if (row.kind !== 'class' || !row.interfaces?.length) break;
            [name, args] = splitType(specialize(row.interfaces[0], row.typeParams, args));
            owner = resolve(name, row.namespace) || (row.file && unique.get(name));
            if (owner?.row.kind !== 'class') break;
        }
        return chain;
    }

    const enclosing = buffer.owner ? lineage(buffer.owner, buffer.namespace) : [];
    const current = enclosing[0]?.owner;
    const base = enclosing[1];

    function accessible(member, declaring, receiver, throughBase = false) {
        const access = member.access || (member.public === false ? 'private' : 'public');
        if (access === 'public' || access === 'internal' || declaring === current) return true;
        if (access !== 'protected' || !enclosing.some(t => t.owner === declaring)) return false;
        // A protected instance member can be used through base, this, or
        // another receiver whose declared type derives from the current class.
        return throughBase || member.instance === false || receiver.some(t => t.owner === current);
    }

    return { resolve, resultType, lineage, accessible, base };
}

module.exports = { qualify, parameters, splitType, specialize, hierarchy };
