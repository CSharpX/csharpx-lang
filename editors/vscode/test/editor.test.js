'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { once } = require('node:events');
const { spawn } = require('node:child_process');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { pathToFileURL } = require('node:url');
const { complete, definition, hover, signatureHelp } = require('../completion');
const { location, ProjectSymbols } = require('../symbols');
const { targetFor } = require('../checks');
const { frame, responses } = require('./client');
const { Editor, Snapshot } = require('../documents');
const { activate } = require('../extension');
const { SEMANTIC_LEGEND, semanticTokens } = require('../semantic');
const { inlayHints } = require('../inlay');
const { codeActions } = require('../actions');

function labels(text) {
    return complete(text, text.length).map(item => item.label);
}

const stringMembers = [
    'Length', 'Trim', 'TrimStart', 'TrimEnd', 'ToUpper', 'ToUpperInvariant', 'ToLower', 'ToLowerInvariant',
    'PadLeft', 'PadRight', 'Split', 'Contains', 'IndexOf', 'LastIndexOf', 'StartsWith', 'EndsWith',
    'Replace', 'Insert', 'Remove', 'Substring', 'Equals'
];
const arrayMembers = ['Length', 'Rank', 'GetLength'];

test('qualified standard library members and lexical symbols', () => {
    assert.deepEqual(labels('System.Console.Error.W'), ['Write', 'WriteLine']);
    assert.deepEqual(labels('System.IO.File.Re'),
        ['ReadAllText', 'ReadAllLines', 'ReadAllBytes', 'ReadAllTextAsync', 'ReadAllLinesAsync', 'ReadAllBytesAsync', 'ResolveLinkTarget']);
    assert.deepEqual(labels('Math.Sq'), ['Sqrt']);
    assert.deepEqual(labels('args.L'), ['Length']);
    assert.deepEqual(labels('double.P'), ['Parse', 'PositiveInfinity']);
    assert.deepEqual(labels('int[] data = new int[2]; data.'), arrayMembers);
    assert.deepEqual(labels('var data = new int[] {1,2}; data.'), arrayMembers);
    assert.deepEqual(labels('var name = Console.ReadLine(); name.'), stringMembers);
    assert.deepEqual(labels('int count = 0; Console.WriteLine(cou'), ['count']);
    assert.deepEqual(labels('class C { public static int Add(int x) => x; } C.'), ['Add']);
    assert.deepEqual(labels('class C { static int Local(int x) => x; } C.'), []);
    assert.deepEqual(labels('struct Point { public int X; } var p = new Point(); p.'), ['X']);
    assert.deepEqual(labels('// Console.'), []);
    assert.deepEqual(labels('/* int ghost = 2; */ gho'), []);
    assert.deepEqual(labels('Console.WriteLine("Console.'), []);
    assert.ok(labels('for').includes('foreach'));
    for (const word of ['switch', 'case', 'default', 'when', 'do', 'is', 'and', 'or', 'not']) {
        assert.ok(labels(word).includes(word), word);
    }
});

test('positional records expose their constructor, properties and generated methods', () => {
    const declaration = 'namespace Demo; public sealed record class Ticket(\r\n    int Id, /* 🌎 */ string? Title, bool Open); ';
    const source = declaration + 'var record = new Ticket(1, null, true); ';
    const all = ['Id', 'Title', 'Open', 'Equals', 'GetHashCode', 'ToString', 'Deconstruct'];
    assert.deepEqual(labels(source + 'record.'), all);
    assert.deepEqual(labels(source + 'Ticket.'), []);
    assert.deepEqual(labels(source + 'record.Title?.'), stringMembers);
    assert.deepEqual(labels(source + 'record.ToString().'), stringMembers);
    assert.deepEqual(labels(source + 'class Another : Tick'), []);
    const call = declaration + 'new Ticket(1, ';
    const help = signatureHelp(call, call.length);
    assert.equal(help.signatures[0].label, 'Ticket(int Id, string? Title, bool Open)');
    assert.equal(help.activeParameter, 1);
    assert.equal(definition(call, call.indexOf('new Ticket') + 4).offset, source.indexOf('Ticket'));
    const property = source + 'record.Title';
    assert.equal(hover(property, property.length), 'string? Demo.Ticket.Title');
    assert.equal(hover(source, source.indexOf('Title')), 'string? Demo.Ticket.Title');
    assert.equal(definition(property, property.length).offset, source.indexOf('Title'));
    const method = source + 'record.Equals(';
    assert.equal(signatureHelp(method, method.length).signatures[0].label, 'bool Equals(Ticket other)');
    assert.equal(definition(method, method.length - 1).offset, source.indexOf('Ticket'));
    const zero = 'record Empty(); new Empty(';
    assert.equal(signatureHelp(zero, zero.length).signatures[0].label, 'Empty()');
    assert.deepEqual(labels('record Empty(); new Empty().De'), []);
    assert.deepEqual(labels('record Single(string Name); new Single("x").De'), ['Deconstruct']);
    const unpack = source + 'record.Deconstruct(out var id, ';
    const outputs = signatureHelp(unpack, unpack.length);
    assert.equal(outputs.signatures[0].label, 'void Deconstruct(out int Id, out string? Title, out bool Open)');
    assert.equal(outputs.activeParameter, 1);
    assert.equal(definition(unpack, unpack.indexOf('Deconstruct')).offset, declaration.indexOf('Ticket'));
    assert.deepEqual(labels(unpack + 'out var title, out bool open); title?.'), stringMembers);
});

test('positional record structs expose default and positional constructors and writable or init properties', () => {
    assert.ok(labels('readon').includes('readonly'));
    for (const modifier of ['', 'readonly ']) {
        const source = 'namespace Sales; public ' + modifier + 'record struct Row(int Id, string? Label); ' +
            'var row = new Row(42, null); ';
        const info = complete(source + 'Ro', source.length + 2).find(entry => entry.label === 'Row');
        assert.deepEqual(info, { label: 'Row', kind: 'Struct', detail: modifier + 'record struct Sales.Row' });
        assert.equal(hover(source, source.indexOf('Label')), 'string? Sales.Row.Label');
        const property = source + 'row.Label';
        const field = definition(property, property.length);
        assert.equal(field.kind, 'property');
        assert.equal(field.setter, modifier ? 'init' : 'public');
        assert.equal(field.offset, source.indexOf('Label'));
        assert.deepEqual(labels(source + 'row.'), ['Id', 'Label', 'Equals', 'GetHashCode', 'ToString', 'Deconstruct']);
        assert.deepEqual(labels(source + 'Row.'), []);
        assert.deepEqual(labels(source + 'class Derived : Ro'), []);
        for (const [suffix, selected] of [['', 'Row()'], ['42, ', 'Row(int Id, string? Label)']]) {
            const call = source + 'new Row(' + suffix;
            const hints = signatureHelp(call, call.length);
            assert.equal(hints.signatures[hints.activeSignature].label, selected);
            assert.equal(definition(call, source.length + 4).offset, source.indexOf('Row'));
        }
        assert.deepEqual(labels(source + 'new Row { '), ['Id', 'Label']);
        assert.deepEqual(labels(source + 'new Row(42, null) { Id = 3, '), ['Label']);
        assert.deepEqual(labels(source + 'row with { Label = "x", '), ['Id']);
        assert.deepEqual(labels(source + 'var next = row with { Id = 2 }; next.Label?.'), stringMembers);
        const unpack = source + 'row.Deconstruct(out var id, ';
        assert.equal(signatureHelp(unpack, unpack.length).signatures[0].label,
            'void Deconstruct(out int Id, out string? Label)');
        assert.deepEqual(labels(unpack + 'out var text); text?.'), stringMembers);
    }
    const empty = 'record struct Empty(); new Empty(';
    assert.deepEqual(signatureHelp(empty, empty.length).signatures.map(s => s.label), ['Empty()']);
    assert.deepEqual(labels(empty + ').De'), []);
});

test('record struct deconstruction follows copies, arrays and dictionary keys', () => {
    const prefix = 'using System.Collections.Generic; record struct Row(int Id, string Label); ' +
        'var seed = new Row(3, "first"); ';
    for (const statement of [
        'var (id, text) = seed with { Id = 4 }; ',
        'var rows = new[] { seed }; var (id, text) = rows[0]; ',
        'var rows = new[] { seed with { Id = 4 } }; var (id, text) = rows[0]; ',
        'var rows = new[] { new Row { Id = 3, Label = "first" } }; var (id, text) = rows[0]; ',
        'var rows = new[] { new Row(3, "first") }; foreach (var (id, text) in rows) { ',
        'foreach (var (id, text) in new[] { seed, seed with { Id = 4 } }) { ',
        'foreach (var (id, text) in new[] { new Row(3, "first") }) { ',
        'foreach (var (id, text) in new Row[] { seed }) { ',
        'List<Row> rows; foreach (var (id, text) in rows) { ',
        'Dictionary<Row, long> totals; foreach (var (key, _) in totals) { var (id, text) = key; '
    ]) {
        const source = prefix + statement;
        assert.deepEqual(labels(source + 'text.'), stringMembers, statement);
        assert.equal(hover(source + 'id', source.length), 'int id');
        assert.equal(definition(source + 'text', source.length).offset, source.indexOf('text'));
    }
    assert.deepEqual(labels(prefix + 'var rows = new[] { seed }; foreach (var (_, text) in rows) {} tex'), []);
    const inline = prefix + 'foreach (var (_, text) in new[] { seed }) ';
    assert.deepEqual(labels(inline + '{ } tex'), []);
    assert.deepEqual(labels(inline + 'Use(text); tex'), []);
    const inside = inline.replace('{ seed }', '{ tex }');
    assert.deepEqual(complete(inside, inside.indexOf('{ tex') + 5), []);
    assert.deepEqual(labels('record Row(int Id, string Label); var rows = new[] { new Row(1, "x") }; ' +
        'foreach (var (_, text) in rows) { text.'), stringMembers);
});

test('flat var deconstruction follows one accessible all-out method and scopes its names', () => {
    const source = 'record Ticket(int Id, string? Title); Ticket[] rows; ';
    const local = source + 'var (id, /* 🌎 */ title) = rows[0]; title';
    assert.equal(hover(local, local.length), 'string? title');
    assert.equal(definition(local, local.length).offset, local.indexOf('title'));
    assert.deepEqual(labels(local + '?.'), stringMembers);
    assert.deepEqual(labels(source + 'var (_, text) = new Ticket(1, "x"); text.'), stringMembers);
    assert.deepEqual(labels(source + 'var (_, text) = rows[0]; _'), []);
    assert.deepEqual(labels(source + 'var (x, ghost, z) = rows[0]; ghost.'), []);
    assert.deepEqual(labels(source + 'foreach (var (_, text) in rows) { text.'), stringMembers);
    assert.deepEqual(labels(source + 'foreach (var (_, text) in rows) { } tex'), []);
    assert.deepEqual(labels(source + 'foreach (var (_, text) in rows) Use(text); tex'), []);
    const pair = methods => 'class Pair { ' + methods + ' } Pair p; var (a, b) = p; b.';
    const valid = 'public void Deconstruct(out int x, out string y) {} ';
    assert.deepEqual(labels(pair(valid)), stringMembers);
    for (const bad of ['private void', 'public int', 'public static void']) {
        assert.deepEqual(labels(pair(valid.replace('public void', bad))), []);
    }
    assert.deepEqual(labels(pair(valid.replace('out int', 'ref int'))), []);
    assert.deepEqual(labels(pair(valid + valid.replace('int x', 'long x'))), []);
});

test('required members retain their types in hover, access and object initializer suggestions', () => {
    const fields = 'class Base { public required int Id; } class Entry : Base { ' +
        'public required string? Name { get; init; } public required string Text { get; set; } } ';
    assert.deepEqual(labels(fields + 'new Base { '), ['Id']);
    assert.deepEqual(labels(fields + 'new Entry { '), ['Name', 'Text', 'Id']);
    assert.deepEqual(labels(fields + 'new Entry { Id = 1, Text = "ok", '), ['Name']);
    assert.deepEqual(labels(fields + 'Entry e; e.Name?.'), stringMembers);
    const use = fields + 'Entry e; e.Id';
    assert.equal(hover(use, use.length), 'required int Base.Id');
    assert.equal(definition(use, use.length).offset, use.indexOf('Id'));
    assert.ok(!labels(fields + 'Entry e; e with { ').includes('Name'));
});

test('struct initializers and with expressions offer unassigned fields', () => {
    const source = 'struct Item<T> { public int Code; public T Data; } Item<string> item; ';
    assert.deepEqual(labels(source + 'item with { '), ['Code', 'Data']);
    assert.deepEqual(labels(source + 'item with { Code = 3, '), ['Data']);
    assert.deepEqual(labels(source + 'new Item<string> { Data = "ok", '), ['Code']);
    assert.deepEqual(labels(source + 'var c = item with { Code = 1 }; c.Data.'), stringMembers);
    assert.ok(!labels('class Item { public int Code; } Item item; item with { ').includes('Code'));
});

test('initializer and with suggestions omit methods, duplicate assignments and nested arguments', () => {
    const source = 'record Ticket(int Id, string Title); var ticket = new Ticket(1, "a"); ';
    assert.deepEqual(labels(source + 'new Ticket(1, "a") { '), ['Id', 'Title']);
    assert.deepEqual(labels(source + 'ticket with { '), ['Id', 'Title']);
    assert.deepEqual(labels(source + 'ticket with { Title = "a,b", '), ['Id']);
    assert.deepEqual(labels(source + 'ticket with { Id = Next(1, 2), '), ['Title']);
    assert.deepEqual(labels(source + 'ticket with { Id = Next(1, tic'), ['Ticket', 'ticket']);
    assert.deepEqual(labels(source + 'ticket with { Id = 1, Title = "b", '), []);
    const field = source + 'ticket with { Title';
    assert.equal(definition(field, field.length).offset, source.indexOf('Title'));
    assert.deepEqual(labels(source + 'var copy = ticket with { Id = 2 }; copy.Title.'), stringMembers);
    const init = 'class Entry { public int Id { get; init; } public string Text { get; set; } public int Code { get; } } ';
    assert.deepEqual(labels(init + 'new Entry { '), ['Id', 'Text']);
    assert.deepEqual(labels(init + 'new Entry() { Id = 1, '), ['Text']);
});

test('is patterns resolve dotted and nested members from nullable and generic subjects', () => {
    const source = 'using System.Text.Json; record Address(string Zone); record Parcel(int Id, Address? ShipTo); ' +
        'var parcels = JsonSerializer.Deserialize<Parcel[]>(json); foreach (var parcel in parcels) { ';
    assert.deepEqual(labels(source + 'parcel is { '), ['Id', 'ShipTo']);
    assert.deepEqual(labels(source + 'parcel is not { Id: > 0, Sh'), ['ShipTo']);
    assert.deepEqual(labels(source + 'parcel is { ShipTo: not { '), ['Zone']);
    assert.deepEqual(labels(source + 'parcel is { ShipTo /* . */ .Z'), ['Zone']);
    assert.deepEqual(labels(source + 'parcel is { ShipTo: { Zone.'), ['Length']);
    assert.deepEqual(labels(source + 'parcel is { ShipTo.Zone: { L'), ['Length']);
    assert.deepEqual(labels(source + 'parcel is { ShipTo: { Zone: "a,}" }, /* { */ I'), ['Id']);
    const schema = 'record Batch<T>(T[] Items); record Row(string Name); Batch<Row> batch; ';
    assert.deepEqual(labels(schema + 'batch is { Items.'), ['Length', 'Rank']);
    const use = schema + 'batch.Items[1] is { Name';
    assert.equal(hover(use, use.length), 'string Row.Name');
    assert.equal(definition(use, use.length - 2).offset, schema.indexOf('Name'));
    assert.deepEqual(labels(schema + 'new Row("value") is { Name.'), ['Length']);
});

test('property patterns require readable instance members at every step', () => {
    const model = 'class Base { protected int Shared; public readonly int Item; } ' +
        'class Entry : Base { private string Secret; public static string Static; ' +
        'public string Title { get; private set; } public string Draft { set; } public int Read() => 1; ';
    const outside = model + '} Entry entry; ';
    assert.deepEqual(labels(outside + 'entry is { '), ['Title', 'Item']);
    for (const key of ['Secret', 'Static', 'Draft', 'Missing']) {
        assert.deepEqual(labels(outside + 'entry is { ' + key + '.'), []);
        assert.deepEqual(labels(outside + 'entry is { ' + key + ': { '), []);
    }
    assert.deepEqual(labels(outside + 'Entry is { '), []);
    assert.deepEqual(labels(model + 'void Check(Entry item) { if (item is { '), ['Secret', 'Title', 'Shared', 'Item']);
    assert.deepEqual(labels(model + 'void Check(Base item) { if (item is { '), ['Item']);
});

test('pattern completion leaves ordinary blocks, initializers, calls and values alone', () => {
    const source = 'record Order(int Freight); Order order; string friend; ';
    for (const context of ['if (order is { Freight: > 0 }) { ', 'var a = new[] { ', 'order is { Freight: ',
        'order is { Freight: Test(1, ', 'order is Order { ', '/* order is { */ ', 'string text = "order is {"; ']) {
        assert.deepEqual(labels(source + context + 'Fri'), ['friend'], context);
        assert.ok(!labels(source + context + 'Frei').includes('Freight'), context);
    }
    assert.deepEqual(labels(source + 'order is { Freight: friend.'), stringMembers);
    assert.deepEqual(labels(source + 'order is { Freight: 5 }; friend.'), stringMembers);
    assert.deepEqual(labels(source + 'order with { Freight = 2, '), []);
    assert.deepEqual(labels(source + '// order is { Frei'), []);
    assert.deepEqual(labels(source + 'string text = "order is { Frei'), []);
});

test('generic record class completion specializes constructors and custom members', () => {
    const source = 'namespace Model; public sealed record class Pair<K, V>(K Left, V Right) ' +
        'where K : class where V : struct { public K Key => this.Left; public V Read() => this.Right; } ' +
        'var pair = new Pair<string, int>("x", 1); ';
    const hints = suffix => signatureHelp(source + suffix, source.length + suffix.length);
    assert.equal(hints('new Pair<string, int>(').signatures[0].label, 'Pair<string, int>(string Left, int Right)');
    assert.equal(hints('new Pair<int>('), null);
    assert.equal(hints('pair.Equals(').signatures[0].label, 'bool Equals(Pair<string, int> other)');
    assert.equal(hints('pair.Read(').signatures[0].label, 'int Read()');
    assert.deepEqual(labels(source + 'var (left, right) = pair; left.'), stringMembers);
    assert.deepEqual(labels(source + 'pair.Key.'), stringMembers);
    assert.deepEqual(labels(source + 'pair with { '), ['Left', 'Right']);
    assert.deepEqual(labels(source + 'new Pair<string, int>("x", 1) { Right = 2, '), ['Left']);
    assert.equal(hover(source + 'pair.Key', source.length + 8), 'string Model.Pair.Key');
    assert.equal(definition(source + 'pair.Read', source.length + 9).offset, source.indexOf('Read()'));
    assert.equal(definition(source + 'pair.Equals', source.length + 11).offset, source.indexOf('Pair'));
    assert.deepEqual(labels('record Item(int Id) {} new Item().I'), ['Id']);
});

test('generic record struct members keep annotations, access and overload navigation', () => {
    const source = 'namespace Sales; public readonly record struct Row<T>(T? Value, int Id) {\n' +
        '    public T? Echo => this.Value;\n' +
        '    public string Label { get { return "row"; } }\n' +
        '    private T? Hidden() => this.Value;\n' +
        '    public static Row<T> New(T item) => new Row<T>(item, 1);\n' +
        '    public Row<U> Project<U>(U item) => new Row<U>(item, 1);\n' +
        '    public override string ToString() => this.Label;\n' +
        '} var row = new Row<string>("x", 1); ';
    assert.deepEqual(labels(source + 'Row<string>.'), ['New']);
    assert.deepEqual(labels(source + 'row.').sort(),
        ['Deconstruct', 'Echo', 'Equals', 'GetHashCode', 'Id', 'Label', 'Project', 'ToString', 'Value']);
    assert.deepEqual(labels(source + 'row.Project<string>("ok").Echo?.'), stringMembers);
    assert.deepEqual(labels(source + 'Row<string>.New("x").Label.'), stringMembers);
    assert.deepEqual(labels(source + 'var chosen = flag ? row : fallback; row.Value?.'), stringMembers);
    assert.deepEqual(labels(source + 'row with { '), ['Value', 'Id']);
    assert.deepEqual(labels(source + 'new Row<int>() { Value = 2, '), ['Id']);
    const method = source + 'row.ToString';
    assert.equal(definition(method, method.length).offset, source.indexOf('ToString()'));
    const getter = source + 'row.Echo';
    assert.equal(hover(getter, getter.length), 'string? Sales.Row.Echo');
    assert.equal(definition(getter, getter.length).offset, source.indexOf('Echo'));
    const ctor = source + 'new Row<int>(';
    assert.deepEqual(signatureHelp(ctor, ctor.length).signatures.map(row => row.label),
        ['Row<int>(int Value, int Id)', 'Row<int>()']);
    assert.equal(definition(source, source.indexOf('this.Value') + 6).offset, source.indexOf('Value'));
});

test('record fields, constructor delegation and equality use source declarations', () => {
    for (const form of ['record', 'record struct']) {
        const source = form + ' Row<T>(T Value) { ' +
            'public int Fee = Add(1, 2), Tax = 2; public readonly int Amount; private int secret; ' +
            'public Row() : this(default) {} public Row(T value, int amount) : this(value) { Amount = amount; } ' +
            'public bool Equals(Row<T> rhs) => Amount == rhs.Amount; ' +
            'public override int GetHashCode() => Amount; ' +
            'private static int Add(int x, int y) => x + y; } var r = new Row<string>("a"); ';
        const hints = source + 'new Row<string>(';
        assert.deepEqual(signatureHelp(hints, hints.length).signatures.map(s => s.label),
            ['Row<string>(string Value)', 'Row<string>()', 'Row<string>(string value, int amount)']);
        const delegate = source.indexOf('this(value)');
        assert.deepEqual(signatureHelp(source, delegate + 5).signatures.map(s => s.label),
            ['Row<T>(T Value)', 'Row<T>()']);
        assert.equal(definition(source, delegate + 1).offset, source.indexOf('Row<T>'));
        assert.deepEqual(labels(source + 'r with { '), ['Value', 'Fee', 'Tax']);
        assert.deepEqual(labels(source + 'new Row<int>(1) { Fee = 1, '), ['Value', 'Tax']);
        assert.deepEqual(labels(source + 'r.sec'), []);
        assert.deepEqual(labels(source + 'r.Am'), ['Amount']);
        for (const name of ['Tax', 'Fee', 'Equals', 'GetHashCode']) {
            const use = source + 'r.' + name;
            assert.equal(definition(use, use.length).offset, source.indexOf(name), name);
        }
        const call = source + 'r.Equals(';
        assert.deepEqual(signatureHelp(call, call.length).signatures.map(s => s.label),
            ['bool Equals(Row<string> rhs)']);
        const unpack = source + 'r.Deconstruct(';
        assert.equal(signatureHelp(unpack, unpack.length).signatures[0].label, 'void Deconstruct(out string Value)');
    }
});

test('nested JSON contracts follow record and array properties and exclude stored fields', () => {
    const source = 'using System.Text.Json; record Row<T>(T Value); record Pair<K, V>(K Key, V Value); ' +
        'record Page<T>(Pair<T, string>[] Items, Row<string> Info, int[] Codes) { public float Score; } ' +
        'record Chain(int Id, Chain? Next); record Bad(Page<byte> Unsupported); record Hidden(float Value); ' +
        'record Outer(Hidden[] Invalid); ';
    const json = source + 'JsonSerializer.Deserialize<';
    const targets = labels(json);
    for (const name of ['Page', 'Pair', 'Row', 'Chain']) assert.ok(targets.includes(name), name);
    for (const name of ['Bad', 'Outer', 'Hidden']) assert.ok(!targets.includes(name), name);
    const good = json + 'Page<int>>(text)';
    assert.deepEqual(labels(good + '.Items[0].Value.'), stringMembers);
    assert.deepEqual(labels(good + '.Info.Value.'), stringMembers);
    assert.deepEqual(labels(good + '.Codes.'), arrayMembers);
    const bad = json + 'Page<float>>(text)';
    assert.equal(signatureHelp(bad, bad.length - 1), null);
    const item = source + 'Page<string> p; p.Items';
    assert.equal(definition(item, item.length).offset, source.indexOf('Items'));
});

test('record remains contextual and incomplete positional headers do not leak locals', () => {
    for (const word of ['record', 'with', 'init', 'required']) {
        assert.ok(labels(word).includes(word));
        const value = 'string ' + word + ' = "a"; ' + word;
        assert.equal(hover(value, value.length), 'string ' + word);
        assert.deepEqual(labels(value + '.'), stringMembers);
    }
    const named = 'record Item(string record); var item = new Item("a"); item.record';
    assert.equal(definition(named, named.length).offset, named.indexOf('record)'));
    assert.equal(hover(named, named.length), 'string Item.record');
    assert.deepEqual(labels('record Item(string Ghost); Ghos'), []);
    assert.deepEqual(labels('string note = "record Ghost(int X);"; /* record Gone(); */ new Gh'), []);
    // A non-parameter name can denote a record declared later or in another file.
    assert.deepEqual(labels('record Box<T>(U Item); record U(string Name); Box<int> b; b.Item.Na'), ['Name']);
    for (const invalid of ['record struct Bad<T>(T[,] X);', 'record struct Bad<T, T>(T X);',
        'record struct Bad(int X) : IFoo;', 'sealed record struct Bad(int X);',
        'record Bad<T>(T T);', 'record Bad(int? X);',
        'record Bad(int X = 1);', 'class Outer { record Bad(int X); }']) {
        assert.deepEqual(labels(invalid + ' new Bad'), [], invalid);
    }
    const draft = new Snapshot('Draft.csxx', 'record Draft(string Text, int ', 1, true);
    assert.deepEqual(draft.declarations().map(row => row.name), ['Draft', 'Text']);
    const repaired = draft.edit(2, [{ text: 'record Draft(string Text, int Id); Draft d; d.' }]);
    assert.deepEqual(complete(repaired, repaired.text.length).map(row => row.label),
        ['Text', 'Id', 'Equals', 'GetHashCode', 'ToString', 'Deconstruct']);
    assert.deepEqual(labels('record Incomplete(int Leaked, ; string other = ""; other.'), stringMembers);
    assert.deepEqual(labels('record Incomplete(int Leaked, ; Leak'), []);
    assert.deepEqual(labels('record Draft(int Id,\nclass Next { public string Text; } Next n; n.'), ['Text']);
    assert.deepEqual(labels('record Draft(int Id,\nrecord Next(string Text); Next n; n.Te'), ['Text']);
});

test('the TextMate record pattern distinguishes declarations from ordinary identifiers', () => {
    const grammar = require('../syntaxes/csharpx.tmLanguage.json');
    const rule = grammar.patterns.find(p => p.beginCaptures?.[1]?.name === 'storage.type.record.cs');
    const header = new RegExp(rule.begin, 'u');
    assert.deepEqual(header.exec('public record class Item(').slice(1).filter(Boolean), ['record', 'class', 'Item', '(']);
    assert.equal(header.exec('record Note(')[3], 'Note');
    assert.deepEqual(header.exec('readonly record struct Point(').slice(4), ['struct', 'Point', '(']);
    assert.deepEqual(header.exec('record struct Point<T>(').slice(4), ['struct', 'Point', '(']);
    assert.equal(header.exec('record class Pair<Key, Value>(')[3], 'Pair');
    assert.equal(rule.beginCaptures[5].name, 'entity.name.type.struct.cs');
    const type = new RegExp(rule.patterns.find(p => p.name === 'entity.name.type.parameter.cs').match, 'u');
    for (const named of ['Pair<T, string>[] Rows', 'Pair[] Items', 'Pair?[] More', 'Pair.Nested Value']) {
        assert.equal(type.exec(named)[0], 'Pair');
    }
    assert.ok(rule.patterns.some(p => p.include === '#record-type-arguments'));
    const nested = grammar.repository['record-type-arguments'];
    assert.ok(nested.patterns.some(p => p.include === '#record-type-arguments'));
    assert.ok(new RegExp(nested.end).test(')'));
    for (const value of ['var record = 1;', 'record.Read(', 'record(', '@record Note(', 'struct Point(']) {
        assert.equal(header.test(value), false);
    }
    assert.ok(grammar.patterns.some(row => row.include === 'source.cs'));
});

test('enum constants, delegate signatures and inferred lambda parameters', () => {
    const prefix = 'using System; [Flags] public enum Access : long { None, Read = 1, /* Hidden, */ Write = 2 } ' +
        'delegate string Render<T>(T item); Render<Access> render; ';
    const hints = suffix => {
        const source = prefix + suffix;
        return signatureHelp(source, source.length)?.signatures.map(s => s.label);
    };
    assert.deepEqual(labels(prefix + 'Access.'), ['None', 'Read', 'Write']);
    const member = prefix + 'Access.Write';
    assert.equal(complete(member, member.length)[0].kind, 'EnumMember');
    assert.equal(definition(member, member.length).offset, prefix.indexOf('Write'));
    assert.deepEqual(labels(prefix + 'var access = Access.Read; access.'), ['ToString', 'HasFlag']);
    assert.deepEqual(labels(prefix + 'Access.Read.ToString().'), stringMembers);
    assert.deepEqual(hints('Access.Read.HasFlag('), ['bool HasFlag(Access flag)']);
    assert.deepEqual(labels(prefix + 'render.'), ['Invoke']);
    assert.deepEqual(labels(prefix + 'render(Access.Read).'), stringMembers);
    assert.deepEqual(hints('render('), ['string render(Access item)']);
    assert.deepEqual(hints('render.Invoke('), ['string Invoke(Access item)']);
    assert.deepEqual(hints('Action action; action('), ['void action()']);
    assert.deepEqual(hints('Func<int, bool, Access> get; get('), ['Access get(int arg1, bool arg2)']);
    assert.deepEqual(hints('Predicate<string> test; test('), ['bool test(string value)']);
    assert.deepEqual(hints('Comparison<int> bySize; bySize('), ['int bySize(int left, int right)']);
    assert.deepEqual(labels(prefix + 'Func<int, Access, string> f = (id, right) => right.'), ['ToString', 'HasFlag']);
    assert.deepEqual(labels(prefix + 'Render<string> plain = s => s.'), stringMembers);
    assert.deepEqual(labels(prefix + 'Render<string> plain = s => s.Trim(); s.'), []);
});

test('LINQ follows sequence types, selectors and range variables only in scope', () => {
    const prefix = 'using System.Linq; using System.Collections.Generic; ' +
        'class Row { public string Name; } Row[] rows; List<Row> list; IEnumerable<Row> stream; ';
    assert.deepEqual(labels('string[] rows; rows.'), arrayMembers);
    assert.deepEqual(labels(prefix + 'string[,] grid; grid.'), arrayMembers);
    assert.deepEqual(labels(prefix + 'Enumerable.'), ['Range', 'Repeat', 'Empty']);
    assert.deepEqual(labels(prefix + 'Enumerable.Empty<string>().SingleOrDefault().'), stringMembers);
    assert.deepEqual(labels(prefix + 'rows.AsEnumerable().GetEnumerator().Current().'), ['Name']);
    assert.deepEqual(labels(prefix + 'Enumerable.Repeat("a", 2).Single().'), stringMembers);
    assert.deepEqual(labels(prefix + 'Enumerable.Range(1, 2).Wh'), ['Where']);
    for (const name of ['rows', 'list', 'stream']) {
        const receiver = prefix + name;
        assert.deepEqual(labels(receiver + '.Where(row => row.'), ['Name']);
        assert.deepEqual(labels(receiver + '.Select(row => row.Name).First().'), stringMembers);
        assert.deepEqual(labels(receiver + '.Take(1).ToList()[0].'), ['Name']);
        assert.deepEqual(labels(receiver + '.Aggregate(0, (total, row) => row.'), ['Name']);
        assert.deepEqual(labels(prefix + 'from item in ' + name + ' where item.'), ['Name']);
        assert.deepEqual(labels(receiver + '.Where(row => true); row.'), []);
        const count = receiver + '.Count(';
        assert.deepEqual(signatureHelp(count, count.length).signatures.map(s => s.label),
            ['int Count()', 'int Count(Func<Row, bool> predicate)']);
    }
    assert.deepEqual(labels(prefix + 'rows.SelectMany(r => r.Name.Split(",")).First().'), stringMembers);
    assert.deepEqual(labels(prefix + 'rows.ToDict'), ['ToDictionary']);
    assert.deepEqual(labels(prefix + 'rows.Then'), []);
    assert.deepEqual(labels(prefix + 'rows.OrderBy(r => r.Name).Then'), ['ThenBy', 'ThenByDescending']);
    assert.deepEqual(labels(prefix + 'rows.OrderBy(r => r.Name).ThenBy(r => r.Name).First().'), ['Name']);
    assert.deepEqual(labels(prefix + 'rows.DistinctBy(r => r.Name).SkipLast(2).MaxBy(r => r.'), ['Name']);
    assert.deepEqual(labels(prefix + 'from r in rows join x in list on r.Name equals x.'), ['Name']);
    assert.deepEqual(labels(prefix + 'from r in rows from x in list where r.'), ['Name']);
    assert.deepEqual(labels(prefix + 'rows.ToLookup(r => r.Name)["k"].First().'), ['Name']);
    assert.deepEqual(labels(prefix + 'rows.Chunk(3).First()[0].'), ['Name']);
    assert.deepEqual(labels(prefix + 'rows.CountBy(r => r.Name).First().Key.'), stringMembers);
    const dictionary = prefix + 'rows.ToDictionary(';
    assert.equal(signatureHelp(dictionary, dictionary.length).signatures.length, 2);
    assert.deepEqual(labels(prefix + 'rows.ToDictionary(r => r.Name, item => item.'), ['Name']);
    assert.deepEqual(labels(prefix + 'from item in rows group item by item.'), ['Name']);
    assert.ok(labels(prefix + 'from item in rows group item b').includes('by'));
    assert.deepEqual(labels(prefix + 'rows.GroupBy(r => r.Name).First().Key.'), stringMembers);
    assert.deepEqual(labels(prefix + 'rows.GroupBy(r => r.Name, r => r.Name).First().First().'), stringMembers);
    assert.deepEqual(labels(prefix + 'var grouped = from r in rows group r by r.Name; grouped.First().First().'), ['Name']);
    const source = prefix + 'rows.Select';
    assert.equal(path.basename(definition(source, source.length).file), 'Functional.txt');
    assert.equal(complete(source, source.length)[0].detail, 'IEnumerable<TResult> Select<TResult>(Func<Row, TResult> selector)');
});

test('array declarations, rectangular initializers and indexed elements preserve their types', () => {
    for (const prefix of [
        'string[,] grid = new string[2, 3]; ', 'var grid = new string[Math.Max(2, 3), 1]; ',
        'var grid = new string[,] { { "one", "two" } }; ', 'class W { void Run(string[,] grid) { '
    ]) {
        assert.deepEqual(labels(prefix + 'grid.'), arrayMembers);
        assert.deepEqual(labels(prefix + 'grid[0, 1].'), stringMembers);
        assert.deepEqual(labels(prefix + 'var value = grid[0, 1]; value.'), stringMembers);
        const call = prefix + 'grid.GetLength(';
        assert.equal(signatureHelp(call, call.length).signatures[0].label, 'int GetLength(int dimension)');
    }
    const source = 'class Api { public static int Count(int[,] grid) => grid.Length; } Api.Count(';
    assert.equal(signatureHelp(source, source.length).signatures[0].label, 'int Count(int[,] grid)');
});

test('interpolation exposes the active expression without leaking other braces into local scope', () => {
    const prefix = 'string name = "foo"; ';
    for (const expr of [
        '$"{name.', '$@"{{{name.', '@$"a ""quote"" {name.', '$"{$"inner {name.',
        '$"{"x".Trim().', '$"{name /* } */ .', '$"{name.Length}".', 'var x = $"{name}"; x.',
        'var x = $@"{name.Trim()} ""{name}"""; x.', 'var x = @$"line\n{1 + 1}"; x.',
        'name?.Trim()?.', 'args?[0].', 'var text = $"{name}".Trim(); text.'
    ]) assert.deepEqual(labels(prefix + expr), stringMembers, expr);
    for (const expr of ['$"name.', '$"{{name.', '$"{name} text.', '$"{name /* comment.', '$"{"name.']) {
        assert.deepEqual(labels(prefix + expr), [], expr);
    }
    const source = prefix + 'var msg = $"🚀 {{tag}} {name.Substring(1, 2)} {name.Trim()}";';
    const at = source.indexOf('Substring');
    assert.deepEqual(complete(source, at).map(item => item.label), stringMembers);
    assert.equal(definition(source, source.indexOf('name.Substring')).offset, prefix.indexOf('name'));
    assert.equal(path.basename(definition(source, at).file), 'System.txt');
    const hints = signatureHelp(source, source.indexOf('2)'));
    assert.equal(hints.activeParameter, 1);
    assert.equal(hints.signatures[hints.activeSignature].label, 'string Substring(int startIndex, int length)');
});

test('string receivers preserve types through calls, arrays and iteration', () => {
    for (const text of [
        '"a,b".', '@"foo""bar".Trim().', '"🚀\\".)".Replace("x", "y").', 'args[0].',
        'System.Console.ReadLine().', 'File.ReadAllText(path).Trim().',
        'System.IO.File.ReadAllText(path).Split("|")[0].', 'string.Join(" ", args).',
        'using System; String.Join(" ", args).Substring(1, 2).',
        'var fields = args[0].Trim().Split(":"); fields[1].',
        'var name = "a,b".Split(",")[0].Trim(); name.',
        'foreach (var word in Console.ReadLine().Trim().Split(" ")) { word.',
        'class A { public void Run(string text) { text.Substring(0).'
    ]) assert.deepEqual(labels(text), stringMembers, text);
    assert.deepEqual(labels('var words = "a, b".Trim().Split(","); words.'), arrayMembers);
    assert.deepEqual(labels('string.'), ['Empty', 'IsNullOrEmpty', 'IsNullOrWhiteSpace', 'Concat', 'Join', 'Compare', 'Equals']);
    assert.deepEqual(labels('System.String.'), ['Empty', 'IsNullOrEmpty', 'IsNullOrWhiteSpace', 'Concat', 'Join', 'Compare', 'Equals']);
    assert.deepEqual(labels('int value = 0; value.'), ['ToString']);
    assert.deepEqual(labels('string text = ""; text.Contains("x").'), []);
    assert.deepEqual(labels('var sample = "foo.Trim().'), []);
    assert.deepEqual(labels('/* "hidden".'), []);
    const contains = 'var match = "text".Trim().Contains("t"); matc';
    assert.equal(complete(contains, contains.length)[0].detail, 'bool');
});

test('text signatures and overload definitions point to the bundled System API', async () => {
    for (const [call, signature] of [
        ['args[0].Length', 'int Length { get; }'],
        ['"x".Trim()', 'string Trim()'],
        ['"x".Split(",")', 'string[] Split(string separator)'],
        ['"x".Contains(",")', 'bool Contains(string value)'],
        ['"x".Replace("a,b", "c")', 'string Replace(string oldValue, string newValue)'],
        ['args[0].Substring(0)', 'string Substring(int startIndex)'],
        ['args[0].Substring(0, 1)', 'string Substring(int startIndex, int length)'],
        ['string.Join(" ", args)', 'string Join(string separator, string[] value)'],
        ['int.TryParse(args[0], out var parsed)', 'bool TryParse(string s, out int result)'],
        ['System.Int64.TryParse("5", out long parsed)', 'bool TryParse(string s, out long result)']
    ]) {
        const offset = call.lastIndexOf('.') + 1;
        const symbol = definition(call, offset);
        const target = await location(symbol, call, 'Program.csxx');
        assert.equal(path.basename(target.file), 'System.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.includes(signature), line);
        assert.equal(line.slice(target.range.start.character, target.range.end.character), symbol.name);
        if (call.endsWith(')')) {
            const info = signatureHelp(call, call.length - 1);
            assert.equal(info.signatures[info.activeSignature].label, signature);
        }
    }
    const text = 'var title = "Title"; title.Trim().Substring(1, ';
    const hints = signatureHelp(text, text.length);
    assert.equal(hints.activeSignature, 1);
    assert.equal(hints.activeParameter, 1);
    assert.equal(hints.signatures[1].parameters[1].label, 'int length');
});

test('integer TryParse resolves type aliases and infers out variables in conditionals', () => {
    for (const [type, value] of [
        ['int', 'int'], ['long', 'long'], ['Int32', 'int'], ['Int64', 'long'],
        ['System.Int32', 'int'], ['System.Int64', 'long'],
        ['uint', 'uint'], ['ulong', 'ulong'], ['UInt32', 'uint'], ['UInt64', 'ulong'],
        ['System.UInt32', 'uint'], ['System.UInt64', 'ulong']
    ]) {
        const call = 'using System; if (' + type + '.TryParse(args[0].Trim(), ';
        const code = call + 'out var parsed)) { Console.WriteLine(pars';
        assert.deepEqual(labels('using System; ' + type + '.'), ['MinValue', 'MaxValue', 'Parse', 'TryParse']);
        assert.equal(complete(code, code.length)[0].detail, value);
        const hints = signatureHelp(call, call.length);
        assert.equal(hints.activeParameter, 1);
        assert.equal(hints.signatures[0].parameters[1].label, 'out ' + value + ' result');
    }
    assert.deepEqual(labels('class Int32 { public static string Text() => ""; } Int32.'), ['Text']);
});

test('HTTP suggestions distinguish static properties, clients, requests and responses', () => {
    const source = [
        'using System.Net.Http;',
        'using System.Text;',
        'var client = new HttpClient();',
        'var request = new HttpRequestMessage(HttpMethod.Post, url);',
        'request.Content = new StringContent(text, Encoding.UTF8, "application/json");',
        'var result = client.Send(request);',
        ''
    ].join('\n');
    const response = ['StatusCode', 'Body', 'IsSuccessStatusCode', 'EnsureSuccessStatusCode'];
    assert.deepEqual(labels('HttpClie'), []);
    assert.deepEqual(labels('System.Net.'), ['Http', 'HttpListener', 'HttpListenerContext', 'HttpListenerRequest',
        'HttpListenerResponse', 'HttpListenerException', 'JwtBearer', 'JwtIdentity', 'HttpRateLimit', 'IPEndPoint', 'Sockets']);
    assert.deepEqual(labels('System.Text.Encoding.'), ['UTF8']);
    assert.deepEqual(labels('System.Net.Http.HttpMethod.'), ['Get', 'Post', 'Put', 'Delete']);
    assert.deepEqual(labels('var result = new System.Net.Http.HttpClient().Get(url); result.'), response);
    assert.deepEqual(labels(source + 'client.'), ['TimeoutMilliseconds', 'Get', 'Post', 'Send', 'GetAsync', 'PostAsync', 'PutAsync', 'DeleteAsync', 'SendAsync']);
    assert.deepEqual(labels(source + 'HttpClient.'), []);
    assert.deepEqual(labels(source + 'request.'), ['Method', 'RequestUri', 'Content', 'BearerToken']);
    assert.deepEqual(labels(source + 'request.Content.'), ['Body', 'MediaType']);
    assert.deepEqual(labels(source + 'request.Method.'), ['Method']);
    assert.deepEqual(labels(source + 'HttpMethod.Get.'), ['Method']);
    assert.deepEqual(labels(source + 'new Encoding().'), ['WebName', 'GetString']);
    assert.deepEqual(labels(source + 'Encoding.UTF8.'), ['WebName', 'GetString']);
    for (const args of ['bytes', 'bytes, 1, 4']) {
        assert.deepEqual(labels(source + `Encoding.UTF8.GetString(${args}).`), stringMembers);
    }
    assert.deepEqual(labels(source + 'result.EnsureSuccessStatusCode().Body.'), stringMembers);
    assert.deepEqual(labels(source + 'try {} catch (HttpRequestException ex) { ex.'), ['Message']);
    for (const expression of ['result', 'client.Get(url)', 'client.Post(url, new StringContent(text))',
        'client.Send(request).EnsureSuccessStatusCode()']) {
        assert.deepEqual(labels(source + expression + '.'), response, expression);
    }
    for (const expression of ['client.GetAsync(url)', 'client.PostAsync(url, new StringContent(text))',
        'client.SendAsync(request)', 'new HttpClient().GetAsync(url)', 'client.GetAsync(url, token)',
        'client.PostAsync(url, new StringContent(text), token)', 'client.SendAsync(request, token)',
        'client.PutAsync(url, content, token)', 'client.DeleteAsync(url)']) {
        assert.deepEqual(labels(source + expression + '.'), ['IsCompleted', 'Result', 'Wait'], expression);
        assert.deepEqual(labels(source + 'var message = await ' + expression + '; message.'), response, expression);
        assert.deepEqual(labels(source + expression + '.Result.'), response, expression);
    }
    assert.deepEqual(labels(source + '(await client.SendAsync(request)).Body.'), stringMembers);
});

test('HTTP signatures and definitions cover StringContent overloads and chained calls', async () => {
    const source = 'using System.Net.Http; using System.Text; var client = new HttpClient(); ';
    for (const [call, name, signature] of [
        ['new HttpClient()', 'HttpClient', 'HttpClient()'],
        ['new HttpResponseMessage(200, body)', 'HttpResponseMessage', 'HttpResponseMessage(int code, string body)'],
        ['new HttpRequestMessage(HttpMethod.Post, url)', 'HttpRequestMessage', 'HttpRequestMessage(HttpMethod method, string requestUri)'],
        ['new StringContent(body)', 'StringContent', 'StringContent(string content)'],
        ['new StringContent(body, Encoding.UTF8)', 'StringContent', 'StringContent(string content, Encoding encoding)'],
        ['new StringContent(body, Encoding.UTF8, "application/json")', 'StringContent', 'StringContent(string content, Encoding encoding, string mediaType)'],
        ['client.Send(request)', 'Send', 'HttpResponseMessage Send(HttpRequestMessage request)'],
        ['client.Post(url, new StringContent(text))', 'Post', 'HttpResponseMessage Post(string url, StringContent content)'],
        ['client.GetAsync(url)', 'GetAsync', 'Task<HttpResponseMessage> GetAsync(string url)'],
        ['client.GetAsync(url, token)', 'GetAsync', 'Task<HttpResponseMessage> GetAsync(string url, CancellationToken cancellationToken)'],
        ['client.PostAsync(url, content)', 'PostAsync', 'Task<HttpResponseMessage> PostAsync(string url, StringContent content)'],
        ['client.PostAsync(url, content, token)', 'PostAsync', 'Task<HttpResponseMessage> PostAsync(string url, StringContent content, CancellationToken cancellationToken)'],
        ['client.PutAsync(url, content)', 'PutAsync', 'Task<HttpResponseMessage> PutAsync(string url, StringContent content)'],
        ['client.DeleteAsync(url, token)', 'DeleteAsync', 'Task<HttpResponseMessage> DeleteAsync(string url, CancellationToken cancellationToken)'],
        ['client.SendAsync(request)', 'SendAsync', 'Task<HttpResponseMessage> SendAsync(HttpRequestMessage request)'],
        ['client.SendAsync(request, token)', 'SendAsync', 'Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)'],
        ['client.Get(url).EnsureSuccessStatusCode()', 'EnsureSuccessStatusCode', 'HttpResponseMessage EnsureSuccessStatusCode()']
    ]) {
        const code = source + call;
        const cursor = source.length + call.indexOf(name);
        const info = signatureHelp(code, code.length - 1);
        assert.equal(info.signatures[info.activeSignature].label, signature);
        const symbol = definition(code, cursor);
        const target = await location(symbol, code, 'Program.csxx');
        assert.equal(path.basename(target.file), 'Http.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.includes(signature), line);
        assert.equal(line.slice(target.range.start.character, target.range.end.character), name);
    }
    for (const [call, owner] of [
        ['Encoding.UTF8', 'Encoding'], ['HttpMethod.Post', 'HttpMethod'],
        ['client.TimeoutMilliseconds', 'HttpClient'], ['client.Get(url).Body', 'HttpResponseMessage']
    ]) {
        const symbol = definition(source + call, source.length + call.lastIndexOf('.') + 1);
        assert.equal(symbol.kind, 'property');
        assert.equal(symbol.owner, owner);
    }
});

test('listener completion and navigation follow request and response types without opening a socket', async () => {
    const prefix = 'using System.Net; var listener = new HttpListener(); var context = listener.GetContext(); ';
    assert.deepEqual(labels('using System.Net.Http; HttpList'), []);
    assert.deepEqual(labels(prefix + 'new HttpList'), ['HttpListener', 'HttpListenerException']);
    assert.deepEqual(labels(prefix + 'ListenerHand'), []);
    for (const type of ['HttpListenerContext', 'HttpListenerRequest', 'HttpListenerResponse']) {
        const call = prefix + 'new ' + type + '(';
        assert.equal(signatureHelp(call, call.length), null);
    }
    assert.deepEqual(labels(prefix + 'listener.'),
        ['Port', 'IsListening', 'TimeoutMilliseconds', 'KeepAlive', 'MaxConnections',
            'KeepAliveTimeoutMilliseconds', 'MaxRequestsPerConnection', 'MaxRequestBodyBytes', 'MaxBufferedBytes',
            'ListenBacklog', 'IsSecure', 'IsDraining', 'Start', 'StartHttps', 'ReloadCertificate', 'BeginDrain',
            'GetBufferedBytes', 'GetContext', 'GetContextAsync', 'Stop', 'Close', 'Dispose']);
    assert.deepEqual(labels(prefix + 'HttpListener.'), ['EnableShutdownSignals', 'IsShutdownRequested']);
    assert.deepEqual(labels(prefix + 'HttpListenerRequest.'), ['IsValidBearerToken', 'MatchesBearerToken']);
    assert.deepEqual(labels(prefix + 'context.'), ['Request', 'Response']);
    assert.deepEqual(labels(prefix + 'context.Request.'),
        ['HttpMethod', 'RawUrl', 'Authorization', 'IsSecureConnection', 'Body', 'ContentType', 'KeepAlive']);
    assert.deepEqual(labels(prefix + 'listener.GetContext().Response.'), ['StatusCode', 'ContentType', 'KeepAlive', 'AddHeader', 'Close', 'CloseAsync']);
    assert.deepEqual(labels('new System.Net.HttpListener().GetContext().Request.RawUrl.'), stringMembers);
    assert.deepEqual(labels(prefix + 'try {} catch (HttpListenerException error) { error.'), ['Message']);
    for (const [expr, expected] of [
        ['new HttpListener()', 'HttpListener()'],
        ['listener.Start(0)', 'void Start(int port)'],
        ['listener.StartHttps(0, chain, key)', 'void StartHttps(int port, string certificateChainFile, string privateKeyFile)'],
        ['listener.StartHttps(address, 0, chain, key)', 'void StartHttps(string address, int port, string certificateChainFile, string privateKeyFile)'],
        ['listener.ReloadCertificate(chain, key)', 'void ReloadCertificate(string certificateChainFile, string privateKeyFile)'],
        ['listener.BeginDrain()', 'void BeginDrain()'],
        ['listener.GetBufferedBytes()', 'int GetBufferedBytes()'],
        ['listener.GetContext()', 'HttpListenerContext GetContext()'],
        ['context.Response.Close("ok")', 'void Close(string body)'],
        ['listener.GetContextAsync()', 'Task<HttpListenerContext> GetContextAsync()'],
        ['listener.GetContextAsync(token)', 'Task<HttpListenerContext> GetContextAsync(CancellationToken cancellationToken)'],
        ['context.Response.CloseAsync("ok")', 'Task CloseAsync(string body)'],
        ['context.Response.CloseAsync("ok", token)', 'Task CloseAsync(string body, CancellationToken cancellationToken)'],
        ['context.Response.AddHeader("Allow", "POST")', 'void AddHeader(string name, string value)'],
        ['listener.Stop()', 'void Stop()'],
        ['listener.Close()', 'void Close()'],
        ['listener.Dispose()', 'void Dispose()']
    ]) {
        const code = prefix + expr;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, expected);
        const index = expr.startsWith('new ') ? 4 : expr.lastIndexOf('.') + 1;
        const target = await location(definition(code, prefix.length + index), code, 'App.csxx');
        assert.equal(path.basename(target.file), 'Http.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.includes(expected), line);
    }
});

test('JWT identity is returned by Authenticate and rate limits expose TryAcquire', async () => {
    const prefix = 'using System.Net; var auth = new JwtBearer(pem, issuer, audience); ';
    assert.deepEqual(labels(prefix + 'new Jwt'), ['JwtBearer']);
    assert.deepEqual(labels(prefix + 'JwtBearer.'), ['IsValidScope']);
    assert.deepEqual(labels(prefix + 'auth.'), ['Authenticate']);
    assert.deepEqual(labels(prefix + 'auth.Authenticate(header).'), ['Subject', 'HasScope']);
    assert.deepEqual(labels(prefix + 'new HttpRateLimit(10, 1000).'), ['TryAcquire']);
    const code = prefix + 'var identity = auth.Authenticate(header); if (identity != null) identity.HasScope(scope)';
    const info = signatureHelp(code, code.length - 1);
    assert.equal(info.signatures[info.activeSignature].label, 'bool HasScope(string scope)');
    const target = await location(definition(code, code.indexOf('HasScope')), code, 'Program.csxx');
    assert.equal(path.basename(target.file), 'Http.txt');
});

test('JSON chains infer object entries, array elements, out variables and typed deserialization', () => {
    const source = 'using System.Text.Json; var root = JsonDocument.Parse(text).RootElement; ';
    const getters = ['GetString', 'ValueEquals', 'TryGetInt32', 'GetInt32', 'TryGetInt64', 'GetInt64',
        'GetDouble', 'GetBoolean', 'GetRawText'];
    const elements = ['ValueKind', 'GetProperty', 'TryGetProperty', 'GetArrayLength', 'GetElement',
        ...getters, 'EnumerateArray', 'EnumerateObject', 'GetPropertyNames'];
    assert.deepEqual(labels('JsonDoc'), []);
    assert.deepEqual(labels('System.Text.Json.JsonDocument.'), ['Parse']);
    assert.deepEqual(labels('var el = System.Text.Json.JsonElement.Parse(text); el.'), elements);
    assert.deepEqual(labels(source + 'JsonElement.'), ['Parse']);
    assert.deepEqual(labels(source + 'JsonSerializer.'), ['SerializeToElement', 'Serialize', 'Deserialize']);
    assert.deepEqual(labels(source + 'new Json'), ['JsonException']);
    for (const expr of [
        'root.', 'root.GetProperty("names")[0].', 'root["names"][0].', 'root.GetElement(0).', 'root.EnumerateArray()[1].',
        'if (root.TryGetProperty("key", out var field)) { field.',
        'foreach (var item in root.EnumerateArray()) { item.',
        'foreach (var pair in root.EnumerateObject()) { pair.Value.',
        'var item = JsonSerializer.Deserialize(text); item.', 'JsonSerializer.SerializeToElement(1).',
        'JsonSerializer.Deserialize<System.Collections.Generic.Dictionary<string, JsonElement>>(text)["key"].',
        'var items = JsonSerializer.Deserialize<JsonElement[]>(text); items[0].'
    ]) assert.deepEqual(labels(source + expr), elements, expr);
    for (const expr of [
        'root.GetString().', 'root.ValueKind.', 'root.GetPropertyNames()[0].', 'root.GetRawText().',
        'root.EnumerateObject()[0].Key.', 'JsonSerializer.Serialize(root).',
        'JsonSerializer.Deserialize<string[]>(text)[0].', 'try {} catch (JsonException ex) { ex.Message.'
    ]) assert.deepEqual(labels(source + expr), stringMembers, expr);
    assert.deepEqual(labels(source + 'JsonSerializer.Deserialize<int>(text).'), ['ToString']);
    assert.deepEqual(labels(source + 'JsonSerializer.Deserialize<int[]>(text).'), arrayMembers);
    assert.deepEqual(labels(source + 'root.GetProperty("state").Value'), ['ValueKind', 'ValueEquals']);
    assert.deepEqual(labels(source + 'root.ValueEquals("ready").'), []);
    assert.deepEqual(labels(source + 'root.GetBoolean().'), []);
});

test('JSON integer probes infer the signed width of an out variable', () => {
    const source = 'using System.Text.Json; var root = JsonDocument.Parse(text).RootElement; ';
    assert.deepEqual(labels(source + 'root["id"].TryGetInt'), ['TryGetInt32', 'TryGetInt64']);
    for (const [method, type] of [['TryGetInt32', 'int'], ['TryGetInt64', 'long']]) {
        const code = source + 'if (root["id"].' + method + '(out var parsed)) { Console.WriteLine(pars';
        const local = complete(code, code.length).find(item => item.label === 'parsed');
        assert.equal(local?.detail, type, method);
    }
});

test('JSON record signatures use the positional contract and hide unsupported targets', () => {
    const source = 'using System.Text.Json; record Invoice(int Id, long Account, string Name, ' +
        'double Amount, bool Paid, string? Note); record Empty(); ' +
        'record Wide(ulong Value); record Small(byte Value); record Unsigned(uint Value); ' +
        'record Single(float Value); record struct Stamp(long Id); record struct Unit(); ' +
        'readonly record struct Saved(string Name); class Plain { public string Text; } ' +
        'Invoice item; Invoice[] items; Stamp[] stamps; ';
    const json = source + 'JsonSerializer.';
    const targets = labels(json + 'Deserialize<');
    for (const name of ['Invoice', 'Empty', 'Stamp', 'Unit', 'Saved', 'JsonElement', 'int', 'string'])
        assert.ok(targets.includes(name), name);
    for (const type of ['Wide', 'Small', 'Unsigned', 'Single', 'Wide[]', 'Plain', 'Invoice[][]', 'Stamp?', 'float']) {
        assert.ok(!targets.includes(type), type);
        const call = json + 'Deserialize<' + type + '>(text)';
        assert.equal(signatureHelp(call, call.length - 1), null);
        assert.deepEqual(labels(call + '.'), []);
    }
    assert.deepEqual(labels(json + 'Deserialize<Invoice?>(text)?.Name.'), stringMembers);
    assert.deepEqual(labels(json + 'Deserialize<Invoice>(text).No'), ['Note']);
    assert.deepEqual(labels(json + 'Deserialize<Saved[]>(text)[0].Name.'), stringMembers);
    assert.deepEqual(labels(json + 'Deserialize<Stamp[]>(text).'), arrayMembers);
    for (const [expr, signature] of [
        ['Serialize(item)', 'string Serialize(Invoice value)'],
        ['SerializeToElement(item)', 'JsonElement SerializeToElement(Invoice value)'],
        ['Serialize(items)', 'string Serialize(Invoice[] value)'],
        ['SerializeToElement(stamps)', 'JsonElement SerializeToElement(Stamp[] value)'],
        ['Serialize(new Unit())', 'string Serialize(Unit value)'],
        ['Deserialize<Saved[]>(text)', 'Saved[] Deserialize<Saved[]>(string json)'],
        ['Serialize(new Empty())', 'string Serialize(Empty value)'],
        ['Deserialize<Invoice>(text)', 'Invoice Deserialize<Invoice>(string json)']
    ]) {
        const code = json + expr;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, signature);
        assert.equal(hover(code, json.length), signature);
        assert.doesNotMatch(JSON.stringify(hints), /#|Wide|Small|Unsigned|Single|Plain|Options/);
    }
    assert.equal(definition(json + 'Serialize(item)', json.length).offset, source.indexOf('Invoice'));
    assert.deepEqual(labels(json + 'SerializeToElement(item).GetPro'), ['GetProperty', 'GetPropertyNames']);
    for (const call of ['Serialize<Invoice>(', 'SerializeToElement<Invoice>(', 'Deserialize<Invoice>(text, ']) {
        assert.equal(signatureHelp(json + call, json.length + call.length), null, call);
    }
    const incomplete = 'using System.Text.Json; var text = JsonSerializer.Serialize(';
    const help = signatureHelp(incomplete + ');\nrecord Draft(int Id, ', incomplete.length);
    assert.ok(!help.signatures.some(s => s.label.includes('Draft')));
});

test('JSON record arrays specialize generic properties and reject unsupported public getters', () => {
    const source = 'using System.Text.Json; record Entry<T>(T Value) { public T Echo => Value; } ' +
        'readonly record struct Cell<T>(T Text) { private float Hidden => 1f; } ' +
        'record Maybe<T>(T? Value); record Bad(int Id) { public float Ratio => 1f; } ' +
        'Entry<int>[] rows; Cell<string> item; ';
    const json = source + 'JsonSerializer.';
    const targets = labels(json + 'Deserialize<');
    assert.ok(targets.includes('Entry') && targets.includes('Cell') && !targets.includes('Bad'));
    assert.deepEqual(labels(json + 'Deserialize<Entry<string>[]>(text)[0].Echo.'), stringMembers);
    assert.deepEqual(labels(json + 'Deserialize<Cell<string>[]>(text)[0].Text.'), stringMembers);
    for (const type of ['Entry', 'Entry<int,int>', 'Entry<byte>[]', 'Cell<float>', 'Cell<int>[][]', 'Bad[]']) {
        const call = json + 'Deserialize<' + type + '>(text)';
        assert.equal(signatureHelp(call, call.length - 1), null, type);
        assert.deepEqual(labels(call + '.'), [], type);
    }
    for (const [expr, signature] of [
        ['Serialize(rows)', 'string Serialize(Entry<int>[] value)'],
        ['SerializeToElement(item)', 'JsonElement SerializeToElement(Cell<string> value)'],
        ['Serialize(new Entry<long>(1))', 'string Serialize(Entry<long> value)'],
        ['Deserialize<Maybe<int>[]>(text)', 'Maybe<int>[] Deserialize<Maybe<int>[]>(string json)'],
        ['Deserialize<Cell<string>[]>(text)', 'Cell<string>[] Deserialize<Cell<string>[]>(string json)']
    ]) {
        const code = json + expr;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, signature);
        assert.equal(hover(code, json.length), signature);
    }
    assert.equal(definition(json + 'Serialize(rows)', json.length).offset, source.indexOf('Entry'));
});

test('JSON contracts preserve namespaces and do not attach to another JsonSerializer', () => {
    const source = 'using System.Text.Json; namespace West { public record Row(int Id); } ' +
        'namespace East { public record Row(string Text); } var row = new West.Row(1); ';
    const json = source + 'JsonSerializer.';
    assert.deepEqual(labels(json + 'Deserialize<East.'), ['Row']);
    assert.deepEqual(labels(json + 'Deserialize<East.Row>(text).Te'), ['Text']);
    const call = json + 'Serialize(row)';
    const help = signatureHelp(call, call.length - 1);
    assert.equal(help.signatures[help.activeSignature].label, 'string Serialize(West.Row value)');
    assert.ok(help.signatures.some(s => s.label === 'string Serialize(East.Row value)'));
    const shadowed = source + 'static class JsonSerializer { public static int Serialize(int x) => x; } ';
    assert.deepEqual(labels(shadowed + 'JsonSerializer.'), ['Serialize']);
    const local = shadowed + 'JsonSerializer.Serialize(';
    assert.deepEqual(signatureHelp(local, local.length).signatures.map(s => s.label), ['int Serialize(int x)']);
    const actual = shadowed + 'System.Text.Json.JsonSerializer.Serialize(row)';
    assert.equal(hover(actual, actual.lastIndexOf('.Serialize') + 1), 'string Serialize(West.Row value)');
});

test('JSON signature help and navigation select overloads and the read-only indexer', async () => {
    const source = 'using System.Text.Json; var root = JsonElement.Parse(text); ';
    for (const [expr, signature, declaration = signature] of [
        ['root[0]', 'JsonElement this[int index]'],
        ['root["name"]', 'JsonElement this[string name]'],
        ['root.TryGetProperty("key", out var item)', 'bool TryGetProperty(string name, out JsonElement value)'],
        ['root.ValueEquals("ready")', 'bool ValueEquals(string text)'],
        ['root.ValueEquals(null)', 'bool ValueEquals(string text)'],
        ['root.TryGetInt32(out var count)', 'bool TryGetInt32(out int value)'],
        ['root.TryGetInt64(out var id)', 'bool TryGetInt64(out long value)'],
        ['JsonSerializer.SerializeToElement(5L)', 'JsonElement SerializeToElement(long value)'],
        ['JsonSerializer.Serialize(root)', 'string Serialize(JsonElement value)'],
        ['JsonSerializer.Serialize(1.0f)', 'string Serialize(float value)'],
        ['JsonSerializer.Serialize(new long[] {1L, 2L})', 'string Serialize(long[] values)'],
        ['JsonSerializer.Serialize(new System.Collections.Generic.Dictionary<string, JsonElement>())',
            'string Serialize(Dictionary<string, JsonElement> values)'],
        ['JsonSerializer.Deserialize(text)', 'JsonElement Deserialize(string json)'],
        ['JsonSerializer.Deserialize<string[]>(text)', 'string[] Deserialize<string[]>(string json)', 'T Deserialize<T>(string json)']
    ]) {
        const code = source + expr;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, signature, expr);
        const offset = expr.startsWith('root[') ? expr.indexOf('[') : expr.indexOf('.') + 1;
        const symbol = definition(code, source.length + offset);
        const target = await location(symbol, code, 'Program.csxx');
        assert.equal(path.basename(target.file), 'Json.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.includes(declaration), line);
        assert.equal(line.slice(target.range.start.character, target.range.end.character), symbol.name);
    }
});

const workers = [
    'using System.Text.Json;',
    'using System.Threading;',
    'using System.Threading.Tasks;',
    'class Worker {',
    '    public static JsonElement Read() => JsonElement.Parse("1");',
    '    public static void Log() { Thread.Sleep(1); }',
    '    public static int WithInput(int n) => n;',
    '    public static extern int Native();',
    '    public int Instance() => 1;',
    '    private static int Hidden() => 2;',
    '    public async static Task Pause() { await Task.Delay(1); }',
    '    public static async Task<string[]> Words(int count) { await Pause(); return new string[count]; }',
    '}',
    'class Program { static async Task Main() {',
    ''
].join('\n');

test('task completion infers awaited values, separates plain tasks and limits method groups', () => {
    assert.deepEqual(labels('asyn'), ['async']);
    assert.deepEqual(labels('awa'), ['await']);
    assert.deepEqual(labels('Task.'), []);
    assert.deepEqual(labels('System.Threading.Tasks.Task.'),
        ['CompletedTask', 'FromResult', 'FromException', 'Delay', 'Run', 'WhenAll', 'WhenAny']);
    assert.deepEqual(labels(workers + 'Thread.'), ['Sleep']);
    const cancel = workers + 'var source = new CancellationTokenSource(); ';
    assert.deepEqual(labels(cancel + 'source.'), ['Token', 'IsCancellationRequested', 'Cancel']);
    assert.deepEqual(labels(cancel + 'source.Token.'), ['IsCancellationRequested', 'ThrowIfCancellationRequested']);
    assert.ok(!labels(workers + 'new Task').includes('Task'));
    assert.deepEqual(labels(workers + 'Task.Run(Worker.'), ['Read', 'Log', 'Pause']);
    for (const expr of ['Task.Delay(1).', 'var t = Worker.Pause(); t.', 'Task.Run(Worker.Log).', 'Task.Run(Worker.Pause).']) {
        assert.deepEqual(labels(workers + expr), ['IsCompleted', 'Wait'], expr);
    }
    for (const expr of ['Worker.Words(3).', 'var job = Task.Run(Worker.Read); job.', 'Task<int> job = null; job.']) {
        assert.deepEqual(labels(workers + expr), ['IsCompleted', 'Result', 'Wait'], expr);
    }
    for (const expr of [
        'var names = await Worker.Words(3); names[0].',
        'var job = Worker.Words(3); var names = await job; names[0].',
        'Worker.Words(3).Result[0].', '(await Worker.Words(3))[0].',
        'var element = await Task.Run(Worker.Read); element.GetRawText().',
        'Task.Run(Worker.Read).Result.ValueKind.', '(await Task.Run(Worker.Read)).GetRawText().'
    ]) assert.deepEqual(labels(workers + expr), stringMembers, expr);
    for (const expr of [
        'Task.Run(Worker.Read()).', 'Task.Run(() => 1 + 2).', 'Task.Run(Worker.Hidden).',
        'Task.Run(Worker.WithInput).', 'Task.Run(Worker.Native).', 'Task.Run(Worker.Instance).',
        'Task.Delay(1).Result.', 'var value = await Worker.Read(); value.'
    ]) assert.deepEqual(labels(workers + expr), [], expr);
    assert.deepEqual(labels('class Task<T> { public T Data; } Task<string> t = null; var v = await t; v.'), []);
    const local = 'using System.Threading.Tasks; class W { static string Get() => ""; static async Task Main() { ';
    assert.deepEqual(labels(local + 'var text = await Task.Run(Get); text.'), stringMembers);
});

test('task groups preserve result types across arrays, sequences, mixed arguments and repeated awaits', () => {
    const source = [
        'using System.IO; using System.Threading.Tasks; using System.Collections.Generic;',
        'var a = File.ReadAllTextAsync("a"); var b = File.ReadAllTextAsync("b");',
        'Task<string>[] reads = null; IEnumerable<Task<string>> seq = null;',
        'var list = new List<Task<string>>(); '
    ].join('\n');
    assert.deepEqual(labels(source + 'Task.When'), ['WhenAll', 'WhenAny']);
    assert.deepEqual(labels(source + 'reads.'), arrayMembers);
    for (const args of ['a, b', 'reads', 'seq', 'list', '[a, b]', 'new Task<string>[] { a, b }',
        'File.ReadAllTextAsync("x"), File.ReadAllTextAsync("y")', 'Task.Run(() => "x"), Task.Run(() => "y")']) {
        assert.deepEqual(labels(source + 'Task.WhenAll(' + args + ').Result[0].'), stringMembers, args);
        assert.deepEqual(labels(source + 'var done = await Task.WhenAny(' + args + '); var text = await done; text.'),
            stringMembers, args);
    }
    assert.deepEqual(labels(source + '(await Task.WhenAll<string>(a, b))[0].'), stringMembers);
    assert.deepEqual(labels(source + 'Task.WhenAny<string>(a, b).Result.Result.'), stringMembers);
    assert.deepEqual(labels(source + 'Task.Run(() => File.ReadAllTextAsync("x")).Result.'), stringMembers);
    assert.deepEqual(labels(source + 'Task.Run(async () => await Task.WhenAll(a, b)).Result[0].'), stringMembers);
    const query = 'using System.Linq; ' + source +
        'var pending = args.Select(path => File.ReadAllTextAsync(path)); var data = await Task.WhenAll(pending); ';
    assert.deepEqual(labels(query + 'data[0].'), stringMembers);
    for (const expr of ['Task.WhenAll()', 'Task.WhenAll(a, Task.Delay(1))',
        'Task.WhenAll(Task.Run(() => "x"), Task.Run(() => 42))', 'Task.WhenAny(a, Task.Delay(1)).Result']) {
        assert.deepEqual(labels(source + expr + '.'), ['IsCompleted', 'Wait'], expr);
    }
});

test('task group signature help and navigation distinguish params and sequence forms', async () => {
    const source = 'using System.Threading.Tasks; using System.Collections.Generic;\n' +
        'Task<string> a = null; Task<string>[] jobs = null; IEnumerable<Task> seq = null; ';
    const open = source + 'Task.WhenAll(';
    assert.equal(signatureHelp(open, open.length).signatures.length, 4);
    for (const [call, label] of [
        ['Task.WhenAll(a, a, a)', 'Task<TResult[]> WhenAll<TResult>(params Task<TResult>[] tasks)'],
        ['Task.WhenAny(jobs)', 'Task<Task<TResult>> WhenAny<TResult>(params Task<TResult>[] tasks)'],
        ['Task.WhenAll(seq)', 'Task WhenAll(IEnumerable<Task> tasks)'],
        ['Task.WhenAny(a, Task.Delay(1))', 'Task<Task> WhenAny(params Task[] tasks)']
    ]) {
        const code = source + call;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.activeParameter, 0);
        assert.equal(hints.signatures[hints.activeSignature].label, label);
        const offset = code.lastIndexOf('When');
        assert.equal(hover(code, offset), label);
        const target = await location(definition(code, offset), code, 'Program.csxx');
        assert.equal(path.basename(target.file), 'Tasks.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.equal(line.trim(), 'public static ' + label + ';');
    }
    const explicit = source + 'Task.WhenAll<string>(a, ';
    assert.equal(signatureHelp(explicit, explicit.length).signatures[0].label,
        'Task<string[]> WhenAll<string>(params Task<string>[] tasks)');
});

test('async file operations resolve the result type and cancellation overload without a task import', () => {
    const source = 'using System.IO; using System.Threading; var stop = new CancellationTokenSource(); ';
    assert.deepEqual(labels(source + 'var text = await File.ReadAllTextAsync("x"); text.'), stringMembers);
    assert.deepEqual(labels(source + '(await File.ReadAllLinesAsync("x", stop.Token))[0].'), stringMembers);
    assert.deepEqual(labels(source + '(await File.ReadAllBytesAsync("x", stop.Token))[0].'), ['ToString']);
    for (const op of ['Read', 'Write', 'Append']) {
        for (const data of op === 'Append' ? ['Text', 'Lines'] : ['Text', 'Lines', 'Bytes']) {
            const method = op + 'All' + data + 'Async';
            const read = op === 'Read';
            const args = read ? '"x"' : '"x", contents';
            const type = { Text: 'string', Lines: 'string[]', Bytes: 'byte[]' }[data];
            const start = source + 'File.' + method + '(' + args;
            const plain = start + ')';
            const token = start + ', stop.Token)';
            const hints = signatureHelp(token, token.length - 1);
            assert.equal(signatureHelp(plain, plain.length - 1).activeSignature, 0);
            assert.equal(hints.activeSignature, 1);
            assert.equal(hints.activeParameter, read ? 1 : 2);
            const expected = (read ? 'Task<' + type + '>' : 'Task') + ' ' + method + '(string path, ' +
                (read ? '' : type + ' contents, ') + 'CancellationToken cancellationToken)';
            assert.equal(hints.signatures[1].label, expected);
            assert.equal(hover(token, token.indexOf(method)), expected);
            assert.equal(path.basename(definition(token, token.indexOf(method)).file), 'IO.txt');
            assert.deepEqual(labels(token + '.'), read ? ['IsCompleted', 'Result', 'Wait'] : ['IsCompleted', 'Wait']);
        }
    }
});

test('byte aliases, queue snapshots and out parameters retain their element types', () => {
    for (const name of ['byte', 'Byte', 'System.Byte']) {
        const prefix = 'using System; ' + name;
        assert.deepEqual(labels(prefix + '.'), ['MinValue', 'MaxValue', 'Parse', 'TryParse']);
        assert.deepEqual(labels(prefix + '.TryParse("4", out var b); b.'), ['ToString']);
        assert.deepEqual(labels(prefix + '.Parse("4").'), ['ToString']);
        assert.deepEqual(labels(prefix + '.MaxValue.'), ['ToString']);
    }
    const worker = 'using System.Threading.Tasks; static class Worker { public static byte Read(byte n) => n; } ';
    assert.deepEqual(labels(worker + 'Task.Run(() => Worker.Read(42)).Result.'), ['ToString']);
    assert.deepEqual(labels(worker + 'Task.Run(() => Worker.Read(2_55)).Result.'), ['ToString']);
    assert.deepEqual(labels(worker + 'Task.Run(() => Worker.Read(256)).Result.'), []);
    const source = 'using System.Collections.Concurrent; var q = new ConcurrentQueue<byte>(); ';
    assert.deepEqual(labels(source + 'q.'),
        ['Count', 'IsEmpty', 'Enqueue', 'TryPeek', 'TryDequeue', 'ToArray', 'Clear']);
    assert.deepEqual(labels(source + 'q.ToArray().'), arrayMembers);
    assert.deepEqual(labels(source + 'q.ToArray()[0].'), ['ToString']);
    assert.deepEqual(labels(source + 'q.TryDequeue(out var value); value.'), ['ToString']);
    for (const [call, expected] of [
        ['Enqueue(32)', 'void Enqueue(byte item)'],
        ['TryPeek(out var b)', 'bool TryPeek(out byte result)'],
        ['TryDequeue(out var b)', 'bool TryDequeue(out byte result)'],
        ['ToArray()', 'byte[] ToArray()'],
        ['Clear()', 'void Clear()']
    ]) {
        const code = source + 'q.' + call;
        assert.equal(signatureHelp(code, code.length - 1).signatures[0].label, expected);
        assert.equal(path.basename(definition(code, source.length + 2).file), 'Concurrent.txt');
    }
});

test('stream operations and using statements resolve inherited members within scope', () => {
    const source = 'using System.IO; ';
    const stream = ['Length', 'Position', 'CanRead', 'CanWrite', 'CanSeek', 'Read', 'Write',
        'ReadByte', 'WriteByte', 'Flush', 'CopyTo', 'Close', 'Dispose',
        'ReadAsync', 'WriteAsync', 'CopyToAsync', 'FlushAsync', 'DisposeAsync'];
    const fileStream = ['Flush', 'Lock', 'Unlock', ...stream.filter(name => name !== 'Flush')];
    assert.deepEqual(labels('System.IDisposable value; value.'), ['Dispose']);
    assert.deepEqual(labels(source + 'using va'), ['var']);
    assert.deepEqual(labels(source + 'using Me'), ['MemoryStream']);
    assert.deepEqual(labels(source + 'using System; using ID'), ['IDisposable']);
    assert.deepEqual(labels(source + 'new FileSt'), []);
    assert.deepEqual(labels(source + 'File.ReadAllBytes("x").'), arrayMembers);
    for (const method of ['OpenRead', 'OpenWrite', 'Create']) {
        assert.deepEqual(labels(source + 'using var file = File.' + method + '("x"); file.'), fileStream);
    }
    const resource = source + 'using (var file = File.OpenRead("x")) ';
    assert.deepEqual(labels(resource + '{ file.'), fileStream);
    assert.deepEqual(labels(resource + '{ file.ReadByte(); } file.'), []);
    assert.deepEqual(labels(resource + 'file.ReadByte(); file.'), []);
    const memory = source + 'using var buffer = new MemoryStream(42); ';
    assert.deepEqual(labels(memory + 'buffer.'), ['ToArray', ...stream]);
    assert.deepEqual(labels(memory + 'buffer.ToArray()[0].'), ['ToString']);
    for (const [expr, expected] of [
        ['new MemoryStream(42)', 'MemoryStream(int capacity)'],
        ['new MemoryStream(new byte[42])', 'MemoryStream(byte[] buffer)'],
        ['buffer.Read(data, 0, 2)', 'int Read(byte[] buffer, int offset, int count)'],
        ['buffer.WriteByte(4)', 'void WriteByte(byte value)'],
        ['buffer.CopyTo(file)', 'void CopyTo(Stream destination)'],
        ['buffer.CopyTo(file, 4096)', 'void CopyTo(Stream destination, int bufferSize)'],
        ['buffer.ToArray()', 'byte[] ToArray()'],
        ['File.WriteAllBytes("x", data)', 'void WriteAllBytes(string path, byte[] contents)']
    ]) {
        const code = memory + expr;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, expected);
        const index = expr.startsWith('new ') ? 4 : expr.indexOf('.') + 1;
        assert.equal(path.basename(definition(code, memory.length + index).file), 'IO.txt');
    }
});

test('only FileStream offers the synchronous Flush(bool) overload', () => {
    const source = 'using System.IO; using var file = File.Create("x"); Stream stream = file; ' +
        'using var memory = new MemoryStream(); ';
    const parameter = 'void Flush(bool flushToDisk)';
    for (const args of ['', 'true', 'false']) {
        const code = source + 'file.Flush(' + args + ')';
        const index = code.indexOf('Flush');
        const hints = signatureHelp(code, code.length - 1);
        const label = args ? parameter : 'void Flush()';
        assert.equal(hints.signatures[hints.activeSignature].label, label);
        assert.equal(hover(code, index), label);
        const target = definition(code, index);
        assert.equal(path.basename(target.file), 'IO.txt');
        assert.equal(target.owner, args ? 'FileStream' : 'Stream');
    }
    for (const expr of ['stream.Flush(', 'memory.Flush(', 'file.FlushAsync(']) {
        const code = source + expr;
        const signatures = signatureHelp(code, code.length).signatures.map(item => item.label);
        assert.deepEqual(signatures, expr.includes('Async')
            ? ['Task FlushAsync()', 'Task FlushAsync(CancellationToken cancellationToken)']
            : ['void Flush()']);
    }
});

test('File.Open and FileMode resolve the intended type even when a local enum has the same name', () => {
    const source = 'using System.IO; ';
    const modes = ['CreateNew', 'Create', 'Open', 'OpenOrCreate', 'Truncate', 'Append'];
    assert.deepEqual(labels(source + 'FileMode.'), modes);
    assert.deepEqual(labels('System.IO.FileMode.'), modes);
    const shadow = source + 'enum FileMode { Custom } ';
    assert.deepEqual(labels(shadow + 'FileMode.'), ['Custom']);
    assert.deepEqual(labels(shadow + 'System.IO.FileMode.'), modes);
    assert.deepEqual(labels(source + 'var f = File.Open("x", FileMode.CreateNew); f.WriteA'), ['WriteAsync']);
    const call = source + 'File.Open("copy", FileMode.CreateNew)';
    assert.equal(hover(call, call.indexOf('Open')), 'FileStream Open(string path, FileMode mode)');
    assert.equal(path.basename(definition(call, call.indexOf('CreateNew')).file), 'IO.txt');
    assert.equal(signatureHelp(call, call.length - 1).activeParameter, 1);
});

test('await using filters resource types and keeps the parenthesized binding local', () => {
    const source = 'using System; using System.IO; using System.Net; using System.Collections.Concurrent; ';
    assert.deepEqual(labels(source + 'await using va'), ['var']);
    assert.deepEqual(labels(source + 'await using IA'), ['IAsyncDisposable']);
    assert.deepEqual(labels(source + 'await using ID'), []);
    assert.deepEqual(labels(source + 'using IA'), []);
    assert.deepEqual(labels(source + 'await using System.IO.'), ['Stream', 'FileStream', 'MemoryStream', 'Pipes']);
    assert.deepEqual(labels(source + 'await using HttpList'), []);
    assert.deepEqual(labels(source + 'await using Block'), []);
    assert.deepEqual(labels(source + 'using Block'), ['BlockingCollection']);
    const resources = source + 'var input = File.OpenRead("file"); var listener = new HttpListener(); ';
    assert.deepEqual(labels(resources + 'await using (inp'), ['input']);
    assert.deepEqual(labels(resources + 'await using (list'), []);
    assert.deepEqual(labels(resources + 'using (list'), ['listener']);
    const group = source + 'await using (var file = File.Create("x")) ';
    assert.deepEqual(labels(group + '{ file.Dis'), ['Dispose', 'DisposeAsync']);
    assert.deepEqual(labels(group + '{ await file.FlushAsync(); } file.'), []);
    assert.deepEqual(labels(group + 'await file.FlushAsync(); file.'), []);
    const custom = source + 'class AsyncOnly : IAsyncDisposable {} class Inherited : AsyncOnly {} ';
    assert.deepEqual(labels(custom + 'await using Inh'), ['Inherited']);
    assert.deepEqual(labels(custom + 'using Inh'), []);
    const contract = source + 'IAsyncDisposable output = new MemoryStream(); output.';
    assert.deepEqual(labels(contract), ['DisposeAsync']);
    assert.deepEqual(labels(contract + 'DisposeAsync().'), ['IsCompleted', 'Wait']);
    const call = contract + 'DisposeAsync()';
    assert.equal(hover(call, contract.length), 'Task DisposeAsync()');
    assert.equal(path.basename(definition(call, contract.length).file), 'System.txt');
});

test('async stream overloads resolve result handles, hints, hover and declarations', () => {
    const source = 'using System.IO; using System.Threading; var stop = new CancellationTokenSource(); ' +
        'await using var file = File.OpenRead("x"); await using var memory = new MemoryStream(); ' +
        'Stream stream = file; byte[] data = new byte[64]; ';
    const slice = 'byte[] buffer, int offset, int count';
    const token = 'CancellationToken cancellationToken';
    for (const owner of ['stream', 'file', 'memory']) {
        const prefix = source + owner + '.';
        for (const [method, args, parameters] of [
            ['ReadAsync', 'data, 0, 64', slice],
            ['ReadAsync', 'data, 0, 64, stop.Token', slice + ', ' + token],
            ['WriteAsync', 'data, 0, 64', slice],
            ['WriteAsync', 'data, 0, 64, stop.Token', slice + ', ' + token],
            ['CopyToAsync', 'memory', 'Stream destination'],
            ['CopyToAsync', 'memory, 64', 'Stream destination, int bufferSize'],
            ['CopyToAsync', 'memory, data.Length', 'Stream destination, int bufferSize'],
            ['CopyToAsync', 'memory, stop.Token', 'Stream destination, ' + token],
            ['CopyToAsync', 'memory, 64, stop.Token', 'Stream destination, int bufferSize, ' + token],
            ['FlushAsync', '', ''],
            ['FlushAsync', 'stop.Token', token],
            ['DisposeAsync', '', '']
        ]) {
            const read = method === 'ReadAsync';
            const code = prefix + method + '(' + args + ')';
            const label = (read ? 'Task<int> ' : 'Task ') + method + '(' + parameters + ')';
            const hints = signatureHelp(code, code.length - 1);
            assert.equal(hints.signatures[hints.activeSignature].label, label);
            assert.equal(hints.activeParameter, args.split(',').length - 1);
            assert.equal(hover(code, prefix.length), label);
            const target = definition(code, prefix.length);
            assert.equal(path.basename(target.file), 'IO.txt');
            assert.equal(target.params.map(p => p.type + ' ' + p.name).join(', '), parameters);
            assert.deepEqual(labels(code + '.'), read ? ['IsCompleted', 'Result', 'Wait'] : ['IsCompleted', 'Wait']);
        }
    }
    assert.deepEqual(labels(source + 'var job = file.ReadAsync(data, 0, 64); job.'), ['IsCompleted', 'Result', 'Wait']);
    assert.deepEqual(labels(source + 'var job = file.DisposeAsync(); job.'), ['IsCompleted', 'Wait']);
});

test('BlockingCollection specializes constructors, bounded operations and snapshots', () => {
    const imports = 'using System.Collections.Concurrent; ';
    assert.deepEqual(labels('using System.Collections.Generic; new Blocking'), []);
    for (const [args, params] of [['', ''], ['2', 'int boundedCapacity']]) {
        const call = imports + 'new BlockingCollection<string>(' + args + ')';
        const hints = signatureHelp(call, call.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, 'BlockingCollection<string>(' + params + ')');
    }
    const source = imports + 'using var queue = new BlockingCollection<string>(2); queue.';
    assert.deepEqual(labels(source), ['BoundedCapacity', 'Count', 'IsAddingCompleted', 'IsCompleted',
        'Add', 'Take', 'TryAdd', 'TryTake', 'CompleteAdding', 'ToArray', 'Dispose']);
    assert.deepEqual(labels(source + 'Take().'), stringMembers);
    assert.deepEqual(labels(source + 'TryTake(out var value); value.'), stringMembers);
    assert.deepEqual(labels(source + 'ToArray()[0].'), stringMembers);
    for (const [call, label] of [
        ['Add("msg", ', 'void Add(string item, CancellationToken cancellationToken)'],
        ['TryAdd("msg", 200, ', 'bool TryAdd(string item, int millisecondsTimeout, CancellationToken cancellationToken)'],
        ['TryTake(out var result, ', 'bool TryTake(out string item, int millisecondsTimeout)']
    ]) {
        const code = source + call;
        const hints = signatureHelp(code, code.length);
        assert.equal(hints.signatures[hints.activeSignature].label, label);
    }
    for (const [call, label] of [
        ['Add("first")', 'void Add(string item)'],
        ['Take()', 'string Take()'],
        ['TryAdd("first")', 'bool TryAdd(string item)'],
        ['TryTake(out var value)', 'bool TryTake(out string item)'],
        ['CompleteAdding()', 'void CompleteAdding()'],
        ['ToArray()', 'string[] ToArray()'],
        ['Dispose()', 'void Dispose()']
    ]) {
        const code = source + call;
        assert.equal(hover(code, source.length), label);
        assert.equal(signatureHelp(code, code.length - 1).signatures[0].label, label);
        assert.equal(path.basename(definition(code, source.length).file), 'Concurrent.txt');
    }
});

test('worker captures, async returns and Interlocked are available in the editor', () => {
    const source = workers + 'string message = "hello"; int n = 2; ';
    assert.deepEqual(labels(source + 'Interlocked.'), ['Increment', 'Decrement', 'Add', 'Exchange', 'CompareExchange', 'Read']);
    assert.deepEqual(labels(source + 'Task.Run(() => message).Result.'), stringMembers);
    assert.deepEqual(labels(source + 'Task.Run(() => Worker.WithInput(n)).'), ['IsCompleted', 'Result', 'Wait']);
    assert.deepEqual(labels(source + 'Task.Run(async () => await Worker.Words(1)).Result[0].'), stringMembers);
    assert.deepEqual(labels(source + 'Task.Run(async () => { await Worker.Pause(); return message; }).Result.'), stringMembers);
});

test('Task.Run expression lambdas allow direct static calls with literal inputs', () => {
    const source = workers.replace('class Worker {', 'class Worker { ' +
        'public static string Format(int n, string text, bool ok) => text;');
    assert.deepEqual(labels(source + 'Task.Run(() => Worker.'), ['Format', 'Read', 'Log', 'WithInput', 'Pause', 'Words']);
    assert.deepEqual(labels(source + 'Task.Run(static () => Worker.'), ['Format', 'Read', 'Log', 'WithInput', 'Pause', 'Words']);
    assert.deepEqual(labels(source + 'Task.Run(() => Worker.Log()).'), ['IsCompleted', 'Wait']);
    assert.deepEqual(labels(source + 'Task.Run(() => Worker.Read()).Result.GetRawText().'), stringMembers);
    assert.deepEqual(labels(source + 'Task.Run(static () => "ready").Result.'), stringMembers);
    for (const [body, type] of [['42', 'int'], ['-42L', 'long'], ['false', 'bool'], ['Worker.WithInput(1)', 'int']]) {
        const code = source + 'Task.Run(static () => ' + body + ').Result';
        assert.equal(complete(code, code.length)[0].detail, type);
    }
    for (const body of ['null', 'n', '$"n={n}"', 'Worker.Format(1, $"{n}", true)']) {
        assert.deepEqual(labels(source + 'Task.Run(() => ' + body + ').'), []);
    }
    for (const args of ['-7, "name, text", true', '1, null, false']) {
        const call = source + 'Task.Run(() => Worker.Format(' + args + '))';
        assert.deepEqual(labels(call + '.Result.'), stringMembers);
        assert.equal(definition(call, call.lastIndexOf('Format')).offset, source.indexOf('Format'));
        const hints = signatureHelp(call, call.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, 'Task<TResult> Run<TResult>(Func<TResult> function)');
    }
    for (const target of ['WithInput(n)', 'WithInput(1 + 2)', 'WithInput("bad")', 'WithInput(Worker.Read())',
        'WithInput()', 'Hidden()', 'Instance()', 'Native()']) {
        assert.deepEqual(labels(source + 'Task.Run(() => Worker.' + target + ').'), [], target);
    }
});

test('task signatures and definitions retain async metadata and distinguish worker results', async () => {
    for (const [call, signature] of [
        ['Thread.Sleep(1)', 'void Sleep(int milliseconds)'],
        ['Task.Delay(1)', 'async Task Delay(int milliseconds)'],
        ['Task.Run(Worker.Read)', 'Task<TResult> Run<TResult>(Func<TResult> function)'],
        ['Task.Run(Worker.Log)', 'Task Run(Action action)'],
        ['Worker.Words(1).Wait()', 'void Wait()']
    ]) {
        const code = workers + call;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, signature);
        const symbol = definition(code, workers.length + call.lastIndexOf('.', call.lastIndexOf('(')) + 1);
        const target = await location(symbol, code, 'Program.csxx');
        assert.equal(path.basename(target.file), 'Tasks.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.includes(signature), line);
    }
    const group = workers + 'Task.Run(Worker.Read)';
    assert.equal(definition(group, group.lastIndexOf('Read')).offset, workers.indexOf('Read()'));
    const call = workers + 'var result = await Worker.Words(';
    assert.equal(signatureHelp(call, call.length).signatures[0].label, 'async Task<string[]> Words(int count)');
    assert.equal(definition(call, call.lastIndexOf('Words')).offset, workers.indexOf('Words('));
    const typed = workers + 'Worker.Words(1).Result';
    assert.equal(complete(typed, typed.length)[0].detail, 'string[]');
    assert.equal(path.basename(definition(typed, typed.lastIndexOf('Result')).file), 'Tasks.txt');
});

test('namespaces, generic fields and declarations in the unsaved buffer', async () => {
    const rows = [
        { kind: 'struct', name: 'Box', typeParams: ['T'] },
        { kind: 'field', name: 'Value', owner: 'Box', type: 'T' },
        { kind: 'class', name: 'Helpers', typeParams: [] },
        { kind: 'method', name: 'Private', owner: 'Helpers', public: false, type: 'void' },
        { kind: 'method', name: 'Echo', owner: 'Helpers', type: 'T', typeParams: ['T'],
            params: [{ name: 'value', type: 'T' }], public: true }
    ].map(row => ({ ...row, namespace: 'Demo.Lib' }));
    const suggestions = text => complete(text, text.length, rows);
    assert.deepEqual(suggestions('Box'), []);
    assert.equal(suggestions('using Demo.')[0].label, 'Lib');
    assert.equal(suggestions('Demo.Lib.B')[0].label, 'Box');
    assert.equal(suggestions('namespace Demo.Lib; Box')[0].detail, 'Demo.Lib.Box<T>');
    assert.equal(suggestions('namespace Demo { namespace Lib { Box')[0].label, 'Box');
    assert.deepEqual(suggestions('namespace A { using Demo.Lib; } namespace B { Box'), []);
    assert.deepEqual(suggestions('using Demo.Lib; Helpers.'), [
        { label: 'Echo', kind: 'Method', detail: 'T Echo<T>(T value)' }
    ]);
    assert.equal(suggestions('var b = new Demo.Lib.Box<double>(); b.')[0].detail, 'double');
    assert.equal(suggestions('using Demo.Lib; Box<Box<string>> b = new Box<Box<string>>(); b.Value.Value.')[0].label, 'Length');
    assert.equal(suggestions('using Demo.Lib; Box<string>[] data = new Box<string>[1]; data[0].')[0].detail, 'string');
    assert.equal(suggestions('using Demo.Lib; Box<int>[] data = new Box<int>[1]; foreach (var b in data) { b.')[0].detail, 'int');
    assert.equal(suggestions('using Demo.Lib; var b = Helpers.Echo<Box<string>>(value); b.')[0].detail, 'string');
    assert.deepEqual(labels('struct Point { public int X, Y; } var p = new Point(); p.'), ['X', 'Y']);
    const local = '/*🚀*/ struct Point<T> { public T X; }\nPoint<double> p = new Point<double>();\np.X';
    assert.equal(suggestions(local)[0].detail, 'double');
    const target = await location(definition(local, local.length), local, 'Point.csxx');
    assert.deepEqual(target.range.start, { line: 0, character: local.indexOf('X') });
    const variable = await location(definition(local, local.lastIndexOf('p.')), local, 'Point.csxx');
    assert.deepEqual(variable.range.start, { line: 1, character: 'Point<double> '.length });
    assert.equal(definition('/* Box */', 5, rows), undefined);
});

test('class receivers, access modifiers and constructors in the current buffer', () => {
    const widget = [
        'class Widget {',
        '    private int count;',
        '    public int Size { get; private set; }',
        '    public Widget(int count) { this.count = count; }',
        '    public int Read() => count;',
        '    public static Widget Make() => new Widget(1);',
        '    private void Update() { this.Size = count; }',
        '}'
    ].join('\n');
    assert.deepEqual(labels(widget + '\nWidget.'), ['Make']);
    assert.deepEqual(labels(widget + '\nnew Widget(1).'), ['Size', 'Read']);
    assert.deepEqual(labels(widget + '\nvar w = Widget.Make(); w.'), ['Size', 'Read']);
    assert.deepEqual(labels(widget + '\nvar w = new Widget(1); w.co'), []);
    assert.deepEqual(labels(widget + '\nclass Other { void Use(Widget w) { w.'), ['Size', 'Read']);
    const method = widget.indexOf('this.Size') + 'this.'.length;
    assert.deepEqual(complete(widget, method).map(entry => entry.label), ['count', 'Size', 'Read', 'Update']);
    assert.equal(definition(widget, widget.indexOf('this.count') + 5).offset, widget.indexOf('count;'));
    assert.equal(definition(widget, widget.indexOf('= count;') + 2).offset, widget.indexOf('count)'));
    assert.equal(definition(widget, widget.indexOf('=> count') + 3).offset, widget.indexOf('count;'));
    assert.equal(definition(widget, widget.indexOf('new Widget') + 4).offset, widget.indexOf('Widget(int'));
    assert.equal(definition(widget, widget.indexOf('Widget Make')).offset, widget.indexOf('Widget {'));
    assert.deepEqual(labels('class W { private int Count; static void M() { this.'), []);
    assert.deepEqual(labels('class Hidden { private Hidden() {} } new Hid'), []);
    assert.deepEqual(labels('static class Factory { } new Fac'), []);
});

test('specialized properties and instance methods across files', () => {
    const data = [
        { kind: 'class', name: 'Box', typeParams: ['T'] },
        { kind: 'constructor', owner: 'Box', name: 'Box', params: [{ name: 'value', type: 'T' }] },
        { kind: 'property', owner: 'Box', name: 'Value', type: 'T', instance: true },
        { kind: 'method', owner: 'Box', name: 'Read', type: 'T', instance: true },
        { kind: 'field', owner: 'Box', name: 'hidden', type: 'T', instance: true, public: false },
        { kind: 'class', name: 'Widget' },
        { kind: 'field', name: 'Name', owner: 'Widget', type: 'string', instance: true }
    ].map(row => ({ typeParams: [], params: [], public: true, namespace: 'Store', ...row }));
    const prefix = 'using Store; var box = new Box<Widget>(new Widget()); ';
    const suggestions = suffix => complete(prefix + suffix, prefix.length + suffix.length, data);
    assert.deepEqual(suggestions('box.'), [
        { label: 'Value', kind: 'Property', detail: 'Widget' },
        { label: 'Read', kind: 'Method', detail: 'Widget Read()' }
    ]);
    assert.deepEqual(suggestions('Box<Widget>.'), []);
    assert.deepEqual(suggestions('new Box'), [{ label: 'Box', kind: 'Constructor', detail: 'Box<T>(T value)' }]);
    assert.deepEqual(suggestions('new Box<string>("x").Read().L'), [
        { label: 'Length', kind: 'Property', detail: 'int' },
        { label: 'LastIndexOf', kind: 'Method', detail: 'int LastIndexOf(char value)' }
    ]);
    for (const suffix of ['box.Value.', 'box.Read().', 'var w = box.Read(); w.', 'var w = box.Value; w.']) {
        assert.deepEqual(suggestions(suffix), [{ label: 'Name', kind: 'Field', detail: 'string' }]);
    }
    assert.equal(definition(prefix, prefix.indexOf('Box<'), data).kind, 'constructor');
    assert.equal(definition(prefix + 'box.hidden', prefix.length + 5, data), undefined);
});

test('declared interface types constrain member completion and navigation', () => {
    const source = [
        'public interface ICounter { void Add(int n); public int Get(); }',
        'public class Counter<T> : ICounter, Demo.IOther {',
        '    public T Value { get; set; }',
        '    public void Add(int n) {}',
        '    public int Get() => 0;',
        '}',
        'ICounter counter = new Counter<string>();',
        'counter.Get();'
    ].join('\n');
    const cursor = source.indexOf('counter.Get') + 'counter.'.length;
    assert.deepEqual(complete(source, cursor), [
        { label: 'Add', kind: 'Method', detail: 'void Add(int n)' },
        { label: 'Get', kind: 'Method', detail: 'int Get()' }
    ]);
    assert.equal(definition(source, cursor).offset, source.indexOf('Get();'));
    assert.equal(definition(source, source.indexOf(': ICounter') + 2).kind, 'interface');
    assert.deepEqual(labels(source + '\nnew ICount'), []);
    assert.deepEqual(labels(source + '\nICounter.'), []);
    const concrete = source + '\nnew Counter<string>().V';
    assert.equal(complete(concrete, concrete.length)[0].detail, 'string');
    const external = [
        { name: 'IOther', kind: 'interface', namespace: 'Demo', typeParams: [] },
        { name: 'Reset', kind: 'method', namespace: 'Demo', owner: 'IOther',
            type: 'void', instance: true, public: true, params: [] }
    ];
    const arg = 'using Demo; class Runner { public void Run(IOther item) { item.';
    assert.deepEqual(complete(arg, arg.length, external), [{ label: 'Reset', kind: 'Method', detail: 'void Reset()' }]);
    assert.equal(definition(source, source.indexOf('IOther'), external).kind, 'interface');
    const typed = source + '\nCount';
    assert.equal(complete(typed, typed.length).find(e => e.kind === 'Class').detail,
        'Counter<T> : ICounter, Demo.IOther');
});

test('collection members, element types and built-in declaration locations', async () => {
    const prefix = [
        'using System.Collections.Generic;',
        'class Book { public string Title { get; set; } }',
        'var books = new List<Book>();',
        'var catalog = new Dictionary<string, Book>();',
        ''
    ].join('\n');
    const entries = suffix => complete(prefix + suffix, prefix.length + suffix.length);
    assert.deepEqual(labels('System.Collections.Generic.'),
        ['List', 'Queue', 'Stack', 'PriorityQueue', 'Dictionary', 'KeyValuePair', 'KeyNotFoundException', 'IAsyncEnumerable', 'IAsyncEnumerator', 'IEnumerable', 'IEnumerator']);
    assert.deepEqual(labels('Lis'), []);
    assert.deepEqual(entries('books.').map(e => e.label), [
        'Count', 'Capacity', 'EnsureCapacity', 'Add', 'AddRange', 'Insert', 'InsertRange',
        'Remove', 'RemoveAt', 'RemoveRange', 'RemoveAll', 'IndexOf', 'LastIndexOf', 'Contains',
        'Reverse', 'Sort', 'BinarySearch', 'Exists', 'Find', 'FindLast', 'FindIndex', 'FindLastIndex',
        'FindAll', 'TrueForAll', 'ForEach', 'Slice', 'Clear', 'ToArray'
    ]);
    assert.deepEqual(entries('catalog.').map(e => e.label),
        ['Count', 'Add', 'TryAdd', 'TryGetValue', 'ContainsKey', 'Remove', 'Clear']);
    assert.equal(entries('books.To')[0].detail, 'Book[] ToArray()');
    assert.equal(entries('catalog.Tr')[0].detail, 'bool TryAdd(string key, Book value)');
    assert.deepEqual(entries('foreach (var entry in catalog) { entry.'), [
        { label: 'Key', kind: 'Property', detail: 'string' },
        { label: 'Value', kind: 'Property', detail: 'Book' },
        { label: 'Deconstruct', kind: 'Method', detail: 'void Deconstruct(out string key, out Book value)' }
    ]);
    assert.equal(entries('var pair = new KeyValuePair<string, int>("tea", 3); pair.Key.')[0].label, 'Length');
    assert.equal(entries('foreach (var entry in catalog) { entry.Value.')[0].label, 'Title');
    for (const text of ['books[0].', 'books.ToArray()[0].', 'catalog["x"].', 'var book = catalog["a"]; book.',
        'foreach (var book in books) { book.', 'var nested = new Dictionary<string, List<Book>>(); nested["a"][0].']) {
        assert.deepEqual(entries(text), [{ label: 'Title', kind: 'Property', detail: 'string' }], text);
    }
    for (const [use, name, declaration] of [
        ['List<Book> items;', 'List', 'public class List<T>'],
        ['new List<Book>()', 'List', 'public List();'],
        ['new List<Book>(10)', 'List', 'public List(int capacity);'],
        ['new KeyValuePair<string, int>("tea", 3)', 'KeyValuePair', 'public KeyValuePair(TKey key, TValue value);'],
        ['foreach (var entry in catalog) { entry.Key', 'Key', 'public TKey Key { get; }'],
        ['foreach (var entry in catalog) { entry.Deconstruct(', 'Deconstruct',
            'public void Deconstruct(out TKey key, out TValue value);'],
        ['catalog.Add("x", value)', 'Add', 'public void Add(TKey key, TValue value);'],
        ['books.Count', 'Count', 'public int Count { get; }'],
        ['catalog["x"]', '[', 'public TValue this[TKey key] { get; set; }']
    ]) {
        const source = prefix + use;
        const symbol = definition(source, prefix.length + use.indexOf(name));
        const result = await location(symbol, source, 'Program.csxx');
        assert.equal(path.basename(result.file), 'Collections.txt');
        const line = (await fs.readFile(result.file, 'utf8')).split('\n')[result.range.start.line];
        assert.equal(line.trim(), declaration);
        assert.equal(line.slice(result.range.start.character, result.range.end.character), symbol.name);
    }
});

test('KeyValuePair deconstruction specializes the key and value in calls, statements and loops', () => {
    const prefix = 'using System.Collections.Generic; class Book { public string Title; } ' +
        'var catalog = new Dictionary<string, Book>(); var pair = new KeyValuePair<string, Book>("a", new Book()); ';
    const call = prefix + 'pair.Deconstruct(out var code, ';
    const help = signatureHelp(call, call.length);
    assert.equal(help.activeParameter, 1);
    assert.equal(help.signatures[0].label, 'void Deconstruct(out string key, out Book value)');
    assert.deepEqual(help.signatures[0].parameters, [{ label: 'out string key' }, { label: 'out Book value' }]);
    assert.deepEqual(labels(call + 'out var item); code.'), stringMembers);
    assert.deepEqual(labels(call + 'out var item); item.'), ['Title']);
    assert.deepEqual(labels(prefix + 'pair.De'), ['Deconstruct']);
    assert.ok(!labels(prefix + 'pair with { ').some(name => name === 'Key' || name === 'Value'));
    assert.deepEqual(labels(prefix + 'catalog.De'), []);
    assert.deepEqual(labels(prefix + 'catalog["a"].'), ['Title']);
    for (const statement of [
        'var (code, item) = pair; ',
        'var (code, item) = new KeyValuePair<string, Book>("a", new Book()); ',
        'foreach (var (code, item) in catalog) { ',
        'foreach (var entry in catalog) { var (code, item) = entry; ',
        'KeyValuePair<string, Book>[] rows; foreach (var (code, item) in rows) { ',
        'var rows = new[] { pair }; int index = 0; var (code, item) = rows[index++]; ',
        'foreach (var (code, item) in new[] { pair }) { ',
        'var rows = new[] { new KeyValuePair<string, Book>("a", new Book()) }; foreach (var (code, item) in rows) { ',
        'List<KeyValuePair<string, Book>> rows; var (code, item) = rows[0]; '
    ]) {
        const source = prefix + statement;
        assert.deepEqual(labels(source + 'code.'), stringMembers, statement);
        assert.deepEqual(labels(source + 'item.'), ['Title'], statement);
        assert.equal(hover(source + 'item', source.length), 'Book item');
        assert.equal(definition(source + 'item', source.length).offset, source.indexOf('item'));
    }
    assert.deepEqual(labels(prefix + 'foreach (var (_, titleOnly) in catalog) { } titleOnly'), []);
    assert.deepEqual(labels(prefix + 'var (x, y, z) = pair; x.'), []);
    assert.deepEqual(labels(prefix + 'var nested = new Dictionary<string, List<Book>>(); ' +
        'foreach (var (_, books) in nested) { books[0].'), ['Title']);
    const shadowed = 'using System.Collections.Generic; struct KeyValuePair<K,V> { public int Slot; } ';
    assert.deepEqual(labels(shadowed + 'KeyValuePair<int, string> p; p.'), ['Slot']);
    assert.deepEqual(labels(shadowed + 'Dictionary<int, string> d; foreach (var (_, text) in d) { text.'), stringMembers);
    assert.deepEqual(labels('System.Collections.Generic.Dictionary<string, int> d; ' +
        'foreach (var (name, _) in d) { name.'), stringMembers);
});

test('signature help specializes generic parameters and tracks nested arguments', () => {
    const prefix = 'using System.Collections.Generic; var costs = new Dictionary<string, int>(); ';
    const hints = suffix => signatureHelp(prefix + suffix, prefix.length + suffix.length);
    const constructor = hints('new Dictionary<string, int>(10');
    assert.deepEqual(constructor.signatures.map(s => s.label),
        ['Dictionary<string, int>()', 'Dictionary<string, int>(int capacity)']);
    assert.equal(constructor.activeSignature, 1);
    assert.equal(hints('new List<int>(').activeSignature, 0);
    const pair = hints('new KeyValuePair<string, int>("tea", ');
    assert.equal(pair.signatures[0].label, 'KeyValuePair<string, int>(string key, int value)');
    assert.equal(pair.activeParameter, 1);
    const add = hints('costs.Add("a,b)", Math.Max(1, 2)');
    assert.equal(add.activeParameter, 1);
    assert.equal(add.signatures[0].label, 'void Add(string key, int value)');
    assert.deepEqual(add.signatures[0].parameters, [{ label: 'string key' }, { label: 'int value' }]);
    assert.equal(hints('costs.TryAdd("a,b').activeParameter, 0);
    assert.equal(hints('costs.TryAdd("x", Math.Max(2, ').signatures[0].label, 'Max(x, y)');
    assert.equal(hints('costs[').signatures[0].label, 'int this[string key]');
    assert.equal(hints('costs.Add("x", 1);'), null);
    assert.equal(hints('// costs.TryAdd('), null);
});

test('generic interface members retain their result type and overloads select declarations', () => {
    const api = [
        'interface IReader<T> { T Read(); }',
        'class Box<T> : IReader<T> { public T Read() => Value; public T Value; }',
        'class Log {',
        '    public static void Write(int n) {}',
        '    public static void Write(string text) {}',
        '    public static void Write(int n, string text) {}',
        '}',
        'IReader<string> reader = new Box<string>();',
        ''
    ].join('\n');
    assert.deepEqual(labels(api + 'reader.'), ['Read']);
    assert.deepEqual(labels(api + 'reader.Read().'), stringMembers);
    assert.equal(definition(api + 'reader.Read()', api.length + 8).owner, 'IReader');
    const method = api + 'reader.Read(';
    assert.equal(signatureHelp(method, method.length).signatures[0].label, 'string Read()');
    const signatures = api + 'Log.Write(1, ';
    const result = signatureHelp(signatures, signatures.length);
    assert.equal(result.signatures.length, 3);
    assert.equal(result.activeSignature, 2);
    for (const [call, signature] of [['Log.Write(5)', 'Write(int n)'], ['Log.Write("x")', 'Write(string text)'],
        ['Log.Write(3, "x")', 'Write(int n, string text)']]) {
        assert.equal(definition(api + call, api.length + 4).offset, api.indexOf(signature));
    }
});

test('inherited and overridden members respect visibility and receiver types', () => {
    const code = [
        'abstract class Instrument {',
        '    private int hidden;',
        '    protected int rate;',
        '    public string Name { get; }',
        '    protected Instrument(int start) { rate = start; }',
        '    public abstract string Label();',
        '    public virtual int Fee(int value) => value;',
        '}',
        'class Card : Instrument {',
        '    public Card(int amount) : base(amount) {}',
        '    public override string Label() => Name;',
        '    public sealed override int Fee(int value) => base.Fee(value) + rate;',
        '}',
        'sealed class Gold : Card { public Gold(int n) : base(n) {} }',
        ''
    ].join('\n');
    const suggestions = suffix => complete(code + suffix, code.length + suffix.length);
    const target = suffix => definition(code + suffix, code.length + suffix.length);
    assert.deepEqual(suggestions('new Instr'), []);
    assert.deepEqual(suggestions('class More : Go'), []);
    assert.deepEqual(suggestions('class More : Card { public override ').map(x => x.label), ['Label']);
    assert.deepEqual(suggestions('new Gold(3).').map(x => x.label), ['Label', 'Fee', 'Name']);
    assert.deepEqual(suggestions('class More : Card { void Show() { this.ra').map(x => x.label), ['rate']);
    assert.deepEqual(suggestions('class More : Card { void Show() { base.hid'), []);
    assert.deepEqual(suggestions('class More : Card { void F(Instrument x) { x.ra'), []);
    assert.equal(target('new Gold(3).Fee').owner, 'Card');
    assert.equal(target('Instrument i = new Card(4); i.Fee').owner, 'Instrument');
    assert.equal(definition(code, code.indexOf('base.Fee') + 5).offset, code.indexOf('Fee(int'));
    assert.equal(definition(code, code.indexOf('base(amount)')).kind, 'constructor');
    const init = signatureHelp(code, code.indexOf('base(amount)') + 5);
    assert.equal(init.signatures[0].label, 'Instrument(int start)');
    const overridden = code + 'new Gold(1).Fee(';
    assert.deepEqual(signatureHelp(overridden, overridden.length).signatures.map(s => s.label),
        ['sealed override int Fee(int value)']);
    const inferred = 'class A<T> { public T Item; } class B<U> : A<U> {} class C : B<string> {} new C().Item.';
    assert.deepEqual(labels(inferred), stringMembers);
    assert.deepEqual(labels('class A : B {} class B : A { public int X; } new A().'), ['X']);
});

test('catch variables are scoped and Exception navigates to its API declarations', async () => {
    const source = 'using System; try { throw new Exception("bad"); } catch (Exception ex) { ex.Message; }';
    assert.deepEqual(labels('new System.Exception().'), ['Message']);
    assert.deepEqual(labels(source + ' ex.'), []);
    assert.equal(definition(source, source.indexOf('ex.Message')).offset, source.indexOf('ex)'));
    const message = definition(source, source.indexOf('Message'));
    const target = await location(message, source, 'Program.csxx');
    assert.equal(path.basename(target.file), 'System.txt');
    assert.equal(message.type, 'string');
    assert.equal(definition(source, source.indexOf('new Exception') + 4).params.length, 1);
    const info = signatureHelp(source, source.indexOf('"bad"') + 5);
    assert.equal(info.signatures[info.activeSignature].label, 'Exception(string message)');
});

test('fault types follow using scopes and retain inherited Message and both constructors', async () => {
    for (const [namespace, file, names] of [
        ['System', 'System.txt', ['SystemException', 'ArithmeticException', 'DivideByZeroException', 'OverflowException',
            'IndexOutOfRangeException', 'NullReferenceException', 'InvalidOperationException', 'FormatException',
            'ArgumentException', 'ArgumentNullException', 'ArgumentOutOfRangeException', 'UnauthorizedAccessException']],
        ['System.IO', 'IO.txt', ['IOException', 'FileNotFoundException']],
        ['System.Collections.Generic', 'Collections.txt', ['KeyNotFoundException']]
    ]) {
        for (const name of names) {
            const prefix = 'using ' + namespace + '; try {} catch (';
            const qualified = namespace + '.' + name;
            assert.deepEqual(labels('try {} catch (' + name), []);
            assert.deepEqual(labels(prefix + name), [name]);
            assert.deepEqual(labels('throw new ' + qualified), [name]);
            const source = prefix + name + ' failure) { failure.Message';
            assert.deepEqual(labels(source + '.'), stringMembers);
            assert.deepEqual(labels(source + '; } failure.'), []);
            assert.equal(hover(source, source.length), 'string System.Exception.Message');
            const inherited = definition(source, source.length);
            assert.equal(inherited.owner, 'Exception');
            assert.equal(path.basename(inherited.file), 'System.txt');

            const call = 'new ' + qualified + '("bad")';
            const at = call.indexOf(name);
            const hints = signatureHelp(call, call.length - 1);
            assert.deepEqual(hints.signatures.map(sig => sig.label), [name + '()', name + '(string message)']);
            assert.equal(hints.activeSignature, 1);
            assert.equal(hover(call, at), name + '(string message)');
            const target = await location(definition(call, at), call, 'Program.csxx');
            assert.equal(path.basename(target.file), file);
            const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
            assert.equal(line.trim(), 'public ' + name + '(string message);');
            assert.deepEqual(labels(call + '.'), ['Message']);
        }
    }
});

test('namespace and exception completions distinguish File, fault types and custom subclasses', () => {
    assert.deepEqual(labels('using System.I'), ['IO']);
    assert.deepEqual(labels('using System.IO.'), ['Hashing', 'Pipes', 'MemoryMappedFiles']);
    assert.deepEqual(labels('using System; IO.'), []);
    assert.deepEqual(labels('using System; FileNot'), []);
    assert.deepEqual(labels('namespace A { using System.IO; } namespace B { FileNot'), []);
    assert.deepEqual(labels('System.IO.'), [
        'Hashing', 'File', 'Path', 'DirectoryInfo', 'FileInfo', 'Directory',
        'UnixFileMode', 'FileMode', 'Stream', 'FileStream', 'MemoryStream', 'IOException', 'FileNotFoundException',
        'Pipes', 'MemoryMappedFiles'
    ]);
    assert.deepEqual(labels('try {} catch (System.IO.'), ['IOException', 'FileNotFoundException']);
    assert.deepEqual(labels('throw new System.Collections.Generic.'), ['KeyNotFoundException']);
    const prefix = 'using System.IO; class MyFault : IOException {} class MyData {} ';
    assert.deepEqual(labels(prefix + 'try {} catch (My'), ['MyFault']);
    assert.deepEqual(labels(prefix + 'throw new My'), ['MyFault']);
    assert.deepEqual(labels(prefix + 'new My'), ['MyFault', 'MyData']);
    assert.deepEqual(labels(prefix + 'try {} catch (MyFault e) { e.'), ['Message']);
    const call = 'System.IO.File.ReadAllText(path)';
    assert.equal(hover(call, call.indexOf('Read')), 'string ReadAllText(string path)');
    assert.equal(path.basename(definition(call, call.indexOf('Read')).file), 'IO.txt');
    assert.equal(hover('/* System.Exception */', 12), undefined);
    assert.equal(hover('"System.Exception"', 12), undefined);
});

test('ref and out parameters retain the declared signature and infer out variables', () => {
    const declarations = [
        'class Data { public string Text { get; } }',
        'class Api {',
        '    public static void Set(int n) {}',
        '    public static void Set(ref int n) { n = 1; }',
        '    public static void Copy<T>(T item, out T result) { result = item; }',
        '}',
        'int n = 0; Api.Set(ref n);',
        'Api.Copy<Data>(new Data(), out var copy);',
        ''
    ].join('\n');
    const set = declarations.indexOf('Api.Set');
    assert.equal(definition(declarations, set + 4).offset, declarations.indexOf('Set(ref int'));
    assert.equal(definition(declarations, set + 12).offset, declarations.indexOf('n = 0'));
    assert.deepEqual(labels(declarations + 'copy.'), ['Text']);
    const source = 'using System.Collections.Generic;\n' + declarations +
        'var map = new Dictionary<string, Data>();\nif (map.TryGetValue("key", out var found)) { found.Text; }';
    const lookup = source.indexOf('TryGetValue');
    const result = signatureHelp(source, source.indexOf('out var found'));
    assert.equal(result.activeParameter, 1);
    assert.equal(result.signatures[0].label, 'bool TryGetValue(string key, out Data value)');
    assert.equal(definition(source, lookup).owner, 'Dictionary');
    assert.equal(definition(source, source.indexOf('found.Text')).offset, source.indexOf('found)'));
    assert.equal(definition(source, source.indexOf('found.Text') + 6).owner, 'Data');
});

if (process.env.CSXX_TEST_COMPILER) {
    test('record storage keeps source locations and constructor signatures across saved and dirty files', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const schema = path.join(root, 'Rows.csxx');
        const declaration = 'namespace Api;\r\npublic record struct Row<T>(T Value) {\r\n' +
            '    /* 🌎 */ public int Tag;\r\n    public readonly int Revision = 2;\r\n' +
            '    public Row(T item, int tag) : this(item) { Tag = tag; }\r\n' +
            '    public bool Equals(Row<T> other) => Tag == other.Tag;\r\n' +
            '    public override int GetHashCode() => Tag;\r\n}';
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, '');
        await fs.writeFile(schema, declaration);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
        for (const field of ['Tag', 'Count']) {
            const text = declaration.replaceAll('Tag', field);
            const docs = new Map();
            if (field === 'Count') docs.set(schema, new Snapshot(schema, text, 2, true));
            const rows = await symbols.read(file, root, compiler, docs);
            const source = 'using Api; var row = new Row<string>("hello", 3); row.';
            const init = source.slice(0, -1) + ' with { ';
            assert.deepEqual(complete(init, init.length, rows).map(entry => entry.label), ['Value', field]);
            const call = source.indexOf('"hello"');
            assert.deepEqual(signatureHelp(source, call, rows).signatures.map(s => s.label),
                ['Row<string>(string Value)', 'Row<string>()', 'Row<string>(string item, int tag)']);
            for (const [label, line] of [[field, 2], ['Revision', 3], ['Equals', 5], ['GetHashCode', 6]]) {
                const symbol = definition(source + label, source.length, rows);
                const target = await location(symbol, source + label, file, docs);
                assert.equal(target.file, schema);
                assert.deepEqual(target.range.start, { line, character: text.split('\n')[line].indexOf(label) });
            }
        }
    });

    test('generic record member navigation follows saved and unsaved sibling files', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const schema = path.join(root, 'Rows.csxx');
        const source = 'using Api; var row = new Row<string>("hello"); row.';
        const declaration = 'namespace Api;\r\npublic readonly record struct Row<T>(T Value) {\r\n' +
            '    /* 🌎 */ public T Echo => this.Value;\r\n' +
            '    public T Read() => this.Value;\r\n' +
            '    public override string ToString() => "row";\r\n}';
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, '');
        await fs.writeFile(schema, declaration);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
        for (const name of ['Echo', 'Mirror']) {
            const text = declaration.replace('Echo', name);
            const docs = new Map();
            if (name === 'Mirror') docs.set(schema, new Snapshot(schema, text, 2, true));
            const rows = await symbols.read(file, root, compiler, docs);
            const fields = complete(source, source.length, rows).map(entry => entry.label);
            assert.deepEqual(fields.sort(), ['Deconstruct', 'Equals', 'GetHashCode', 'Read', 'ToString', 'Value', name].sort());
            assert.equal(hover(source + name, source.length, rows), 'string Api.Row.' + name);
            const call = source + 'Read(';
            assert.equal(signatureHelp(call, call.length, rows).signatures[0].label, 'string Read()');
            for (const [label, line, token] of [[name, 2, name], ['Read', 3, 'Read'],
                ['ToString', 4, 'ToString'], ['Equals', 1, 'Row']]) {
                const symbol = definition(source + label, source.length, rows);
                const target = await location(symbol, source + label, file, docs);
                assert.equal(target.file, schema);
                assert.deepEqual(target.range.start, { line, character: text.split('\n')[line].indexOf(token) });
                assert.equal(target.range.end.character, target.range.start.character + token.length);
            }
        }
    });

    test('saved and unsaved positional records expose the same source names across files', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const schema = path.join(root, 'Ticket.csxx');
        const source = 'using Api; var ticket = new Ticket(1, null); ticket.';
        const declaration = 'namespace Api;\r\npublic record Ticket(int Id, /* 🌎 */ string? Title);';
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, '');
        await fs.writeFile(schema, declaration);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
        const saved = await symbols.read(file, root, compiler);
        const draft = new Snapshot(schema, declaration.replace('Title', 'Subject'), 2, true);
        const documents = new Map([[schema, draft]]);
        const edited = await symbols.read(file, root, compiler, documents);
        for (const [rows, name] of [[saved, 'Title'], [edited, 'Subject']]) {
            assert.deepEqual(complete(source, source.length, rows).map(entry => entry.label),
                ['Id', name, 'Equals', 'GetHashCode', 'ToString', 'Deconstruct']);
            const match = source.slice(0, -1) + ' is { ';
            assert.deepEqual(complete(match, match.length, rows).map(entry => entry.label), ['Id', name]);
            const member = definition(match + name, match.length, rows);
            assert.equal(member.file, schema);
            assert.equal(member.name, name);
            const call = 'using Api; new Ticket(';
            assert.equal(signatureHelp(call, call.length, rows).signatures[0].label, 'Ticket(int Id, string? ' + name + ')');
            const unpack = source + 'Deconstruct(out var number, ';
            const method = definition(unpack, source.length, rows);
            assert.equal(method.access, 'public');
            assert.ok(method.instance && method.public);
            assert.deepEqual(method.params, [{ type: 'out int', name: 'Id' }, { type: 'out string?', name }]);
            assert.equal(signatureHelp(unpack, unpack.length, rows).signatures[0].label,
                'void Deconstruct(out int Id, out string? ' + name + ')');
            const record = await location(method, source, file, documents);
            assert.equal(record.file, schema);
            assert.deepEqual(record.range.start, { line: 1, character: declaration.split('\n')[1].indexOf('Ticket') });
            assert.equal(record.range.end.character, record.range.start.character + 'Ticket'.length);
            const local = source.slice(0, -1) + '; var (n, text) = ticket; text';
            assert.equal(hover(local, local.length, rows), 'string? text');
            const json = 'using System.Text.Json; ' + source.slice(0, -1) + '; JsonSerializer.';
            const write = json + 'Serialize(ticket)';
            assert.equal(hover(write, json.length, rows), 'string Serialize(Ticket value)');
            const contract = await location(definition(write, json.length, rows), write, file, documents);
            assert.deepEqual(contract, record);
            const read = json + 'Deserialize<Ticket>(text).' + name;
            assert.equal(hover(read, read.length, rows), 'string? Api.Ticket.' + name);
            const symbol = definition(source + name, source.length, rows);
            assert.equal(symbol.setter, 'init');
            const target = await location(symbol, source, file, documents);
            assert.equal(target.file, schema);
            assert.deepEqual(target.range.start, { line: 1, character: declaration.split('\n')[1].indexOf('Title') });
            const copy = source.slice(0, -1) + ' with { Id = 2, ';
            assert.deepEqual(complete(copy, copy.length, rows).map(entry => entry.label), [name]);
        }
        const unsupported = new Snapshot(schema, declaration.replace('int Id', 'byte Id'), 3, true);
        const changed = await symbols.read(file, root, compiler, new Map([[schema, unsupported]]));
        const target = 'using Api; using System.Text.Json; JsonSerializer.Deserialize<Tick';
        assert.deepEqual(complete(target, target.length, changed), []);
        assert.deepEqual(complete(target, target.length, saved).map(e => e.label), ['Ticket']);
    });

    test('saved and edited record structs keep both constructors and navigate to positional names', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const schema = path.join(root, 'Rows.csxx');
        const source = 'namespace Api;\r\npublic record struct Row(int Id, /* 🌎 */ string? Label);\r\n' +
            'public readonly record struct Key(int Id, /* 🌎 */ string? Label);';
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk" />');
        await fs.writeFile(file, '');
        await fs.writeFile(schema, source);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
        const draft = new Snapshot(schema, source.replaceAll('Label', 'Text'), 2, true);
        for (const [field, docs] of [['Label', new Map()], ['Text', new Map([[schema, draft]])]]) {
            const rows = await symbols.read(file, root, compiler, docs);
            for (const [name, line, setter] of [['Row', 1, 'public'], ['Key', 2, 'init']]) {
                const call = 'using Api; new ' + name + '(1, ';
                const hints = signatureHelp(call, call.length, rows);
                assert.equal(hints.signatures.length, 2);
                assert.equal(hints.signatures[hints.activeSignature].label, name + '(int Id, string? ' + field + ')');
                assert.ok(hints.signatures.some(s => s.label === name + '()'));
                const prefix = 'using Api; var item = new ' + name + '(); ';
                assert.equal(hover(prefix, prefix.indexOf(name), rows), name + '()');
                const copy = prefix + 'item with { Id = 2, ';
                assert.deepEqual(complete(copy, copy.length, rows).map(e => e.label), [field]);
                const local = prefix + 'var items = new[] { item }; foreach (var (_, text) in items) { text';
                assert.equal(hover(local, local.length, rows), 'string? text');
                const member = prefix + 'item.';
                const decl = source.split('\n')[line];
                for (const [label, token] of [[field, 'Label'], ['Deconstruct', name]]) {
                    const symbol = definition(member + label, member.length, rows);
                    if (label === field) assert.equal(symbol.setter, setter);
                    const target = await location(symbol, member, file, docs);
                    assert.equal(target.file, schema);
                    assert.deepEqual(target.range.start, { line, character: decl.indexOf(token) });
                }
            }
        }
    });

    test('compiler symbols and unsaved siblings agree on required fields and properties', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const schema = path.join(root, 'Entry.csxx');
        const declaration = 'namespace Api; public class Entry { public required int Id; ' +
            'public required string? Text { get; set; } }';
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, '');
        await fs.writeFile(schema, declaration);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
        const saved = await symbols.read(file, root, compiler);
        const draft = new Snapshot(schema, declaration.replace('Text', 'Message'), 2, true);
        const edited = await symbols.read(file, root, compiler, new Map([[schema, draft]]));
        for (const [rows, name] of [[saved, 'Text'], [edited, 'Message']]) {
            assert.deepEqual(rows.filter(row => row.required).map(row => row.name), ['Id', name]);
            const init = 'using Api; new Entry { Id = 1, ';
            assert.deepEqual(complete(init, init.length, rows).map(entry => entry.label), [name]);
            const member = 'using Api; Entry e; e.' + name;
            assert.equal(hover(member, member.length, rows), 'required string? Api.Entry.' + name);
        }
    });

    test('compiler symbols preserve an imported exception base across files', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const projectFile = path.join(root, 'App.csxxproj');
        const source = 'using Demo; try { throw new LoadError(); } catch (LoadError ex) { System.Console.WriteLine(ex.Message); }';
        await fs.writeFile(projectFile, '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, source);
        await fs.writeFile(path.join(root, 'Errors.csxx'),
            'using System.IO; namespace Demo; public class LoadError : IOException { public LoadError() : base("load") {} }');
        const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
        const execute = require('node:util').promisify(require('node:child_process').execFile);
        await execute(compiler, ['check', projectFile]);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const rows = await symbols.read(file, root, compiler);
        const offset = source.indexOf('Message');
        assert.equal(hover(source, offset, rows), 'string System.Exception.Message');
        assert.equal(path.basename(definition(source, offset, rows).file), 'System.txt');
        assert.deepEqual(complete(source, source.indexOf('LoadError ex') + 4, rows).map(e => e.label), ['LoadError']);
    });

    test('saved enum and delegate declarations travel through csxx symbols', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const schema = path.join(root, 'Contract.csxx');
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, '');
        await fs.writeFile(schema, 'namespace Api;\npublic enum Stage { Draft, Published }\npublic delegate string Render(Stage input);');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const project = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        const source = 'using Api; Render fn; Stage.Published';
        const stage = definition(source, source.length, project);
        assert.equal(path.basename(stage.file), 'Contract.csxx');
        assert.deepEqual((await location(stage, source, file)).range.start, { line: 1, character: 27 });
        const call = 'using Api; Render fn; fn(';
        assert.equal(signatureHelp(call, call.length, project).signatures[0].label, 'string fn(Stage input)');
    });

    test('compiler symbols retain async return types and resolve JSON from another file', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const worker = path.join(root, 'Worker.csxx');
        const source = [
            'using Demo;',
            'using System.Threading.Tasks;',
            'var pending = Worker.Load(1);',
            'var first = await pending;',
            'var second = await Task.Run(Worker.Read);',
            'System.Console.WriteLine(first[0].GetInt32() + second[0].GetInt32());',
            ''
        ].join('\n');
        const implementation = [
            'using System.Text.Json;',
            'using System.Threading.Tasks;',
            'namespace Demo;',
            'public static class Worker {',
            '    public static JsonElement Read() => JsonElement.Parse("[7]");',
            '    public static async Task<JsonElement> Load(int ms) { await Task.Delay(ms); return Read(); }',
            '}'
        ].join('\n');
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, source);
        await fs.writeFile(worker, implementation);
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const rows = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        const load = definition(source, source.indexOf('Load'), rows);
        assert.equal(load?.async, true);
        assert.equal(load.type, 'Task<JsonElement>');
        const hints = signatureHelp(source, source.indexOf('Load(') + 5, rows);
        assert.equal(hints.signatures[0].label, 'async Task<JsonElement> Load(int ms)');
        const read = definition(source, source.indexOf('Read'), rows);
        const target = await location(read, source, file);
        assert.equal(path.basename(target.file), 'Worker.csxx');
        assert.equal(target.range.start.line, 4);
        for (const variable of ['first', 'second']) {
            const start = source.indexOf(variable + '[0].') + variable.length + 4;
            const getter = definition(source, start, rows);
            assert.equal(path.basename(getter.file), 'Json.txt');
            assert.equal(getter.name, 'GetInt32');
            assert.ok(complete(source, start, rows).some(item => item.label === 'GetInt32'));
        }
    });

    test('compiler symbols resolve a memory owner returned by a different project file', async t => {
        const root = await workspace(t);
        const file = path.join(root, 'Program.csxx');
        const source = 'using Demo; using var owner = Factory.Create(); owner.Memory.Span.Fill(42);';
        await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
        await fs.writeFile(file, source);
        await fs.writeFile(path.join(root, 'Factory.csxx'), [
            'using System.Buffers;',
            'namespace Demo;',
            'public static class Factory {',
            '    public static IMemoryOwner<byte> Create() => MemoryPool<byte>.Shared.Rent(2);',
            '}'
        ].join('\n'));
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const rows = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        assert.equal(path.basename(definition(source, source.indexOf('Create'), rows).file), 'Factory.csxx');
        assert.equal(path.basename(definition(source, source.indexOf('Memory'), rows).file), 'Buffers.txt');
        assert.equal(hover(source, source.indexOf('Fill'), rows), 'void Fill(byte value)');
    });

    test('AsyncCopy resolves async transfers on resources returned by local factories', async t => {
        const root = path.resolve(__dirname, '../../../examples/AsyncCopy');
        const file = path.join(root, 'Program.csxx');
        const source = await fs.readFile(file, 'utf8');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const project = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        for (const [call, result] of [
            ['input.ReadAsync', 'Task<int>'], ['output.WriteAsync', 'Task'],
            ['output.FlushAsync', 'Task'], ['output.ReadAsync', 'Task<int>']
        ]) {
            const start = source.indexOf(call);
            assert.ok(start >= 0, call);
            const offset = start + call.indexOf('.') + 1;
            const method = definition(source, offset, project);
            assert.equal(path.basename(method.file), 'IO.txt');
            assert.equal(method.type, result);
            assert.equal(method.name, call.split('.')[1]);
            assert.ok(complete(source, offset, project).some(entry => entry.label === method.name));
        }
    });

    test('Taskbook resolves text operations and follows entries across source files', async t => {
        const root = path.resolve(__dirname, '../../../examples/Taskbook');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        for (const [filename, calls] of [
            ['Program.csxx', [['string.Join', 'System.txt'], ['Commands.Run', 'Commands.csxx']]],
            ['Journal.csxx', [['lines[i].Split', 'System.txt'], ['int.TryParse', 'System.txt'], ['tasks.Apply', 'Book.csxx']]],
            ['Commands.csxx', [
                ['item.Title.Contains', 'System.txt'], ['item.Display', 'Book.csxx'],
                ['client.Post', 'Http.txt'], ['response.EnsureSuccessStatusCode', 'Http.txt']
            ]]
        ]) {
            const file = path.join(root, filename);
            const source = await fs.readFile(file, 'utf8');
            const rows = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
            for (const [call, destination] of calls) {
                const offset = source.indexOf(call);
                assert.ok(offset >= 0, call);
                const start = offset + call.lastIndexOf('.') + 1;
                const method = definition(source, start, rows);
                assert.equal(method?.name, call.split('.').at(-1), call);
                assert.equal(path.basename(method.file), destination, call);
                const hints = signatureHelp(source, offset + call.length + 1, rows);
                assert.equal(hints.signatures[0].parameters.length, method.params.length, call);
            }
        }
    });

    test('Payments follows out variables, inherited calls and exceptions across files', async t => {
        const root = path.resolve(__dirname, '../../../examples/Payments');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        for (const filename of ['Program.csxx', 'Methods.csxx']) {
            const file = path.join(root, filename);
            const source = await fs.readFile(file, 'utf8');
            const project = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
            const main = filename === 'Program.csxx';
            const charge = main ? 'method.Charge' : 'wallet.Charge';
            const describe = main ? 'method.Describe' : 'base.Describe';
            for (const [word, owner, detail, destination] of [
                [charge, 'PaymentMethod', 'void Charge(int amount, ref int collected, out int fee)', 'Methods.csxx'],
                [describe, 'PaymentMethod', 'virtual string Describe()', 'Methods.csxx'],
                ['ex.Message', 'Exception', 'string', 'System.txt']
            ]) {
                const [receiver, name] = word.split('.');
                const cursor = source.indexOf(word) + receiver.length + 1;
                const entry = complete(source, cursor, project).find(e => e.label === name);
                assert.equal(entry?.detail, detail, word);
                const symbol = definition(source, cursor, project);
                assert.equal(symbol.owner, owner);
                const target = await location(symbol, source, file);
                assert.equal(path.basename(target.file), destination);
                const text = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
                assert.equal(text.slice(target.range.start.character, target.range.end.character), name);
            }
            const hints = signatureHelp(source, source.indexOf(')', source.indexOf(charge)), project);
            assert.equal(hints.activeParameter, 2);
            assert.equal(hints.signatures[0].parameters[2].label, 'out int fee');
            if (main) {
                const lookup = signatureHelp(source, source.indexOf('out var method'), project);
                assert.equal(lookup.signatures[0].parameters[1].label, 'out PaymentMethod value');
                const fresh = source + '\nnew Wallet(10).Describe';
                assert.equal(definition(fresh, fresh.length, project).dispatch, 'override');
            } else {
                const init = definition(source, source.indexOf('base("Wallet"'), project);
                assert.equal(init.kind, 'constructor');
                assert.equal(init.owner, 'PaymentMethod');
            }
        }
    });

    test('Collections resolves both Report.Print overloads locally and from compiler symbols', async t => {
        const root = path.resolve(__dirname, '../../../examples/Collections');
        const file = path.join(root, 'Program.csxx');
        const source = await fs.readFile(file, 'utf8');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        // An unsaved sibling sees Report through the compiler. Program.csxx
        // itself sees the same methods through its in-memory declarations.
        const sibling = path.join(root, 'Preview.csxx');
        const rows = await symbols.read(sibling, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        assert.equal(rows.filter(row => row.owner === 'Report' && row.name === 'Print').length, 2);
        const preview = source.slice(0, source.indexOf('static class Report'));
        for (const [text, active, project] of [[source, file, []], [preview, sibling, rows]]) {
            for (const [call, signature] of [
                ['Report.Print(name, counts[name])', 'void Print(string name, int count)'],
                ['Report.Print(orders.Count)', 'void Print(int total)']
            ]) {
                const start = text.indexOf(call);
                assert.ok(start >= 0);
                const hints = signatureHelp(text, start + call.length - 1, project);
                assert.equal(hints.signatures.length, 2);
                assert.equal(hints.signatures[hints.activeSignature].label, signature);
                const method = definition(text, start + 'Report.'.length, project);
                const target = await location(method, text, active);
                assert.equal(path.basename(target.file), 'Program.csxx');
                assert.ok(source.split('\n')[target.range.start.line].includes(signature));
            }
            const tryAdd = text.indexOf('counts.TryAdd') + 'counts.'.length;
            assert.equal(definition(text, tryAdd, project).owner, 'Dictionary');
        }
    });

    test('compiler symbols resolve methods and generic fields in the Catalog project reference', async t => {
        const root = path.resolve(__dirname, '../../../examples/Catalog');
        const file = path.join(root, 'Program.csxx');
        const source = await fs.readFile(file, 'utf8');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const rows = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        for (const [word, type] of [['item.Key', 'string'], ['item.Value', 'int'], ['Entries.Create', 'Entry<']]) {
            const offset = source.indexOf(word) + word.indexOf('.') + 1;
            const label = word.split('.')[1];
            const candidate = complete(source, offset, rows).find(entry => entry.label === label);
            assert.ok(candidate?.detail.startsWith(type), word);
            const result = await location(definition(source, offset, rows), source, file);
            assert.equal(path.basename(result.file), 'Entry.csxx');
            const { start, end } = result.range;
            const declaration = (await fs.readFile(result.file, 'utf8')).split('\n')[start.line];
            assert.equal(declaration.slice(start.character, end.character), label);
        }
    });

    test('compiler symbols navigate the Objects project into Store', async t => {
        const root = path.resolve(__dirname, '../../../examples/Objects');
        const file = path.join(root, 'Program.csxx');
        const source = await fs.readFile(file, 'utf8');
        const symbols = new ProjectSymbols();
        t.after(() => symbols.dispose());
        const rows = await symbols.read(file, root, path.resolve(process.env.CSXX_TEST_COMPILER));
        for (const [word, kind, detail] of [
            ['new Counter', 'Constructor', 'Counter(string name, int start)'],
            ['new Box', 'Constructor', 'Box<T>(T value)'],
            ['counter.Add', 'Method', 'void Add(int amount)'],
            ['box.Value', 'Property', 'Counter'],
            ['box.Value.Describe', 'Method', 'string Describe()'],
            ['box.Read', 'Method', 'Counter Read()'],
            ['box.Read().Add', 'Method', 'void Add(int amount)'],
            ['IDescription', 'Interface', 'Demo.Store.IDescription'],
            ['line.Describe', 'Method', 'string Describe()']
        ]) {
            const label = word.split(/[. ]/).at(-1);
            const offset = source.indexOf(word) + word.length - label.length;
            const entry = complete(source, offset, rows).find(item => item.label === label);
            assert.deepEqual(entry, { label, kind, detail }, word);
            const symbol = definition(source, offset, rows);
            assert.equal(symbol.kind, kind.toLowerCase());
            if (word === 'line.Describe') assert.equal(symbol.owner, 'IDescription');
            if (word === 'box.Value.Describe') assert.equal(symbol.owner, 'Counter');
            const target = await location(symbol, source, file);
            assert.equal(path.basename(target.file), 'Counter.csxx');
            const declaration = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
            assert.equal(declaration.slice(target.range.start.character, target.range.end.character), label);
        }
    });
}

async function workspace(t) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'csxx editor '));
    t.after(() => fs.rm(dir, { recursive: true, force: true }));
    return dir;
}

test('project discovery stops at the workspace boundary and handles ambiguity', async t => {
    const root = await workspace(t);
    const dir = path.join(root, 'src');
    const file = path.join(dir, 'Program.csxx');
    const project = path.join(root, 'App.csxxproj');
    await fs.mkdir(dir);
    await fs.writeFile(project, '');
    assert.equal(await targetFor(file, dir), file);
    assert.equal(await targetFor(file, dir + path.sep), file);
    assert.equal(await targetFor(file, root), project);
    await fs.writeFile(path.join(root, 'Other.csxxproj'), '');
    await assert.rejects(targetFor(file, root), /Multiple projects/);
    assert.equal(await targetFor(project, root), project);
});

test('extension restricts execution to trusted workspaces and forwards arguments literally', async t => {
    const root = await workspace(t);
    const fileName = path.join(root, 'Program.csxx');
    const doc = { uri: { scheme: 'file' }, fileName, version: 1, isDirty: false, getText: () => '' };
    const tasks = [];
    const commands = new Map();
    let completions, definitions, hovers, signatures;
    const noop = () => {};
    const config = {
        compilerPath: '${workspaceFolder}/.tools/csxx',
        checkOnSave: true,
        runArguments: ['hello world', '$HOME', '--flag']
    };
    const workspaceApi = {
        isTrusted: false,
        textDocuments: [doc],
        getWorkspaceFolder: () => ({ uri: { fsPath: root } }),
        getConfiguration: () => ({ get: key => config[key] }),
        createFileSystemWatcher: () => ({ onDidCreate: noop, onDidChange: noop, onDidDelete: noop }),
        onDidChangeWorkspaceFolders: noop, onDidChangeTextDocument: noop, onDidRenameFiles: noop,
        onDidOpenTextDocument: noop, onDidSaveTextDocument: noop, onDidCloseTextDocument: noop,
        onDidGrantWorkspaceTrust: noop, onDidChangeConfiguration: noop
    };
    activate({ subscriptions: [] }, {
        workspace: workspaceApi,
        window: { activeTextEditor: { document: doc }, showErrorMessage: assert.fail },
        languages: {
            createDiagnosticCollection: () => ({ clear: noop }),
            registerCompletionItemProvider: (_, provider) => { completions = provider; },
            registerDefinitionProvider: (_, provider) => { definitions = provider; },
            registerHoverProvider: (_, provider) => { hovers = provider; },
            registerSignatureHelpProvider: (_, provider) => { signatures = provider; }
        },
        CompletionItemKind: { Variable: 6 },
        CompletionItem: class { constructor(label) { this.label = label; } },
        MarkdownString: class { appendText(value) { this.value = value; return this; } },
        Hover: class { constructor(contents) { this.contents = contents; } },
        SignatureHelp: class {},
        SignatureInformation: class { constructor(label) { this.label = label; } },
        ParameterInformation: class { constructor(label) { this.label = label; } },
        Uri: { file: value => value },
        Range: class { constructor(line, character) { Object.assign(this, { line, character }); } },
        Location: class { constructor(uri, range) { Object.assign(this, { uri, range }); } },
        commands: { registerCommand: (id, run) => commands.set(id, run) },
        tasks: { executeTask: task => tasks.push(task) },
        ProcessExecution: class {
            constructor(command, args, options) { Object.assign(this, { command, args, options }); }
        },
        Task: class {
            constructor(type, folder, name, source, execution) { this.execution = execution; }
        }
    });
    await commands.get('csharpx.run')();
    assert.equal(tasks.length, 0);
    const local = 'int count = 4; Console.WriteLine(count';
    doc.version++;
    doc.getText = () => local;
    doc.offsetAt = () => local.length;
    const compiler = config.compilerPath;
    config.compilerPath = process.execPath;
    await fs.writeFile(path.join(root, 'symbols'), 'require("node:fs").writeFileSync("called", "1")');
    assert.equal((await completions.provideCompletionItems(doc))[0].label, 'count');
    assert.equal(await completions.provideCompletionItems(doc, {}, { isCancellationRequested: true }), undefined);
    const stale = completions.provideCompletionItems(doc);
    ++doc.version;
    assert.equal(await stale, undefined);
    assert.equal((await definitions.provideDefinition(doc)).range.character, 4);
    const caught = 'try {} catch (System.IO.FileNotFoundException ex) { ex.Message';
    const hint = await hovers.provideHover({ ...doc, version: 4, getText: () => caught, offsetAt: () => caught.length });
    assert.equal(hint.contents.value, 'string System.Exception.Message');
    const constructor = 'using System.Collections.Generic; new List<int>(10';
    const hints = await signatures.provideSignatureHelp({ ...doc, version: 5, getText: () => constructor, offsetAt: () => constructor.length });
    assert.equal(hints.activeSignature, 1);
    assert.equal(hints.signatures[1].parameters[0].label, 'int capacity');
    workspaceApi.isTrusted = true;
    config.checkOnSave = false;
    assert.equal((await definitions.provideDefinition(doc)).uri, fileName);
    await assert.rejects(fs.access(path.join(root, 'called')), { code: 'ENOENT' });
    config.compilerPath = compiler;
    await commands.get('csharpx.run')();
    await commands.get('csharpx.check')();
    assert.equal(tasks[0].execution.command, root + '/.tools/csxx');
    assert.equal(tasks[0].execution.options.cwd, root);
    assert.deepEqual(tasks[0].execution.args, ['run', fileName, '--', ...config.runArguments]);
    assert.deepEqual(tasks[1].execution.args, ['check', fileName]);
});

test('stdio LSP handles UTF-8 frames, diagnostics, completions, save and shutdown', { timeout: 15000 }, async t => {
    const root = await workspace(t);
    const file = path.join(root, 'Program.csxx');
    const uri = pathToFileURL(file).href;
    const text = '/*🚀*/ int broken = ;';
    await fs.writeFile(file, text);
    await fs.writeFile(path.join(root, 'App.csxxproj'),
        '<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/Lib.csxxproj"/></ItemGroup></Project>');
    const library = path.join(root, 'Lib');
    const referenced = path.join(library, 'Box.csxx');
    const declaration = '/*🚀*/ public T Value;';
    await fs.mkdir(library);
    await fs.writeFile(path.join(library, 'Lib.csxxproj'), '<Project Sdk="CSharpX.Sdk"/>');
    await fs.writeFile(referenced, [
        'namespace Demo.Lib;', 'struct Box<T> {', declaration, '}',
        'class Widget {', '    public Widget() {}', '    public int Count { get; set; }', '}',
        'interface ICounter {', '    int Get();', '}'
    ].join('\r\n'));
    await fs.writeFile(path.join(root, 'symbols'), String.raw`
        const path = require('node:path');
        if (path.basename(process.argv[2]) !== 'App.csxxproj') process.exit(2);
        const base = { file: path.join(path.dirname(process.argv[2]), 'Lib', 'Box.csxx'), namespace: 'Demo.Lib',
            public: true, params: [], typeParams: [] };
        console.log(JSON.stringify([
            { ...base, kind: 'struct', name: 'Box', owner: '', type: 'Box', typeParams: ['T'], line: 2, column: 8 },
            { ...base, kind: 'field', name: 'Value', owner: 'Box', type: 'T', line: 3,
                column: 1 + Buffer.byteLength('/*🚀*/ public T ') },
            { ...base, kind: 'class', name: 'Widget', owner: '', type: '', line: 5, column: 7 },
            { ...base, kind: 'constructor', name: 'Widget', owner: 'Widget', type: 'void', line: 6, column: 12 },
            { ...base, kind: 'property', name: 'Count', owner: 'Widget', type: 'int', instance: true, line: 7, column: 16 },
            { ...base, kind: 'interface', name: 'ICounter', owner: '', type: '', line: 9, column: 11 },
            { ...base, kind: 'method', name: 'Get', owner: 'ICounter', type: 'int', instance: true, line: 10, column: 9 }
        ]));
    `);

    // A portable fake compiler: node check <absolute path to manifest>.
    // Only the named script is executed. This test needs no installed compiler.
    await fs.writeFile(path.join(root, 'check'), String.raw`
        const path = require('node:path');
        const file = path.join(path.dirname(process.argv[2]), 'Program.csxx');
        if (path.basename(process.argv[2]) !== 'App.csxxproj') process.exit(2);
        if (require('node:fs').readFileSync(file, 'utf8').includes('broken')) {
            console.error('csxx: ' + file + ':1:11: error CSXX1001: invalid syntax');
            process.exit(1);
        }
    `);
    const server = spawn(process.execPath, [path.resolve(__dirname, '../server.js')], {
        stdio: ['pipe', 'pipe', 'inherit']
    });
    t.after(() => server.kill());
    const output = responses(server.stdout);
    async function receive() {
        const { value } = await output.next();
        assert.equal(value.jsonrpc, '2.0');
        return value;
    }

    const init = frame(1, 'initialize', {
        rootUri: pathToFileURL(root).href,
        initializationOptions: { compilerPath: process.execPath }
    });
    server.stdin.write(init.subarray(0, 9));
    server.stdin.write(init.subarray(9));
    const ready = await receive();
    assert.equal(ready.id, 1);
    assert.deepEqual(ready.result.capabilities.completionProvider.triggerCharacters, ['.']);
    assert.equal(ready.result.capabilities.definitionProvider, true);
    assert.equal(ready.result.capabilities.hoverProvider, true);
    assert.deepEqual(ready.result.capabilities.signatureHelpProvider.triggerCharacters, ['(', ',', '[']);
    server.stdin.write(Buffer.concat([
        frame(undefined, 'initialized', {}),
        frame(undefined, 'textDocument/didOpen', { textDocument: { uri, version: 1, languageId: 'csharpx', text } })
    ]));
    const report = await receive();
    assert.equal(report.method, 'textDocument/publishDiagnostics');
    assert.equal(report.params.uri, uri);
    assert.equal(report.params.version, 1);
    const [issue] = report.params.diagnostics;
    assert.equal(issue.code, 'CSXX1001');
    assert.equal(issue.range.start.character, text.indexOf('broken'));

    const changed = '/*🚀*/ string title = "Test";\r\nConsole.WriteLine(tit';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 2 }, contentChanges: [{ text: changed }] }),
        frame(2, 'textDocument/completion', { textDocument: { uri }, position: { line: 1, character: 21 } })
    ]));
    assert.deepEqual((await receive()).params, { uri, version: 2, diagnostics: [] });
    const suggestions = await receive();
    assert.equal(suggestions.id, 2);
    assert.deepEqual(suggestions.result, [{ label: 'title', kind: 6, detail: 'string' }]);

    const usage = 'using Demo.Lib;\nBox<int> b = new Box<int>();\nb.Value';
    const request = { textDocument: { uri }, position: { line: 2, character: 3 } };
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 3 }, contentChanges: [{ text: usage }] }),
        frame(10, 'textDocument/completion', request)
    ]));
    assert.deepEqual((await receive()).result, [{ label: 'Value', kind: 5, detail: 'int' }]);
    server.stdin.write(frame(11, 'textDocument/definition', request));
    const target = (await receive()).result;
    assert.equal(target.uri, pathToFileURL(referenced).href);
    assert.deepEqual(target.range.start, { line: 2, character: declaration.indexOf('Value') });
    assert.equal(target.range.end.character, declaration.indexOf('Value') + 5);

    const object = 'using Demo.Lib;\nvar w = new Widget();\nw.Count';
    const ctor = { textDocument: { uri }, position: { line: 1, character: 14 } };
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 4 }, contentChanges: [{ text: object }] }),
        frame(12, 'textDocument/completion', ctor)
    ]));
    assert.deepEqual((await receive()).result, [{ label: 'Widget', kind: 4, detail: 'Widget()' }]);
    server.stdin.write(frame(13, 'textDocument/definition', ctor));
    assert.deepEqual((await receive()).result.range.start, { line: 5, character: 11 });
    server.stdin.write(frame(14, 'textDocument/completion', request));
    assert.deepEqual((await receive()).result, [{ label: 'Count', kind: 10, detail: 'int' }]);
    server.stdin.write(frame(15, 'textDocument/definition', request));
    assert.deepEqual((await receive()).result.range.start, { line: 6, character: 15 });

    const contract = 'using Demo.Lib;\nICounter c = null;\nc.Get();';
    const annotation = { textDocument: { uri }, position: { line: 1, character: 3 } };
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 5 }, contentChanges: [{ text: contract }] }),
        frame(16, 'textDocument/completion', annotation)
    ]));
    assert.deepEqual((await receive()).result, [{ label: 'ICounter', kind: 8, detail: 'Demo.Lib.ICounter' }]);
    server.stdin.write(frame(17, 'textDocument/definition', request));
    assert.deepEqual((await receive()).result.range.start, { line: 9, character: 8 });

    const insertion = 'items.Insert(0, ';
    const collection = 'using System.Collections.Generic;\nvar items = new List<string>();\n' + insertion;
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 6 }, contentChanges: [{ text: collection }] }),
        frame(18, 'textDocument/signatureHelp', { textDocument: { uri }, position: { line: 2, character: insertion.length } })
    ]));
    const hints = (await receive()).result;
    assert.equal(hints.activeParameter, 1);
    assert.equal(hints.signatures[0].label, 'void Insert(int index, string item)');
    server.stdin.write(frame(19, 'textDocument/definition', { textDocument: { uri }, position: { line: 2, character: 8 } }));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Collections.txt')).href);

    const substring = 'var fields = "🚀,123".Split(","); fields[1].Trim().Substring(0, ';
    const at = character => ({ textDocument: { uri }, position: { line: 0, character } });
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 7 }, contentChanges: [{ text: substring }] }),
        frame(20, 'textDocument/completion', at(substring.indexOf('Substring') + 2))
    ]));
    assert.deepEqual((await receive()).result, [{ label: 'Substring', kind: 2, detail: 'string Substring(int startIndex)' }]);
    server.stdin.write(frame(21, 'textDocument/signatureHelp', at(substring.length)));
    const overload = (await receive()).result;
    assert.equal(overload.activeSignature, 1);
    assert.equal(overload.activeParameter, 1);
    server.stdin.write(frame(22, 'textDocument/definition', at(substring.indexOf('Trim'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../System.txt')).href);

    const http = 'using System.Net.Http; var client = new HttpClient(); client.Post(url, ';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 8 }, contentChanges: [{ text: http }] }),
        frame(23, 'textDocument/signatureHelp', at(http.length))
    ]));
    const post = (await receive()).result;
    assert.equal(post.activeParameter, 1);
    assert.equal(post.signatures[0].parameters[1].label, 'StringContent content');
    server.stdin.write(frame(24, 'textDocument/definition', at(http.indexOf('Post'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Http.txt')).href);

    const tasks = workers.replace(/\n/g, ' ') + 'var item = await Task.Run(Worker.Read); item.GetProp';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 9 }, contentChanges: [{ text: tasks }] }),
        frame(25, 'textDocument/completion', at(tasks.length))
    ]));
    assert.deepEqual((await receive()).result.map(item => item.label), ['GetProperty', 'GetPropertyNames']);
    server.stdin.write(frame(26, 'textDocument/definition', at(tasks.indexOf('Run('))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Tasks.txt')).href);
    server.stdin.write(frame(27, 'textDocument/definition', at(tasks.indexOf('Parse('))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Json.txt')).href);
    server.stdin.write(frame(28, 'textDocument/signatureHelp', at(tasks.lastIndexOf('Read') + 4)));
    const run = (await receive()).result;
    assert.equal(run.signatures[run.activeSignature].label, 'Task<TResult> Run<TResult>(Func<TResult> function)');

    const fault = '/*🚀*/ try {} catch (System.IO.FileNotFoundException error) { error.Message; }';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 10 }, contentChanges: [{ text: fault }] }),
        frame(29, 'textDocument/hover', at(fault.indexOf('Message')))
    ]));
    assert.deepEqual((await receive()).result, { contents: { kind: 'plaintext', value: 'string System.Exception.Message' } });
    server.stdin.write(frame(30, 'textDocument/definition', at(fault.indexOf('FileNot'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../IO.txt')).href);
    server.stdin.write(frame(31, 'textDocument/hover', at(3)));
    assert.equal((await receive()).result, null);

    const bytes = 'using System.Collections.Concurrent; var q = new ConcurrentQueue<byte>(); q.ToArray()[0].';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 11 }, contentChanges: [{ text: bytes }] }),
        frame(32, 'textDocument/completion', at(bytes.length))
    ]));
    assert.deepEqual((await receive()).result.map(item => item.label), ['ToString']);
    server.stdin.write(frame(33, 'textDocument/definition', at(bytes.indexOf('ToArray'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Concurrent.txt')).href);

    const read = 'using System.IO; await using var stream = File.OpenRead("x"); stream.ReadAsync(data, 0, 64, ';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 12 }, contentChanges: [{ text: read }] }),
        frame(34, 'textDocument/signatureHelp', at(read.length))
    ]));
    const readHints = (await receive()).result;
    assert.equal(readHints.activeParameter, 3);
    assert.equal(readHints.signatures[readHints.activeSignature].label,
        'Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken)');
    server.stdin.write(frame(35, 'textDocument/definition', at(read.indexOf('ReadAsync'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../IO.txt')).href);

    const queue = 'using System.Collections.Concurrent; using var q = new BlockingCollection<string>(2); ' +
        'q.TryTake(out var item); item.Tr';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 13 }, contentChanges: [{ text: queue }] }),
        frame(36, 'textDocument/completion', at(queue.length))
    ]));
    assert.deepEqual((await receive()).result.map(item => item.label), ['Trim', 'TrimStart', 'TrimEnd']);
    server.stdin.write(frame(37, 'textDocument/definition', at(queue.indexOf('TryTake'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Concurrent.txt')).href);

    const frameHeader = 'using System; var mask = 0xFFFF_FFFFu; ReadOnlySpan<byte> data = bytes; data.Slice(4, ';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 14 }, contentChanges: [{ text: frameHeader }] }),
        frame(38, 'textDocument/hover', at(frameHeader.indexOf('mask')))
    ]));
    assert.equal((await receive()).result.contents.value, 'uint mask');
    server.stdin.write(frame(39, 'textDocument/signatureHelp', at(frameHeader.length)));
    const slice = (await receive()).result;
    assert.equal(slice.signatures[slice.activeSignature].label, 'ReadOnlySpan<byte> Slice(int start, int length)');

    const packet = 'using System; Span<byte> work = stackalloc byte[8]; work.Slice(2).TryCopyTo(';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 15 }, contentChanges: [{ text: packet }] }),
        frame(40, 'textDocument/signatureHelp', at(packet.length))
    ]));
    const copy = (await receive()).result;
    assert.equal(copy.signatures[copy.activeSignature].label, 'bool TryCopyTo(Span<byte> destination)');
    server.stdin.write(frame(41, 'textDocument/hover', at(packet.indexOf('work'))));
    assert.equal((await receive()).result.contents.value, 'Span<byte> work');
    server.stdin.write(frame(42, 'textDocument/definition', at(packet.indexOf('TryCopyTo'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../System.txt')).href);

    const pooled = 'using System.Buffers; using var owner = MemoryPool<byte>.Shared.Rent(42); ' +
        'owner.Memory.Slice(0, 42).Span.Fi';
    server.stdin.write(Buffer.concat([
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 16 }, contentChanges: [{ text: pooled }] }),
        frame(43, 'textDocument/completion', at(pooled.length))
    ]));
    assert.deepEqual((await receive()).result.map(item => item.label), ['Fill']);
    server.stdin.write(frame(44, 'textDocument/definition', at(pooled.indexOf('Rent'))));
    assert.equal((await receive()).result.uri, pathToFileURL(path.resolve(__dirname, '../Buffers.txt')).href);

    await fs.writeFile(file, 'System.Console.WriteLine(42);');
    server.stdin.write(frame(undefined, 'textDocument/didSave', { textDocument: { uri } }));
    assert.deepEqual((await receive()).params, { uri, version: 16, diagnostics: [] });
    server.stdin.write(frame(undefined, 'textDocument/didClose', { textDocument: { uri } }));
    server.stdin.write(frame(3, 'shutdown', null));
    assert.deepEqual(await receive(), { jsonrpc: '2.0', id: 3, result: null });
    const exit = once(server, 'exit');
    server.stdin.end(frame(undefined, 'exit'));
    assert.deepEqual(await exit, [0, null]);
});
test('async listener and channel completion follow awaited and constructed types', async () => {
    const listener = 'using System.Net; var server = new HttpListener(); ';
    assert.deepEqual(labels(listener + '(await server.GetContextAsync()).Response.'),
        ['StatusCode', 'ContentType', 'KeepAlive', 'AddHeader', 'Close', 'CloseAsync']);
    const prefix = 'using System.Threading.Channels; var messages = Channel.CreateBounded<string>(4); ';
    assert.deepEqual(labels(prefix + 'Channel.'), ['CreateBounded', 'CreateUnbounded']);
    assert.deepEqual(labels(prefix + 'messages.'), ['Reader', 'Writer']);
    assert.deepEqual(labels(prefix + 'messages.Reader.'),
        ['Count', 'CanCount', 'CanPeek', 'Completion', 'TryRead', 'TryPeek', 'ReadAsync', 'WaitToReadAsync']);
    assert.deepEqual(labels(prefix + 'messages.Writer.'),
        ['TryWrite', 'WriteAsync', 'WaitToWriteAsync', 'Complete', 'TryComplete']);
    assert.deepEqual(labels(prefix + '(await messages.Reader.ReadAsync()).'), stringMembers);
    assert.deepEqual(labels(prefix + 'Channel.CreateUnbounded<string>().Reader.ReadAsync().Result.'), stringMembers);
    for (const [expr, signature] of [
        ['messages.Writer.WriteAsync("ok", token)', 'Task WriteAsync(string item, CancellationToken cancellationToken)'],
        ['messages.Reader.TryRead(out var item)', 'bool TryRead(out string item)'],
        ['messages.Reader.ReadAsync()', 'Task<string> ReadAsync()']
    ]) {
        const code = prefix + expr;
        const hints = signatureHelp(code, code.length - 1);
        assert.equal(hints.signatures[hints.activeSignature].label, signature);
        const symbol = definition(code, prefix.length + expr.lastIndexOf('.') + 1);
        const target = await location(symbol, code, 'Program.csxx');
        assert.equal(path.basename(target.file), 'Tasks.txt');
    }
});

test('SQLite member types, signatures and definition targets', async () => {
    const prefix = 'using System.Data.Sqlite; using var db = new SqliteConnection("test.db"); ';
    assert.deepEqual(labels('System.Data.Sqlite.'), ['SqliteConnection', 'SqliteException']);
    assert.deepEqual(labels(prefix + 'db.'), ['BusyTimeoutMilliseconds', 'CacheStatements', 'IsOpen', 'LastInsertRowId',
        'Open', 'Close', 'Dispose', 'Execute', 'ExecuteScalar', 'Query']);
    assert.deepEqual(labels(prefix + 'db.ExecuteScalar(sql).'), stringMembers);
    assert.deepEqual(labels(prefix + 'db.Query(sql).'), arrayMembers);
    const code = prefix + 'db.Execute(sql, values)';
    const info = signatureHelp(code, code.length - 1);
    assert.equal(info.signatures[info.activeSignature].label, 'int Execute(string sql, string[] parameters)');
    const symbol = definition(code, code.indexOf('Execute'));
    const target = await location(symbol, code, 'Program.csxx');
    assert.equal(path.basename(target.file), 'Sqlite.txt');
});

test('PostgreSQL connections, awaited queries and transactions resolve to the matching overload', async () => {
    const prefix = [
        'using System.Data.Postgres; using System.Threading;',
        'CancellationToken token = source.Token; string[] values = args;',
        'await using var db = new PostgresConnection(dsn, 8);',
        'await using var tx = await db.BeginTransactionAsync(token); '
    ].join('\n');
    assert.deepEqual(labels(prefix + 'new Postgres'), ['PostgresConnection', 'PostgresException']);
    assert.deepEqual(labels(prefix + 'await using Postgres'), ['PostgresConnection', 'PostgresTransaction']);
    assert.deepEqual(labels(prefix + 'PostgresConnection.'), ['ClearPool']);
    assert.deepEqual(labels(prefix + 'db.'), ['IsOpen', 'Open', 'OpenAsync', 'Close', 'CloseAsync', 'Dispose',
        'DisposeAsync', 'BeginTransaction', 'BeginTransactionAsync', 'Execute', 'ExecuteScalar', 'Query',
        'ExecuteAsync', 'ExecuteScalarAsync', 'QueryAsync']);
    assert.deepEqual(labels(prefix + 'db.Query(sql).'), arrayMembers);
    assert.deepEqual(labels(prefix + '(await db.QueryAsync(sql, token)).'), arrayMembers);
    assert.deepEqual(labels(prefix + '(await db.ExecuteScalarAsync(sql)).'), stringMembers);
    assert.deepEqual(labels(prefix + 'tx.'),
        ['Commit', 'Rollback', 'Dispose', 'CommitAsync', 'RollbackAsync', 'DisposeAsync']);
    assert.deepEqual(labels(prefix + 'try {} catch (PostgresException e) { e.'), ['SqlState', 'Message']);
    for (const [call, signature] of [
        ['db.OpenAsync(500)', 'Task OpenAsync(int timeout)'],
        ['db.OpenAsync(token)', 'Task OpenAsync(CancellationToken token)'],
        ['db.OpenAsync(500, token)', 'Task OpenAsync(int timeout, CancellationToken token)'],
        ['db.QueryAsync(sql, values)', 'Task<string[,]> QueryAsync(string sql, string[] parameters)'],
        ['db.QueryAsync(sql, token)', 'Task<string[,]> QueryAsync(string sql, CancellationToken token)'],
        ['db.QueryAsync(sql, values, token)', 'Task<string[,]> QueryAsync(string sql, string[] parameters, CancellationToken token)'],
        ['tx.CommitAsync(token)', 'Task CommitAsync(CancellationToken token)'],
        ['tx.RollbackAsync()', 'Task RollbackAsync()']
    ]) {
        const code = prefix + call;
        const info = signatureHelp(code, code.length - 1);
        assert.equal(info.signatures[info.activeSignature].label, signature);
        const symbol = definition(code, prefix.length + call.indexOf('.') + 1);
        const target = await location(symbol, code, 'Program.csxx');
        assert.equal(path.basename(target.file), 'Postgres.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.includes(signature), line);
    }
});

test('unsigned literal widths drive hover, definitions and overload hints without JS rounding', async () => {
    for (const word of ['checked', 'unchecked', 'uint', 'ulong']) assert.ok(labels(word).includes(word));
    const choices = ['int', 'uint', 'long', 'ulong'];
    const api = 'class A { ' + choices.map(t => 'public static void Read(' + t + ' value) {}').join(' ') + ' } ';
    for (const [literal, expected] of [
        ['2147483647', 'int'], ['2147483648', 'uint'], ['4294967296', 'long'], ['0xFFFF_FFFF', 'uint'],
        ['0b1_001U', 'uint'], ['1U', 'uint'], ['4294967296u', 'ulong'], ['4294967295L', 'long'],
        ['-0x8000_0000', 'int'], ['-2147483648u', 'long'], ['-9223372036854775808', 'long'],
        ['9223372036854775807', 'long'], ['9223372036854775808', 'ulong'],
        ['18446744073709551615', 'ulong'], ['0xffff_ffff_ffff_ffffLu', 'ulong'], ['0uL', 'ulong'],
        ['0b' + '0'.repeat(70) + '1u', 'uint'], ['checked(1u)', 'uint'], ['unchecked((ulong)-1)', 'ulong']
    ]) {
        const code = 'var x = ' + literal + '; x';
        assert.equal(hover(code, code.length), expected + ' x', literal);
        const call = api + 'A.Read(' + literal + ')';
        assert.equal(signatureHelp(call, call.length - 1).activeSignature, choices.indexOf(expected));
        assert.equal(definition(call, call.lastIndexOf('Read')).offset, api.indexOf('Read(' + expected + ' '));
    }
    for (const value of ['int.MinValue', 'byte.MaxValue', 'uint.MaxValue', 'System.UInt64.Parse("5")', '1UL']) {
        const format = value + '.ToString("X8")';
        const hint = signatureHelp(format, format.length - 1);
        assert.equal(hint.signatures[hint.activeSignature].label, 'string ToString(string format)');
        const target = await location(definition(format, format.lastIndexOf('ToString')), format, 'Program.csxx');
        assert.equal(path.basename(target.file), 'System.txt');
        assert.match((await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line],
            /string ToString\(string format\)/);
    }
    assert.deepEqual(labels('using System; class UInt64 { public static int Own; } UInt64.'), ['Own']);
    assert.deepEqual(labels('var x = 18446744073709551616; x.'), []);
});

test('worker overloads use signed and unsigned conversions independently', () => {
    const worker = 'using System.Threading.Tasks; static class W { public static ulong Run(ulong value) => value; } ';
    function result(argument) {
        return labels(worker + 'Task.Run(() => W.Run(' + argument + ')).Result.');
    }
    for (const value of ['12', '42L', '18446744073709551615UL', '1u']) {
        assert.deepEqual(result(value), ['ToString'], value);
    }
    for (const value of ['-1', '-1L', '0.5']) assert.deepEqual(result(value), [], value);
});

test('scalar spans specialize array, stack, constructor and slice signatures', () => {
    for (const type of ['bool', 'int', 'uint', 'long', 'ulong', 'float', 'double']) {
        const source = `using System; ${type}[] values; Span<${type}> work = stackalloc ${type}[4]; ` +
            `ReadOnlySpan<${type}> view = work; `;
        assert.deepEqual(labels(source + 'values.'), [...arrayMembers, 'AsSpan']);
        assert.deepEqual(labels(source + 'view.Slice(1).'), ['Length', 'IsEmpty', 'Slice', 'CopyTo', 'TryCopyTo']);
        assert.deepEqual(labels(source + 'work.'), [...labels(source + 'view.'), 'Fill', 'Clear']);
        for (const [expression, signature] of [
            ['values.AsSpan(1)', `Span<${type}> AsSpan(int start)`],
            [`new Span<${type}>(values)`, `Span<${type}>(${type}[] array)`],
            ['work.Slice(1).Fill(x)', `void Fill(${type} value)`],
            ['view.CopyTo(work)', `void CopyTo(Span<${type}> destination)`]
        ]) {
            const call = source + expression;
            const hints = signatureHelp(call, call.length - 1);
            assert.equal(hints?.signatures[hints.activeSignature].label, signature);
        }
    }
    assert.deepEqual(labels('using System; string[] text; text.AsSpan().'), []);
    assert.deepEqual(labels('using System; struct Int32 {} Int32[] custom; custom.'), arrayMembers);
});

test('ordinal search and UTF-8 parsing resolve overloads, hover and navigation', () => {
    const source = 'using System; using System.Buffers.Text; using System.Buffers.Binary; using System.IO.Hashing; byte[] bytes = [52, 50]; ' +
        'Span<byte> data = bytes.AsSpan(); ReadOnlySpan<byte> view = data; string text = "42"; ';
    assert.deepEqual(labels('System.Buffers.Text.'), ['Utf8Parser']);
    function check(expression, method, expected, file = 'System.txt') {
        const call = source + expression;
        const pos = source.length + expression.indexOf(method);
        const hints = signatureHelp(call, call.length - 1);
        assert.equal(hints?.signatures[hints.activeSignature].label, expected);
        assert.equal(hover(call, pos), expected);
        assert.equal(path.basename(definition(call, pos).file), file);
    }
    for (const method of ['StartsWith', 'EndsWith', 'IndexOf']) {
        check(`text.${method}("4")`, method, `${method === 'IndexOf' ? 'int' : 'bool'} ${method}(string value)`);
    }
    check('data.IndexOf((byte)52)', 'IndexOf', 'int IndexOf(byte value)');
    check('data.IndexOfAnyInRange((byte)0, (byte)31)', 'IndexOfAnyInRange',
        'int IndexOfAnyInRange(byte lowInclusive, byte highInclusive)');
    assert.deepEqual(labels('System.Buffers.Binary.'), ['BinaryPrimitives']);
    check('BinaryPrimitives.ReadUInt64LittleEndian(view)', 'ReadUInt64LittleEndian',
        'ulong ReadUInt64LittleEndian(ReadOnlySpan<byte> source)', 'BinaryPrimitives.txt');
    check('XxHash32.HashToUInt32(view, 17)', 'HashToUInt32',
        'uint HashToUInt32(ReadOnlySpan<byte> source, int seed)', 'XxHash32.txt');
    check('view.SequenceEqual(data)', 'SequenceEqual', 'bool SequenceEqual(ReadOnlySpan<byte> other)');
    for (const type of ['int', 'long', 'uint', 'ulong', 'byte']) {
        check(`${type}.Parse(text)`, 'Parse', `${type} Parse(string s)`);
        for (const input of ['bytes', 'view', 'data', 'data.Slice(1)', 'bytes.AsSpan()']) {
            check(`${type}.Parse(${input})`, 'Parse', `${type} Parse(ReadOnlySpan<byte> utf8Text)`);
        }
        check(`${type}.TryParse(view, out ${type} n)`, 'TryParse',
            `bool TryParse(ReadOnlySpan<byte> utf8Text, out ${type} result)`);
        check(`Utf8Parser.TryParse(view, out ${type} n, out int used)`, 'TryParse',
            `bool TryParse(ReadOnlySpan<byte> source, out ${type} value, out int bytesConsumed)`, 'Utf8Parser.txt');
    }
});

test('ReadOnlySpan<byte> retains read-only slice and index signatures across receiver chains', async () => {
    const source = 'using System; byte[] data = [1,2,3]; ReadOnlySpan<byte> bytes = data; ';
    const members = ['Length', 'IsEmpty', 'Slice', 'CopyTo', 'TryCopyTo', 'IndexOf', 'IndexOfAnyInRange', 'SequenceEqual'];
    const create = source + 'new ReadOnlySp';
    assert.equal(complete(create, create.length)[0].detail, 'ReadOnlySpan<T>()');
    assert.deepEqual(labels(source + 'ReadOnlySpan<byte>.'), ['Empty']);
    assert.deepEqual(labels(source + 'ReadOnlySpan<byte>.Empty.'), members);
    assert.deepEqual(labels(source + 'bytes.'), members);
    assert.deepEqual(labels(source + 'bytes.Slice(1).Slice(0, 1).'), members);
    assert.deepEqual(labels(source + 'new System.ReadOnlySpan<byte>(data).'), members);
    assert.deepEqual(labels(source + 'var copy = bytes.Slice(1); copy[0].'), ['ToString']);
    assert.deepEqual(labels(source + 'foreach (var b in bytes) { b.'), ['ToString']);
    assert.deepEqual(labels(source + 'ReadOnlySpan<string> other; other.'), []);
    for (const [use, signature] of [
        ['new ReadOnlySpan<byte>()', 'ReadOnlySpan<byte>()'],
        ['new ReadOnlySpan<byte>(data)', 'ReadOnlySpan<byte>(byte[] array)'],
        ['new ReadOnlySpan<byte>(data, 1, 2)', 'ReadOnlySpan<byte>(byte[] array, int start, int length)'],
        ['bytes.Slice(1)', 'ReadOnlySpan<byte> Slice(int start)'],
        ['bytes.Slice(1, 1)', 'ReadOnlySpan<byte> Slice(int start, int length)'],
        ['bytes[0]', 'byte this[int index]']
    ]) {
        const code = source + use;
        const info = signatureHelp(code, code.length - 1);
        assert.equal(info.signatures[info.activeSignature].label, signature);
    }
    const invalid = source + 'new ReadOnlySpan<string>(';
    assert.equal(signatureHelp(invalid, invalid.length), null);
    const call = source + 'bytes.Slice(0, 1)';
    const target = await location(definition(call, call.lastIndexOf('Slice')), call, 'Program.csxx');
    assert.equal(path.basename(target.file), 'System.txt');
    assert.match((await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line],
        /Slice\(int start, int length\)/);
});

test('byte spans keep mutability, copy destinations and element types across slices', async () => {
    const source = 'using System; Span<byte> work = stackalloc byte[16]; ReadOnlySpan<byte> watch = work; ';
    const read = ['Length', 'IsEmpty', 'Slice', 'CopyTo', 'TryCopyTo', 'IndexOf', 'IndexOfAnyInRange', 'SequenceEqual'];
    const write = [...read, 'Fill', 'Clear'];
    assert.deepEqual(labels('stacka'), ['stackalloc']);
    assert.deepEqual(labels(source + 'Span<byte>.'), ['Empty']);
    assert.deepEqual(labels(source + 'Span<byte>.Empty.'), write);
    assert.deepEqual(labels(source + 'work.'), write);
    assert.deepEqual(labels(source + 'work.Slice(1).Slice(0, 1).'), write);
    assert.deepEqual(labels(source + 'watch.Slice(2).'), read);
    assert.deepEqual(labels(source + 'new System.Span<byte>(data).'), write);
    assert.deepEqual(labels(source + 'var tail = work.Slice(2); tail[0].'), ['ToString']);
    assert.deepEqual(labels(source + 'foreach (var item in work) { item.'), ['ToString']);
    assert.deepEqual(labels(source + 'Span<string> other; other.'), []);
    assert.deepEqual(labels(source + 'Span<string> wrong; wrong[0].'), []);
    assert.deepEqual(labels('using System; struct Span<T> { public T Own; } Span<int> custom; custom.'), ['Own']);
    const create = source + 'new Spa';
    assert.equal(complete(create, create.length)[0].detail, 'Span<T>()');
    const invalid = source + 'new Span<string>(';
    assert.equal(signatureHelp(invalid, invalid.length), null);
    for (const [use, signature] of [
        ['new Span<byte>(data)', 'Span<byte>(byte[] array)'],
        ['new Span<byte>(data, 1, 2)', 'Span<byte>(byte[] array, int start, int length)'],
        ['work[0]', 'byte this[int index]'],
        ['work.Slice(1)', 'Span<byte> Slice(int start)'],
        ['work.Slice(0, 1)', 'Span<byte> Slice(int start, int length)'],
        ['work.Slice(1).Fill(42)', 'void Fill(byte value)'],
        ['work.Clear()', 'void Clear()'],
        ['work.CopyTo(work.Slice(1))', 'void CopyTo(Span<byte> destination)'],
        ['watch.Slice(2).TryCopyTo(work)', 'bool TryCopyTo(Span<byte> destination)']
    ]) {
        const code = source + use;
        const info = signatureHelp(code, code.length - 1);
        assert.equal(info?.signatures[info.activeSignature].label, signature, use);
    }
    const call = source + 'work.Slice(0, 1).Fill(42)';
    const pos = call.lastIndexOf('Fill');
    assert.equal(hover(call, pos), 'void Fill(byte value)');
    const target = await location(definition(call, pos), call, 'Program.csxx');
    assert.equal(path.basename(target.file), 'System.txt');
    assert.match((await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line], /void Fill\(T value\)/);
});

test('byte array AsSpan binds only with System and navigates to the selected overload', async () => {
    const source = 'using System; byte[] data = [1, 2]; ';
    assert.deepEqual(labels('byte[] data; data.'), arrayMembers);
    assert.deepEqual(labels('using System; int[] other; other.'), [...arrayMembers, 'AsSpan']);
    assert.deepEqual(labels('using System; byte[,] grid; grid.'), arrayMembers);
    assert.deepEqual(labels('using System; struct Byte {} Byte[] other; other.'), arrayMembers);
    assert.deepEqual(labels('using System; MemoryExt'), []);
    assert.deepEqual(labels('namespace System.Sensors; byte[] data; data.'), [...arrayMembers, 'AsSpan', 'AsMemory']);
    for (const type of ['byte', 'Byte', 'System.Byte']) {
        assert.deepEqual(labels('using System; ' + type + '[] other; other.'), [...arrayMembers, 'AsSpan', 'AsMemory']);
    }
    assert.deepEqual(labels(source + 'data.AsSpan(1).'), labels(source + 'Span<byte>.Empty.'));
    assert.deepEqual(labels(source + 'var part = data.AsSpan(0, 2); part[0].'), ['ToString']);
    for (const [args, params] of [['', ''], ['1', 'int start'], ['0, 2', 'int start, int length']]) {
        const call = source + 'data.AsSpan(' + args + ')';
        const info = signatureHelp(call, call.length - 1);
        const signature = 'Span<byte> AsSpan(' + params + ')';
        assert.equal(info?.signatures[info.activeSignature].label, signature);
        const pos = call.lastIndexOf('AsSpan');
        assert.equal(hover(call, pos), signature);
        const target = await location(definition(call, pos), call, 'Program.csxx');
        assert.equal(path.basename(target.file), 'System.txt');
        const line = (await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line];
        assert.ok(line.endsWith('AsSpan<T>(this T[] array' + (params && ', ' + params) + ');'), line);
    }
});

test('byte memory carries writable or read-only spans through slices and array extensions', async () => {
    const source = 'using System; byte[] data = [1,2,3]; Memory<byte> work = data; ReadOnlyMemory<byte> watch = work; ';
    const members = ['Length', 'IsEmpty', 'Span', 'Slice', 'CopyTo', 'TryCopyTo', 'ToArray'];
    for (const name of ['Memory', 'ReadOnlyMemory']) {
        assert.deepEqual(labels(source + name + '<byte>.'), ['Empty']);
        assert.deepEqual(labels(source + name + '<byte>.Empty.'), members);
        assert.deepEqual(labels(source + 'new ' + name + '<byte>(data).Slice(1).'), members);
        assert.deepEqual(labels(source + name + '<int> other; other.'), []);
        const invalid = source + 'new ' + name + '<int>(';
        assert.equal(signatureHelp(invalid, invalid.length), null);
        const shadow = 'using System; struct Byte {} ';
        assert.deepEqual(labels(shadow + name + '<Byte> m; m.'), []);
        assert.deepEqual(labels(shadow + name + '<System.Byte> m; m.'), members);
        const hidden = shadow + 'new ' + name + '<Byte>(';
        assert.equal(signatureHelp(hidden, hidden.length), null);
    }
    assert.deepEqual(labels(source + 'work.Span.'), labels(source + 'Span<byte>.Empty.'));
    assert.deepEqual(labels(source + 'var refOnly = watch.Slice(2); refOnly.Span.'), labels(source + 'ReadOnlySpan<byte>.Empty.'));
    assert.deepEqual(labels(source + 'watch.ToArray()[1].'), ['ToString']);
    assert.deepEqual(labels(source + 'data.AsMemory(1).'), members);
    assert.deepEqual(labels('byte[] other; other.AsMemory().'), []);
    assert.deepEqual(labels('using System; int[] other; other.AsMemory().'), []);
    assert.deepEqual(labels('using System; struct Memory<T> { public T Own; } Memory<int> custom; custom.'), ['Own']);
    for (const [use, signature] of [
        ['new Memory<byte>(data)', 'Memory<byte>(byte[] array)'],
        ['new ReadOnlyMemory<byte>(data, 1, 2)', 'ReadOnlyMemory<byte>(byte[] array, int start, int length)'],
        ['work.Slice(1)', 'Memory<byte> Slice(int start)'],
        ['watch.Slice(1, 2)', 'ReadOnlyMemory<byte> Slice(int start, int length)'],
        ['watch.CopyTo(work)', 'void CopyTo(Memory<byte> destination)'],
        ['work.TryCopyTo(work)', 'bool TryCopyTo(Memory<byte> destination)'],
        ['watch.ToArray()', 'byte[] ToArray()'],
        ['data.AsMemory()', 'Memory<byte> AsMemory()'],
        ['data.AsMemory(1)', 'Memory<byte> AsMemory(int start)'],
        ['data.AsMemory(1, 2)', 'Memory<byte> AsMemory(int start, int length)']
    ]) {
        const code = source + use;
        const info = signatureHelp(code, code.length - 1);
        assert.equal(info?.signatures[info.activeSignature].label, signature, use);
    }
    const call = source + 'data.AsMemory(1, 2)';
    const pos = call.lastIndexOf('AsMemory');
    assert.equal(hover(call, pos), 'Memory<byte> AsMemory(int start, int length)');
    const target = await location(definition(call, pos), call, 'Program.csxx');
    assert.equal(path.basename(target.file), 'System.txt');
    assert.match((await fs.readFile(target.file, 'utf8')).split('\n')[target.range.start.line],
        /AsMemory\(this byte\[\] array, int start, int length\)/);
});

test('pool completion distinguishes rentals and disposable owners', () => {
    const source = 'using System.Buffers; var arrays = ArrayPool<byte>.Shared; var pool = MemoryPool<byte>.Shared; ';
    assert.deepEqual(labels('using System; ArrayP'), []);
    assert.deepEqual(labels('using System.Bu'), ['Buffers']);
    assert.deepEqual(labels('System.Buffers.'), ['ArrayPool', 'MemoryPool', 'IMemoryOwner', 'NativeBuffer', 'NativeArena', 'Text', 'Binary']);
    assert.deepEqual(labels(source + 'using IMe'), ['IMemoryOwner']);
    assert.deepEqual(labels(source + 'new MemoryP'), []);
    assert.deepEqual(labels(source + 'new ArrayP'), []);
    assert.deepEqual(labels(source + 'ArrayPool<byte>.'), ['Shared']);
    assert.deepEqual(labels(source + 'MemoryPool<byte>.'), ['Shared']);
    assert.deepEqual(labels(source + 'MemoryPool<int>.'), []);
    assert.deepEqual(labels(source + 'IMemoryOwner<string> error; error.'), []);
    assert.deepEqual(labels(source + 'arrays.'), ['Rent', 'Return']);
    assert.deepEqual(labels(source + 'arrays.Rent(16).'), arrayMembers);
    assert.deepEqual(labels(source + 'pool.'), ['Rent']);
    assert.deepEqual(labels(source + 'using var owner = pool.Rent(); owner.'), ['Memory', 'Dispose']);
    assert.deepEqual(labels(source + 'using var owner = pool.Rent(42); owner.Memory.Span.F'), ['Fill']);
    assert.deepEqual(labels('using System; using System.Buffers; struct Memory<T> { public int Own; } ' +
        'var owner = MemoryPool<byte>.Shared.Rent(); owner.Memory.Span.F'), ['Fill']);
    for (const [use, signature] of [
        ['pool.Rent()', 'IMemoryOwner<byte> Rent()'],
        ['pool.Rent(32)', 'IMemoryOwner<byte> Rent(int minimumBufferSize)'],
        ['arrays.Rent(16)', 'byte[] Rent(int minimumLength)'],
        ['arrays.Return(bytes)', 'void Return(byte[] array)'],
        ['arrays.Return(bytes, true)', 'void Return(byte[] array, bool clearArray)']
    ]) {
        const code = source + use;
        const pos = code.lastIndexOf('.') + 1;
        const info = signatureHelp(code, code.length - 1);
        assert.equal(info?.signatures[info.activeSignature].label, signature, use);
        assert.equal(hover(code, pos), signature, use);
        assert.equal(path.basename(definition(code, pos).file), 'Buffers.txt');
    }
});

test('memory stream overloads resolve the writable read and read-only write destination', () => {
    const source = 'using System; using System.IO; using System.Threading; var stop = new CancellationTokenSource(); ' +
        'Stream stream = new MemoryStream(); Memory<byte> input = new byte[42]; ReadOnlyMemory<byte> output = input; ';
    for (const [method, argument, type, result] of [
        ['ReadAsync', 'input', 'Memory<byte>', 'Task<int>'],
        ['WriteAsync', 'output', 'ReadOnlyMemory<byte>', 'Task']
    ]) {
        for (const token of [false, true]) {
            const call = source + 'stream.' + method + '(' + argument + '.Slice(1, 3)' + (token ? ', stop.Token' : '') + ')';
            const signature = result + ' ' + method + '(' + type + ' buffer' + (token ? ', CancellationToken cancellationToken' : '') + ')';
            const info = signatureHelp(call, call.length - 1);
            assert.equal(info.signatures[info.activeSignature].label, signature);
            assert.equal(info.activeParameter, token ? 1 : 0);
            const pos = call.indexOf(method);
            assert.equal(hover(call, pos), signature);
            assert.equal(path.basename(definition(call, pos).file), 'IO.txt');
        }
    }
});

test('versioned CRLF edits count UTF-16 and leave the old scan unchanged', () => {
    const text = '/*🚀*/ string \u30A2\u30A4 = "value";\r\n\u30A2\u30A4.';
    const first = new Snapshot('Example.csxx', text, 7);
    const range = (line, start, end) =>
        ({ start: { line, character: start }, end: { line, character: end } });
    const changed = first.edit(8, [
        { range: range(0, 2, 4), text: 'x' },
        { range: range(0, 6, 12), text: 'int' },
        { range: range(0, 15, 22), text: '42' },
        { range: range(1, 3, 3), text: 'To' }
    ]);
    assert.equal(first.text, text);
    assert.equal(changed.text, '/*x*/ int \u30A2\u30A4 = 42;\r\n\u30A2\u30A4.To');
    assert.equal(changed.offsetAt({ line: 1, character: 3 }), changed.text.indexOf('To'));
    assert.equal(changed.edit(8, [{ text: 'ignored duplicate' }]), changed);
    assert.equal(changed.edit(7, [{ text: 'ignored stale revision' }]), changed);
    assert.equal(changed.edit(9, [{ text: 'first' }, { range: range(5, 1, 1), text: 'bad' }]), changed);
    assert.deepEqual(complete(changed, changed.text.length), complete(changed.text, changed.text.length));
    const scan = first.scanAt(text.length, false);
    scan.locals[0].type = 'int';
    const replay = first.scanAt(text.length, false);
    assert.equal(replay.rows, scan.rows);
    assert.equal(replay.locals[0].type, 'string');
    assert(labels(text).includes('Trim'));
});

test('symbol views share one query, isolate roots and follow unsaved sibling definitions', async t => {
    const home = await workspace(t);
    const editor = new Editor(assert.fail);
    t.after(() => editor.dispose());
    const projects = [];
    for (const name of ['East', 'West']) {
        const root = path.join(home, name);
        await fs.mkdir(root);
        const file = path.join(root, 'Program.csxx');
        const library = path.join(root, 'Api.csxx');
        await fs.writeFile(path.join(root, 'App.csxxproj'), '');
        await fs.writeFile(path.join(root, 'symbols'), `
            const fs = require('node:fs');
            const path = require('node:path');
            fs.appendFileSync('calls', '+');
            const name = fs.readFileSync('field', 'utf8');
            const row = { namespace: '', params: [], typeParams: [], file: path.resolve('Api.csxx') };
            console.log(JSON.stringify([
                { ...row, kind: 'class', name: 'Api', type: '' },
                { ...row, kind: 'field', name, instance: true, owner: 'Api', type: 'string' }
            ]));`);
        await fs.writeFile(path.join(root, 'field'), name);
        await fs.writeFile(library, 'class Api {}');
        const doc = new Snapshot(file, 'Api api = new Api(); api.', 1);
        editor.update(doc);
        projects.push({ doc, library, project: { root, compiler: process.execPath } });
    }
    const [east, west] = projects;
    const read = ({ doc, project }) => editor.symbols.read(doc.file, project.root, project.compiler, editor.documents);
    const names = async ({ doc, project }) =>
        (await editor.lookup(doc, doc.text.length, 'completion', project)).map(item => item.label);
    const [rows, same] = await Promise.all([read(east), read(east)]);
    assert.equal(rows, same);
    assert.deepEqual(await names(east), ['East']);
    assert.deepEqual(await names(west), ['West']);
    const code = '/*🚀*/ class Api {\r\n    public int \u30A6\u30A8;\r\n}';
    editor.update(new Snapshot(east.library, code, 2, true));
    assert.deepEqual(await names(east), ['\u30A6\u30A8']);
    assert.deepEqual(await names(west), ['West']);
    const caller = new Snapshot(east.doc.file, east.doc.text + '\u30A6\u30A8', 2, true);
    editor.update(caller);
    const target = await editor.lookup(caller, caller.text.length - 1, 'definition', east.project);
    assert.equal(target.file, east.library);
    assert.deepEqual(target.range.start, { line: 1, character: 15 });
    editor.close(east.library);
    editor.update(east.doc);
    assert.deepEqual(await names(east), ['East']);
    const counter = path.join(east.project.root, 'calls');
    assert.equal(await fs.readFile(counter, 'utf8'), '+');
    await fs.writeFile(path.join(east.project.root, 'field'), 'Changed');
    const stale = editor.lookup(east.doc, east.doc.text.length, 'completion', east.project);
    editor.renamed([east.library]);
    assert.equal(await stale, undefined);
    assert.deepEqual(await names(east), ['Changed']);
    assert.equal(await fs.readFile(counter, 'utf8'), '++');
});

test('old compilers retain local completion and a superseded query cannot return old text', async t => {
    const root = await workspace(t);
    await fs.writeFile(path.join(root, 'symbols'), 'process.exit(2)');
    const editor = new Editor(assert.fail);
    t.after(() => editor.dispose());
    const project = { root, compiler: process.execPath };
    const file = path.join(root, 'Program.csxx');
    const original = new Snapshot(file, 'int value = 1; value.', 1);
    editor.update(original);
    const query = editor.lookup(original, original.text.length, 'completion', project);
    const edited = original.edit(2, [{ text: 'string value = "x"; value.' }]);
    editor.update(edited);
    assert.equal(await query, undefined);
    const result = await editor.lookup(edited, edited.text.length, 'completion', project);
    assert(result.some(item => item.label === 'Trim'));
    assert.deepEqual(result, complete(edited.text, edited.text.length));
});

test('editing aborts a running compiler and suppresses diagnostics from a dirty sibling', { timeout: 10000 }, async t => {
    const root = await workspace(t);
    const file = path.join(root, 'Program.csxx');
    const peer = path.join(root, 'Peer.csxx');
    const text = '/*🚀*/ int \u30A2\u30A4 = ;';
    await fs.writeFile(file, text);
    await fs.writeFile(peer, 'class Peer {}');
    await fs.writeFile(path.join(root, 'App.csxxproj'), '');
    await fs.writeFile(path.join(root, 'check'), `
        const fs = require('node:fs');
        const path = require('node:path');
        if (!fs.existsSync('started')) {
            fs.writeFileSync('started', '');
            setTimeout(() => process.exit(1), 8000);
        } else {
            console.error('csxx-trace {"stage":"parse","us":10}');
            console.error('csxx: ' + path.resolve('Program.csxx') + ':1:11: error CSXX1001: invalid syntax');
            process.exitCode = 1;
        }`);
    const reports = [];
    const editor = new Editor((...args) => reports.push(args));
    t.after(() => editor.dispose());
    const doc = new Snapshot(file, text, 11);
    editor.update(doc);
    const pending = editor.checks.check(file, root, process.execPath);
    for (let i = 0; i < 300; ++i) {
        if (await fs.access(path.join(root, 'started')).then(() => true, () => false)) break;
        await new Promise(resolve => setTimeout(resolve, 10));
    }
    await fs.access(path.join(root, 'started'));
    editor.update(doc.edit(12, [{ text: 'int value = 0;' }]));
    await pending;
    editor.update(new Snapshot(peer, 'class Peer {}', 1));
    await editor.checks.check(peer, root, process.execPath);
    assert.deepEqual(reports, []);
    editor.update(new Snapshot(file, text, 13));
    await editor.checks.check(file, root, process.execPath);
    assert.equal(reports.length, 1);
    const [name, [issue], version] = reports[0];
    assert.equal(name, file);
    assert.equal(version, 13);
    assert.equal(issue.range.start.character, text.indexOf('\u30A2\u30A4'));
    assert.equal(issue.code, 'CSXX1001');
    editor.renamed([root]);
    assert.deepEqual(reports[1], [file, [], 13]);
});

test('stdio LSP drops stale versions, cancels pending requests and accepts ranged changes', { timeout: 10000 }, async t => {
    const root = await workspace(t);
    const uri = pathToFileURL(path.join(root, 'Program.csxx')).href;
    const text = '/*🚀*/ int count = 1;\r\ncou';
    const server = spawn(process.execPath, [path.resolve(__dirname, '../server.js')], { stdio: ['pipe', 'pipe', 'inherit'] });
    t.after(() => server.kill());
    const output = responses(server.stdout);
    const receive = async () => (await output.next()).value;
    // Keep the shared symbols query pending until cancellation is acknowledged.
    // Pipes can split a single write into multiple data events on any host.
    await fs.writeFile(path.join(root, 'check'), '');
    await fs.writeFile(path.join(root, 'symbols'), `
        const timer = setInterval(() => {
            if (require('node:fs').existsSync('release')) {
                clearInterval(timer);
                console.log('[]');
            }
        }, 10);`);
    server.stdin.write(frame(1, 'initialize', { initializationOptions: { compilerPath: process.execPath } }));
    assert.equal((await receive()).result.capabilities.textDocumentSync.change, 2);
    const request = { textDocument: { uri }, position: { line: 1, character: 3 } };
    server.stdin.write(frame(undefined, 'textDocument/didOpen', { textDocument: { uri, version: 1, text } }));
    assert.deepEqual((await receive()).params, { uri, version: 1, diagnostics: [] });
    server.stdin.write(Buffer.concat([
        frame(2, 'textDocument/completion', request),
        frame(undefined, 'textDocument/didChange', {
            textDocument: { uri, version: 4 }, contentChanges: [
                { text: 'total', range: { start: { line: 0, character: 11 }, end: { line: 0, character: 16 } } },
                { text: 'tot', range: { start: { line: 1, character: 0 }, end: { line: 1, character: 3 } } }
            ]
        }),
        frame(undefined, 'textDocument/didChange', { textDocument: { uri, version: 3 }, contentChanges: [{ text: 'stale' }] }),
        frame(3, 'textDocument/hover', request),
        frame(undefined, '$/cancelRequest', { id: 3 }),
        frame(4, 'textDocument/completion', request)
    ]));
    const cancelled = await receive();
    assert.equal(cancelled.id, 3);
    await fs.writeFile(path.join(root, 'release'), '');
    const replies = [cancelled, await receive(), await receive()];
    const byId = id => replies.find(reply => reply.id === id);
    assert.equal(byId(2).error.code, -32801);
    assert.equal(byId(3).error.code, -32800);
    assert.deepEqual(byId(4).result, [{ label: 'total', kind: 6, detail: 'int' }]);
    server.stdin.write(frame(5, 'shutdown', null));
    assert.equal((await receive()).id, 5);
    const exit = once(server, 'exit');
    server.stdin.end(frame(undefined, 'exit'));
    assert.deepEqual(await exit, [0, null]);
});

test('the shared type index never leaks imports or private declarations between edits', () => {
    const project = [{ name: 'Widget', kind: 'class', namespace: 'Demo', typeParams: [] }];
    const inputs = [
        'using Demo; Wid', 'Wid', 'class WidgetLocal {} Wid', 'Wid', 'using Demo; Wid'
    ];
    for (let version = 0; version < inputs.length; ++version) {
        const source = inputs[version];
        const doc = new Snapshot('Program.csxx', source, version);
        const actual = complete(doc, source.length, project);
        assert.deepEqual(actual, complete(source, source.length, [...project]));
    }
});

test('Stopwatch exposes static timestamp helpers and full instance timing members', () => {
    const statics = ['Frequency', 'IsHighResolution', 'GetTimestamp', 'StartNew', 'GetElapsedTime'];
    const instances = ['IsRunning', 'ElapsedTicks', 'ElapsedMilliseconds', 'Elapsed', 'Start', 'Stop', 'Reset', 'Restart'];
    assert.deepEqual(labels('using System.Diagnostics; Stopwatch.'), statics);
    assert.deepEqual(labels('System.Diagnostics.Stopwatch.'), statics);
    assert.deepEqual(labels('using System.Diagnostics; Stopwatch.StartNew().'), instances);
    assert.deepEqual(labels('using System.Diagnostics; var sw = new Stopwatch(); sw.'), instances);
});

function applyTextEdits(text, edits) {
    const doc = new Snapshot('Edit.csxx', text, 1);
    const spans = edits.map(edit => ({
        start: doc.offsetAt(edit.range.start),
        end: doc.offsetAt(edit.range.end),
        newText: edit.newText
    })).sort((a, b) => b.start - a.start);
    let out = text;
    for (const span of spans) {
        out = out.slice(0, span.start) + span.newText + out.slice(span.end);
    }
    return out;
}

test('find references resolves locals, parameters, loops, lambdas and interpolations without leaking across scopes', async t => {
    const root = await workspace(t);
    const file = path.join(root, 'Program.csxx');
    const source = [
        '/*🚀*/ int count = 1;',
        '// count in comment and "count in string"',
        'var msg = $"total={count + 1} fmt={count:X4}";',
        'System.Console.WriteLine(count);',
        'class Worker {',
        '    public int count;',
        '    public int Run(int step) {',
        '        int acc = step;',
        '        for (int i = 0; i < 2; i++) { acc += i + count; }',
        '        for (int i = 0; i < 3; i++) { acc += i; }',
        '        return acc + step;',
        '    }',
        '    public int Other(int step) => step * 2;',
        '    public void Assign(int count) { this.count = count; }',
        '}'
    ].join('\n');
    await fs.writeFile(file, source);
    const editor = new Editor(assert.fail);
    t.after(() => editor.dispose());
    const doc = new Snapshot(file, source, 1);
    editor.update(doc);

    // Top-level local 'count' includes interpolations and excludes comments, strings, format specifiers, and Worker.count.
    const topDecl = source.indexOf('count = 1');
    const topAll = await editor.lookup(doc, topDecl + 2, 'references', null, undefined, { includeDeclaration: true });
    const topUses = await editor.lookup(doc, source.indexOf('WriteLine(count)') + 12, 'references', null, undefined,
        { includeDeclaration: false });
    assert.equal(topAll.length, 4);
    assert.equal(topUses.length, 3);
    assert.deepEqual(topAll.slice(1), topUses);
    assert.deepEqual(topAll.map(loc => loc.range.start.line), [0, 2, 2, 3]);

    // Method parameter 'step' in Run does not leak into Other(int step).
    const runStep = source.indexOf('int step') + 4;
    const stepWithDecl = await editor.lookup(doc, runStep, 'references', null, undefined, { includeDeclaration: true });
    const stepNoDecl = await editor.lookup(doc, runStep, 'references', null, undefined, { includeDeclaration: false });
    assert.deepEqual(stepWithDecl.map(loc => loc.range.start.line), [6, 7, 10]);
    assert.deepEqual(stepNoDecl.map(loc => loc.range.start.line), [7, 10]);

    // Sequential 'for (int i ...)' loops keep their loop variables isolated.
    const firstForI = source.indexOf('int i = 0; i < 2') + 4;
    const secondForI = source.indexOf('int i = 0; i < 3') + 4;
    const firstRefs = await editor.lookup(doc, firstForI, 'references', null, undefined, { includeDeclaration: true });
    const secondRefs = await editor.lookup(doc, secondForI, 'references', null, undefined, { includeDeclaration: false });
    assert.equal(firstRefs.length, 4);
    assert.ok(firstRefs.every(loc => loc.range.start.line === 8));
    assert.equal(secondRefs.length, 3);
    assert.ok(secondRefs.every(loc => loc.range.start.line === 9));

    // Parameter shadowing field: 'this.count' resolves to Worker.count, bare 'count' in Assign resolves to parameter.
    const assignParam = source.indexOf('Assign(int count)') + 'Assign(int '.length;
    const paramRefs = await editor.lookup(doc, assignParam, 'references', null, undefined, { includeDeclaration: true });
    assert.equal(paramRefs.length, 2);
    assert.ok(paramRefs.every(loc => loc.range.start.line === 13));

    const thisCount = source.indexOf('this.count') + 5;
    const fieldRefs = await editor.lookup(doc, thisCount, 'references', null, undefined, { includeDeclaration: true });
    assert.deepEqual(fieldRefs.map(loc => loc.range.start.line), [5, 8, 13]);
});

test('cross-file references and rename cover types, records, enum members, methods and dirty buffers', async t => {
    const root = await workspace(t);
    await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
    const modelFile = path.join(root, 'Models.csxx');
    const serviceFile = path.join(root, 'Service.csxx');
    const programFile = path.join(root, 'Program.csxx');

    const modelText = [
        'namespace Demo;',
        'public enum Stage { Draft, Published }',
        'public record Ticket(int Id, /*🚀*/ string Title, Stage Current);',
        'public interface IStore {',
        '    string Format(Ticket item);',
        '}'
    ].join('\n');
    const serviceText = [
        'namespace Demo;',
        'public class TicketStore : IStore {',
        '    public TicketStore() {}',
        '    public string Format(Ticket item) => item.Title;',
        '    public string Format(Ticket item, string prefix) => prefix + item.Title;',
        '}',
        'public class Unrelated {',
        '    public string Format(Ticket item) => "other";',
        '}'
    ].join('\n');
    const programText = [
        'using Demo;',
        'var store = new TicketStore();',
        'Ticket first = new Ticket(1, "Alpha", Stage.Draft);',
        'var updated = first with { Title = "Beta" };',
        'if (updated is { Title: "Beta", Current: Stage.Draft }) {',
        '    System.Console.WriteLine(store.Format(updated));',
        '}'
    ].join('\n');

    await fs.writeFile(modelFile, modelText);
    await fs.writeFile(serviceFile, serviceText);
    await fs.writeFile(programFile, programText);

    const editor = new Editor(assert.fail);
    t.after(() => editor.dispose());
    const compiler = process.env.CSXX_TEST_COMPILER ? path.resolve(process.env.CSXX_TEST_COMPILER) : 'csxx';
    const project = process.env.CSXX_TEST_COMPILER ? { root, compiler } : null;

    // Leave Service.csxx unopened on disk, open Models.csxx clean, and open Program.csxx as a dirty buffer!
    const modelDoc = new Snapshot(modelFile, modelText, 1, false);
    const dirtyProgramText = programText + '\nSystem.Console.WriteLine(first.Title);';
    const programDoc = new Snapshot(programFile, dirtyProgramText, 2, true);
    editor.update(modelDoc);
    editor.update(programDoc);

    // 1. Cross-file record property 'Title' references (declaration, member dot, 'with', 'is' pattern, dirty usage).
    const titleOffset = modelText.indexOf('Title');
    const titleWithDecl = await editor.lookup(modelDoc, titleOffset, 'references', project, undefined,
        { includeDeclaration: true });
    const titleWithoutDecl = await editor.lookup(modelDoc, titleOffset, 'references', project, undefined,
        { includeDeclaration: false });
    assert.equal(titleWithDecl.length, 6);
    assert.equal(titleWithoutDecl.length, 5);
    assert.equal(titleWithDecl.filter(r => r.file === modelFile).length, 1);
    assert.equal(titleWithDecl.filter(r => r.file === serviceFile).length, 2);
    assert.equal(titleWithDecl.filter(r => r.file === programFile).length, 3);

    // 2. Cross-file enum member 'Stage.Draft' references.
    const draftOffset = dirtyProgramText.indexOf('Draft');
    const draftRefs = await editor.lookup(programDoc, draftOffset, 'references', project, undefined,
        { includeDeclaration: true });
    assert.equal(draftRefs.length, 3);
    assert.equal(draftRefs.filter(r => r.file === modelFile).length, 1);
    assert.equal(draftRefs.filter(r => r.file === programFile).length, 2);

    // 3. Polymorphic method 'Format(Ticket)' links IStore.Format and TicketStore.Format(1-arg),
    // excluding TicketStore.Format(2-arg) and Unrelated.Format!
    const callFormatOffset = dirtyProgramText.indexOf('Format(updated)');
    const formatRefs = await editor.lookup(programDoc, callFormatOffset, 'references', project, undefined,
        { includeDeclaration: true });
    assert.equal(formatRefs.length, 3);
    assert.equal(formatRefs.filter(r => r.file === modelFile).length, 1);
    assert.equal(formatRefs.filter(r => r.file === serviceFile).length, 1);
    assert.equal(formatRefs.filter(r => r.file === programFile).length, 1);

    // 4. prepareRename accepts user symbols and rejects comments, literals, keywords, stdlib, and generated Deconstruct.
    const prepared = await editor.lookup(modelDoc, titleOffset + 2, 'prepareRename', project);
    assert.deepEqual(prepared, {
        range: {
            start: { line: 2, character: modelText.split('\n')[2].indexOf('Title') },
            end: { line: 2, character: modelText.split('\n')[2].indexOf('Title') + 5 }
        },
        placeholder: 'Title'
    });
    assert.equal(await editor.lookup(modelDoc, modelText.indexOf('public'), 'prepareRename', project), null);
    assert.equal(await editor.lookup(modelDoc, modelText.indexOf('record'), 'prepareRename', project), null);
    assert.equal(await editor.lookup(modelDoc, modelText.indexOf('/*🚀*/') + 2, 'prepareRename', project), null);
    assert.equal(await editor.lookup(programDoc, dirtyProgramText.indexOf('"Alpha"') + 2, 'prepareRename', project), null);
    assert.equal(await editor.lookup(programDoc, dirtyProgramText.indexOf('WriteLine') + 2, 'prepareRename', project), null);
    assert.equal(await editor.lookup(programDoc, dirtyProgramText.indexOf('Console') + 2, 'prepareRename', project), null);

    const withDeconstruct = new Snapshot(programFile, dirtyProgramText + '\nfirst.Deconstruct(out var a, out var b, out var c);', 3, true);
    editor.update(withDeconstruct);
    assert.equal(await editor.lookup(withDeconstruct, withDeconstruct.text.indexOf('Deconstruct') + 2, 'prepareRename', project), null);
    editor.update(programDoc);

    // 5. rename validates C# identifier syntax and reserved keywords, allowing '@'-escaped keywords.
    for (const badName of ['', '123bad', 'has space', 'bad-name', 'class', 'int', 'return', 'namespace', '@']) {
        await assert.rejects(
            editor.lookup(modelDoc, titleOffset, 'rename', project, undefined, { newName: badName }),
            { code: -32602 }
        );
    }
    const escapedRename = await editor.lookup(modelDoc, titleOffset, 'rename', project, undefined, { newName: '@class' });
    assert.equal(escapedRename.length, 3);

    // 6. Cross-file rename of class 'TicketStore' -> 'IssueRepository' updates class, constructor, and usages,
    // and cross-file rename of 'Title' -> 'Summary' produces valid compilable CSharpX code!
    await fs.writeFile(programFile, dirtyProgramText);
    const savedProgram = new Snapshot(programFile, dirtyProgramText, 4, false);
    editor.update(savedProgram);

    const storeChanges = await editor.lookup(savedProgram, dirtyProgramText.indexOf('TicketStore'), 'rename', project,
        undefined, { newName: 'IssueRepository' });
    const filesMap = new Map([
        [modelFile, modelText],
        [serviceFile, serviceText],
        [programFile, dirtyProgramText]
    ]);
    for (const { file, edits } of storeChanges) {
        filesMap.set(file, applyTextEdits(filesMap.get(file), edits));
    }
    assert.ok(filesMap.get(serviceFile).includes('public class IssueRepository : IStore'));
    assert.ok(filesMap.get(serviceFile).includes('public IssueRepository() {}'));
    assert.ok(filesMap.get(programFile).includes('new IssueRepository()'));

    for (const [f, content] of filesMap) await fs.writeFile(f, content);
    editor.invalidate();
    const updatedModel = new Snapshot(modelFile, filesMap.get(modelFile), 5, false);
    const updatedProgram = new Snapshot(programFile, filesMap.get(programFile), 5, false);
    editor.update(updatedModel);
    editor.update(updatedProgram);

    const propChanges = await editor.lookup(updatedModel, updatedModel.text.indexOf('Title'), 'rename', project,
        undefined, { newName: 'Summary' });
    for (const { file, edits } of propChanges) {
        filesMap.set(file, applyTextEdits(filesMap.get(file), edits));
        await fs.writeFile(file, filesMap.get(file));
    }
    assert.ok(!filesMap.get(modelFile).includes('Title'));
    assert.ok(!filesMap.get(serviceFile).includes('Title'));
    assert.ok(!filesMap.get(programFile).includes('Title'));
    assert.ok(filesMap.get(programFile).includes('with { Summary = "Beta" }'));
    assert.ok(filesMap.get(programFile).includes('is { Summary: "Beta"'));

    if (process.env.CSXX_TEST_COMPILER) {
        const execute = require('node:util').promisify(require('node:child_process').execFile);
        await execute(compiler, ['check', path.join(root, 'App.csxxproj')], { cwd: root });
    }
});

test('VS Code extension registers reference, rename and live diagnostic providers', async t => {
    const root = await workspace(t);
    const fileName = path.join(root, 'Program.csxx');
    const diskText = 'int count = 1;\nSystem.Console.WriteLine(count);\n';
    await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
    await fs.writeFile(fileName, diskText);
    await fs.writeFile(path.join(root, 'check'), String.raw`
        const fs = require('node:fs');
        const path = require('node:path');
        const prog = path.join(path.dirname(process.argv[2]), 'Program.csxx');
        const content = fs.readFileSync(prog, 'utf8');
        if (content.includes('"broken"')) {
            console.error('csxx: ' + prog + ':1:13: error CSXX2003: cannot convert string to int');
            process.exit(1);
        }
    `);

    let currentText = diskText;
    let referenceProvider, renameProvider, changeListener;
    const published = new Map();
    const makeDoc = (version, isDirty) => {
        const snap = new Snapshot(fileName, currentText, version, isDirty);
        return {
            uri: { scheme: 'file', fsPath: fileName },
            fileName,
            version,
            isDirty,
            isClosed: false,
            getText: () => currentText,
            offsetAt: pos => snap.offsetAt(pos)
        };
    };
    let doc = makeDoc(1, false);
    const noop = () => {};
    activate({ subscriptions: [] }, {
        workspace: {
            isTrusted: true,
            textDocuments: [doc],
            getWorkspaceFolder: () => ({ uri: { fsPath: root } }),
            getConfiguration: () => ({
                get: (key, fallback) => key === 'compilerPath'
                    ? (process.env.CSXX_TEST_COMPILER ? path.resolve(process.env.CSXX_TEST_COMPILER) : process.execPath)
                    : fallback
            }),
            createFileSystemWatcher: () => ({ onDidCreate: noop, onDidChange: noop, onDidDelete: noop }),
            onDidChangeWorkspaceFolders: noop,
            onDidChangeTextDocument: fn => { changeListener = fn; return {}; },
            onDidRenameFiles: noop,
            onDidOpenTextDocument: noop,
            onDidSaveTextDocument: noop,
            onDidCloseTextDocument: noop,
            onDidGrantWorkspaceTrust: noop,
            onDidChangeConfiguration: noop
        },
        window: { showErrorMessage: assert.fail },
        languages: {
            createDiagnosticCollection: () => ({
                clear: () => published.clear(),
                set: (uri, issues) => published.set(uri, issues)
            }),
            registerCompletionItemProvider: noop,
            registerDefinitionProvider: noop,
            registerReferenceProvider: (_, provider) => { referenceProvider = provider; return {}; },
            registerRenameProvider: (_, provider) => { renameProvider = provider; return {}; },
            registerHoverProvider: noop,
            registerSignatureHelpProvider: noop
        },
        CompletionItemKind: {},
        CompletionItem: class {},
        MarkdownString: class { appendText(v) { this.value = v; return this; } },
        Hover: class {},
        SignatureHelp: class {},
        SignatureInformation: class {},
        ParameterInformation: class {},
        DiagnosticSeverity: { Error: 0 },
        Diagnostic: class {
            constructor(range, message, severity) { Object.assign(this, { range, message, severity }); }
        },
        Uri: { file: value => value },
        Range: class {
            constructor(sl, sc, el, ec) {
                this.start = { line: sl, character: sc };
                this.end = { line: el, character: ec };
            }
        },
        Location: class { constructor(uri, range) { Object.assign(this, { uri, range }); } },
        WorkspaceEdit: class {
            constructor() { this.edits = []; }
            replace(uri, range, newText) { this.edits.push({ uri, range, newText }); }
        },
        commands: { registerCommand: noop },
        tasks: { executeTask: noop },
        ProcessExecution: class {},
        Task: class {}
    });

    assert.ok(referenceProvider && renameProvider);
    const refs = await referenceProvider.provideReferences(doc, { line: 0, character: 5 }, { includeDeclaration: true });
    assert.equal(refs.length, 2);
    const refsOnly = await referenceProvider.provideReferences(doc, { line: 0, character: 5 }, { includeDeclaration: false });
    assert.equal(refsOnly.length, 1);
    assert.equal(refsOnly[0].range.start.line, 1);

    const prep = await renameProvider.prepareRename(doc, { line: 0, character: 5 });
    assert.equal(prep.placeholder, 'count');
    await assert.rejects(renameProvider.prepareRename(doc, { line: 0, character: 1 }), /Cannot rename/);
    await assert.rejects(renameProvider.provideRenameEdits(doc, { line: 0, character: 5 }, 'class'), /Invalid CSharpX identifier/);

    const wsEdit = await renameProvider.provideRenameEdits(doc, { line: 0, character: 5 }, 'total');
    assert.equal(wsEdit.edits.length, 2);
    assert.ok(wsEdit.edits.every(e => e.newText === 'total'));

    // Trigger an unsaved edit introducing a live compile error without saving to disk.
    currentText = 'int count = "broken";\nSystem.Console.WriteLine(count);\n';
    doc = makeDoc(2, true);
    changeListener({ document: doc });
    for (let i = 0; i < 60 && !(published.get(fileName)?.length); i++) {
        await new Promise(r => setTimeout(r, 20));
    }
    assert.equal(published.get(fileName)?.length, 1);
    assert.equal(published.get(fileName)[0].code, 'CSXX2003');
    // Confirm on-disk file was never mutated!
    assert.equal(await fs.readFile(fileName, 'utf8'), diskText);

    // Fix the unsaved buffer in memory -> obsolete error clears immediately.
    currentText = 'int count = 42;\nSystem.Console.WriteLine(count);\n';
    doc = makeDoc(3, true);
    changeListener({ document: doc });
    assert.deepEqual(published.get(fileName), []);
});

test('stdio LSP supports references, prepareRename, cross-file rename and live unsaved diagnostics', { timeout: 15000 }, async t => {
    const root = await workspace(t);
    const mainFile = path.join(root, 'Program.csxx');
    const libFile = path.join(root, 'Counter.csxx');
    const mainUri = pathToFileURL(mainFile).href;
    const libUri = pathToFileURL(libFile).href;

    const initialLib = [
        'namespace Demo;',
        'public class Counter {',
        '    public int Value { get; set; }',
        '    public int Next(int delta) => Value + delta;',
        '}'
    ].join('\n');
    const initialMain = [
        'using Demo;',
        'var c = new Counter();',
        'c.Value = 3;',
        'System.Console.WriteLine(c.Next(2));'
    ].join('\n');

    await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');
    await fs.writeFile(libFile, initialLib);
    await fs.writeFile(mainFile, initialMain);

    const compiler = process.env.CSXX_TEST_COMPILER
        ? path.resolve(process.env.CSXX_TEST_COMPILER)
        : process.execPath;
    if (!process.env.CSXX_TEST_COMPILER) {
        await fs.writeFile(path.join(root, 'symbols'), 'console.log("[]")');
        await fs.writeFile(path.join(root, 'check'), String.raw`
            const fs = require('node:fs');
            const path = require('node:path');
            const dir = path.dirname(process.argv[2]);
            const prog = path.join(dir, 'Program.csxx');
            const text = fs.readFileSync(prog, 'utf8');
            if (text.includes('"bad"')) {
                console.error('csxx: ' + prog + ':3:11: error CSXX2003: cannot convert string to int');
                process.exit(1);
            }
        `);
    }

    const server = spawn(process.execPath, [path.resolve(__dirname, '../server.js')], {
        stdio: ['pipe', 'pipe', 'inherit']
    });
    t.after(() => server.kill());
    const output = responses(server.stdout);
    const receive = async () => {
        const { value } = await output.next();
        assert(value, 'Server exited unexpectedly');
        return value;
    };

    server.stdin.write(frame(1, 'initialize', {
        rootUri: pathToFileURL(root).href,
        initializationOptions: { compilerPath: compiler, checkDebounceMs: 30 }
    }));
    const init = await receive();
    assert.equal(init.result.capabilities.referencesProvider, true);
    assert.deepEqual(init.result.capabilities.renameProvider, { prepareProvider: true });

    server.stdin.write(Buffer.concat([
        frame(undefined, 'initialized', {}),
        frame(undefined, 'textDocument/didOpen', {
            textDocument: { uri: mainUri, version: 1, languageId: 'csharpx', text: initialMain }
        })
    ]));
    const opened = await receive();
    assert.equal(opened.method, 'textDocument/publishDiagnostics');
    assert.deepEqual(opened.params.diagnostics, []);

    // 1. Live unsaved-buffer diagnostics on didChange without touching disk!
    const brokenMain = initialMain.replace('c.Value = 3;', '/*🚀*/ c.Value = "bad";');
    server.stdin.write(frame(undefined, 'textDocument/didChange', {
        textDocument: { uri: mainUri, version: 2 },
        contentChanges: [{ text: brokenMain }]
    }));
    const liveError = await receive();
    assert.equal(liveError.method, 'textDocument/publishDiagnostics');
    assert.equal(liveError.params.uri, mainUri);
    assert.equal(liveError.params.version, 2);
    assert.equal(liveError.params.diagnostics.length, 1);
    assert.match(liveError.params.diagnostics[0].code, /^CSXX/);
    assert.equal(await fs.readFile(mainFile, 'utf8'), initialMain);

    // 2. Fixing the unsaved buffer clears diagnostics immediately on didChange!
    server.stdin.write(frame(undefined, 'textDocument/didChange', {
        textDocument: { uri: mainUri, version: 3 },
        contentChanges: [{ text: initialMain }]
    }));
    const cleared = await receive();
    assert.deepEqual(cleared.params, { uri: mainUri, version: 3, diagnostics: [] });

    // 2b. Unsaved cross-file edit in Counter.csxx triggers live diagnostic on caller without saving either file!
    if (process.env.CSXX_TEST_COMPILER) {
        server.stdin.write(frame(undefined, 'textDocument/didOpen', {
            textDocument: { uri: libUri, version: 1, languageId: 'csharpx', text: initialLib }
        }));
        assert.deepEqual((await receive()).params.diagnostics, []);
        server.stdin.write(frame(undefined, 'textDocument/didChange', {
            textDocument: { uri: libUri, version: 2 },
            contentChanges: [{
                text: initialLib.replace('Next(int delta) => Value + delta;',
                    'Next(int delta, int extra) => Value + delta + extra;')
            }]
        }));
        const crossError = await receive();
        assert.equal(crossError.method, 'textDocument/publishDiagnostics');
        assert.equal(crossError.params.uri, mainUri);
        assert.equal(crossError.params.diagnostics.length, 1);
        assert.equal(await fs.readFile(libFile, 'utf8'), initialLib);
        server.stdin.write(frame(undefined, 'textDocument/didChange', {
            textDocument: { uri: libUri, version: 3 },
            contentChanges: [{ text: initialLib }]
        }));
        assert.deepEqual((await receive()).params, { uri: mainUri, version: 3, diagnostics: [] });
    }

    // 3. Cross-file textDocument/references on 'Next' with includeDeclaration true & false.
    const nextPos = { line: 3, character: initialMain.split('\n')[3].indexOf('Next') + 1 };
    server.stdin.write(frame(10, 'textDocument/references', {
        textDocument: { uri: mainUri },
        position: nextPos,
        context: { includeDeclaration: true }
    }));
    const refsAll = (await receive()).result;
    assert.equal(refsAll.length, 2);
    assert.deepEqual(refsAll.map(r => r.uri).sort(), [libUri, mainUri].sort());

    server.stdin.write(frame(11, 'textDocument/references', {
        textDocument: { uri: mainUri },
        position: nextPos,
        context: { includeDeclaration: false }
    }));
    const refsUsages = (await receive()).result;
    assert.equal(refsUsages.length, 1);
    assert.equal(refsUsages[0].uri, mainUri);

    // 4. textDocument/prepareRename accepts user method and rejects keyword & stdlib.
    server.stdin.write(frame(12, 'textDocument/prepareRename', {
        textDocument: { uri: mainUri },
        position: nextPos
    }));
    assert.equal((await receive()).result.placeholder, 'Next');

    server.stdin.write(frame(13, 'textDocument/prepareRename', {
        textDocument: { uri: mainUri },
        position: { line: 0, character: 2 } // 'using' keyword
    }));
    assert.equal((await receive()).result, null);

    server.stdin.write(frame(14, 'textDocument/prepareRename', {
        textDocument: { uri: mainUri },
        position: { line: 3, character: initialMain.split('\n')[3].indexOf('WriteLine') + 2 }
    }));
    assert.equal((await receive()).result, null);

    // 5. textDocument/rename rejects invalid newName and produces cross-file WorkspaceEdit for valid newName.
    server.stdin.write(frame(15, 'textDocument/rename', {
        textDocument: { uri: mainUri },
        position: nextPos,
        newName: 'return'
    }));
    const badRename = await receive();
    assert.equal(badRename.error.code, -32602);

    server.stdin.write(frame(16, 'textDocument/rename', {
        textDocument: { uri: mainUri },
        position: nextPos,
        newName: 'Advance'
    }));
    const workspaceEdit = (await receive()).result;
    assert.ok(workspaceEdit.changes[libUri]);
    assert.ok(workspaceEdit.changes[mainUri]);
    assert.equal(workspaceEdit.changes[libUri].length, 1);
    assert.equal(workspaceEdit.changes[mainUri].length, 1);
    assert.equal(workspaceEdit.changes[libUri][0].newText, 'Advance');
    assert.equal(workspaceEdit.changes[mainUri][0].newText, 'Advance');

    server.stdin.write(frame(99, 'shutdown', null));
    assert.equal((await receive()).id, 99);
    const exit = once(server, 'exit');
    server.stdin.end(frame(undefined, 'exit'));
    assert.deepEqual(await exit, [0, null]);
});

test('implicit usings, global using and top-level helper functions resolve in editor', async t => {
    if (!process.env.CSXX_TEST_COMPILER) return t.skip('Set CSXX_TEST_COMPILER to test implicit usings');
    const compiler = path.resolve(process.env.CSXX_TEST_COMPILER);
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'csharpx-implicit-'));
    t.after(() => fs.rm(dir, { recursive: true, force: true }));
    await fs.writeFile(path.join(dir, 'App.csxxproj'), `<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
    <ImplicitUsings>enable</ImplicitUsings>
    <Nullable>enable</Nullable>
  </PropertyGroup>
</Project>\n`);
    await fs.writeFile(path.join(dir, 'Globals.csxx'), 'global using System.Text.Json;\n');
    const source = [
        'int[] nums = [1, 2, 3];',
        'var items = new List<int>();',
        'var doc = JsonDocument.Parse("{}");',
        'Console.WriteLine(Add(nums.Where(x => x > 1).Sum(), 10));',
        'int Add(int left, int right) => left + right;',
        ''
    ].join('\n');
    const file = path.join(dir, 'Program.csxx');
    await fs.writeFile(file, source);
    const editor = new Editor(() => {});
    t.after(() => editor.dispose());
    const doc = new Snapshot(file, source, 1);
    editor.update(doc);
    const project = { root: dir, compiler };

    const listHover = await editor.lookup(doc, source.indexOf('List<int>') + 2, 'hover', project);
    assert.equal(listHover, 'List<int>()');

    const jsonHover = await editor.lookup(doc, source.indexOf('JsonDocument') + 2, 'hover', project);
    assert.match(jsonHover, /System\.Text\.Json\.JsonDocument/);

    const whereHover = await editor.lookup(doc, source.indexOf('Where') + 2, 'hover', project);
    assert.match(whereHover, /Where/);

    const addHover = await editor.lookup(doc, source.indexOf('Add(') + 1, 'hover', project);
    assert.equal(addHover, 'int Add(int left, int right)');

    const completions = await editor.lookup(doc, source.indexOf('Console.') + 'Console.'.length, 'completion', project);
    assert.ok(completions.some(item => item.label === 'WriteLine'));
});

test('static fields, class field initializers, constructor chaining and named arguments work in editor', async t => {
    const source = [
        'class Widget {',
        '    public static int Total = 10, Extra = 20;',
        '    public int Seed = Total + 1, Step = 2;',
        '    public Widget() : this(second: 2, first: 1) {}',
        '    public Widget(int first, int second) { Seed += first + second; }',
        '    public static int Pack(int alpha, string beta, long gamma) => alpha;',
        '    public static int Pack(int alpha, int beta, long gamma) => alpha + beta;',
        '    public static bool TryRead(string key, out int result) { result = 7; return true; }',
        '}',
        'var w = new Widget();',
        'int alpha = 5;',
        'int r = Widget.Pack(gamma: 9L, beta: "ok", alpha: alpha);',
        'Widget.TryRead(result: out var parsed, key: "k");',
        'parsed'
    ].join('\n');

    // Static vs instance member completion filtering.
    const typeDot = source + '\nWidget.';
    const typeCompletions = complete(typeDot, typeDot.length).map(i => i.label);
    assert.ok(typeCompletions.includes('Total'));
    assert.ok(typeCompletions.includes('Extra'));
    assert.ok(!typeCompletions.includes('Seed'));
    assert.ok(!typeCompletions.includes('Step'));

    const instDot = source + '\nw.';
    const instCompletions = complete(instDot, instDot.length).map(i => i.label);
    assert.ok(instCompletions.includes('Seed'));
    assert.ok(instCompletions.includes('Step'));
    assert.ok(!instCompletions.includes('Total'));

    // : this(...) constructor delegation on ordinary classes resolves to the 2-arg overload.
    const thisInitOffset = source.indexOf('this(second:');
    const thisDef = definition(source, thisInitOffset);
    assert.equal(thisDef?.kind, 'constructor');
    assert.equal(thisDef?.params.length, 2);

    // Signature help highlights the named parameter by label and picks the matching overload.
    const betaCallOffset = source.indexOf('beta: "ok"') + 'beta: '.length;
    const sig = signatureHelp(source, betaCallOffset);
    assert.equal(sig.signatures[sig.activeSignature].label, 'int Pack(int alpha, string beta, long gamma)');
    assert.equal(sig.activeParameter, 1);

    // Named out var infers the type of the matching parameter even when out of order.
    assert.equal(hover(source, source.lastIndexOf('parsed') + 2), 'int parsed');

    // Renaming local `alpha` updates its declaration and value use without touching named-arg label `alpha:`.
    const file = path.join(await workspace(t), 'Program.csxx');
    await fs.writeFile(file, source);
    const editor = new Editor(assert.fail);
    t.after(() => editor.dispose());
    const doc = new Snapshot(file, source, 1);
    editor.update(doc);
    const localAlphaOffset = source.indexOf('int alpha') + 'int '.length + 1;
    const refs = await editor.lookup(doc, localAlphaOffset, 'references', null, undefined, { includeDeclaration: true });
    assert.equal(refs.length, 2);
    const changes = await editor.lookup(doc, localAlphaOffset, 'rename', null, undefined, { newName: 'count' });
    assert.equal(changes.length, 1);
    assert.equal(changes[0].edits.length, 2);
    const line12 = source.split('\n')[12];
    const labelChar = line12.indexOf('alpha: alpha');
    assert.ok(changes[0].edits.every(e => !(e.range.start.line === 12 && e.range.start.character === labelChar)));
});

test('C# 14 subset const/in/params/optional/raw-string and Hybrid NativeBuffer/NativeMemory completion', () => {
    const source = [
        'using System;',
        'using System.Buffers;',
        'using System.Runtime.InteropServices;',
        'class Spec {',
        '    public const int Magic = 42;',
        '    public static string Banner = $"""',
        '        hello {"world"} {{not_hole}}',
        '        """;',
        '    public static int Mix(in int seed, int scale = 2, params int[] extra) => seed * scale;',
        '}',
        'using var buf = NativeBuffer<int>.Allocate(16);',
        'var moved = buf.Move();',
        'int v = Spec.Mix(7, 3, 4, 5);'
    ].join('\n');

    // const field appears on type completion and not on instance completion.
    const specDot = source + '\nSpec.';
    const specItems = complete(specDot, specDot.length).map(i => i.label);
    assert.ok(specItems.includes('Magic'));
    assert.ok(specItems.includes('Banner'));
    assert.ok(specItems.includes('Mix'));

    // Raw interpolated string does not corrupt brace depth or subsequent declarations.
    const movedDot = source + '\nmoved.';
    const bufMembers = complete(movedDot, movedDot.length).map(i => i.label);
    for (const m of ['Length', 'IsDisposed', 'AsSpan', 'AsReadOnlySpan', 'AsPointer', 'Move', 'Clear', 'Fill', 'Dispose']) {
        assert.ok(bufMembers.includes(m), m);
    }

    // NativeMemory static methods are discoverable under System.Runtime.InteropServices.
    const nmDot = source + '\nNativeMemory.';
    const nmMembers = complete(nmDot, nmDot.length).map(i => i.label);
    for (const m of ['Alloc', 'AllocZeroed', 'AlignedAlloc', 'Free', 'AlignedFree', 'Clear', 'Fill', 'Copy']) {
        assert.ok(nmMembers.includes(m), m);
    }

    // Signature help handles optional + expanded params arguments.
    const mixCallOffset = source.indexOf('Spec.Mix(7, 3, 4, ') + 'Spec.Mix(7, 3, 4, '.length;
    const mixHelp = signatureHelp(source, mixCallOffset);
    assert.equal(mixHelp.signatures[mixHelp.activeSignature].label, 'int Mix(in int seed, int scale, params int[] extra)');
});

test('BCL mega-pack and Native AOT COM Interop completions, as-casts, null-forgiving !, and new IComInterface()', () => {
    assert.ok(labels('as').includes('as'));
    assert.ok(labels('typeof').includes('typeof'));
    assert.deepEqual(labels('using System; Random.Shared.Ne'), ['Next', 'NextInt64', 'NextDouble', 'NextSingle', 'NextBytes']);
    assert.deepEqual(labels('using System.Numerics; BitOperations.Po'), ['PopCount']);
    assert.deepEqual(labels('using System; Convert.ToHex'), ['ToHexString', 'ToHexStringLower']);
    assert.deepEqual(labels('using System; BitConverter.DoubleTo'), ['DoubleToInt64Bits', 'DoubleToUInt64Bits']);
    assert.deepEqual(labels('using System; MathF.At'), ['Atan', 'Atan2', 'Atanh']);
    assert.deepEqual(labels('char.IsLetter'), ['IsLetter', 'IsLetterOrDigit']);
    assert.deepEqual(labels('float.IsInf'), ['IsInfinity']);
    assert.deepEqual(labels('using System.Buffers.Binary; BinaryPrimitives.WriteInt32'), [
        'WriteInt32LittleEndian', 'WriteInt32BigEndian'
    ]);
    assert.deepEqual(labels('using System.IO; Path.GetFileName'), ['GetFileName', 'GetFileNameWithoutExtension']);
    assert.deepEqual(labels('using System.IO; Directory.CreateDirectory("tmp").'), ['FullName', 'Name', 'Exists', 'ToString']);
    assert.deepEqual(labels('using System.Collections.Generic; var q = new Queue<string>(); q.Dequeue().'), stringMembers);
    assert.deepEqual(labels('using System.Collections.Generic; var s = new Stack<string>(); s.Pop().'), stringMembers);
    assert.deepEqual(labels('using System.Collections.Generic; var pq = new PriorityQueue<string, int>(); pq.Peek().'), stringMembers);

    const comSource = [
        'using System;',
        'using System.Runtime.InteropServices;',
        '[ComImport, Guid("00021401-0000-0000-C000-000000000046")]',
        'public class ShellLinkCoClass {}',
        '[ComImport, Guid("000214F9-0000-0000-C000-000000000046"), CoClass(typeof(ShellLinkCoClass))]',
        'public interface IShellLinkW {',
        '    string GetPath();',
        '    void SetPort(int port);',
        '}',
        '[ComImport, Guid("0000010B-0000-0000-C000-000000000046")]',
        'public interface IPersistFile {',
        '    void Save(string path, bool remember);',
        '}',
        'using var link = new IShellLinkW();',
        'var persist = link as IPersistFile;',
        'var wrapped = Marshal.GetObjectForIUnknown<IShellLinkW>(IntPtr.Zero);',
        ''
    ].join('\n');

    // Only [ComImport] interfaces with [CoClass(typeof(...))] are offered after 'new '.
    assert.deepEqual(labels(comSource + 'new IShell'), ['IShellLinkW']);
    assert.deepEqual(labels(comSource + 'new IPersist'), []);
    assert.deepEqual(labels(comSource + 'using IShell'), ['IShellLinkW']);
    assert.deepEqual(labels(comSource + 'using IPersist'), ['IPersistFile']);
    assert.deepEqual(labels(comSource + 'link.'), ['GetPath', 'SetPort']);
    assert.deepEqual(labels(comSource + 'link.GetPath().'), stringMembers);
    assert.deepEqual(labels(comSource + 'wrapped.'), ['GetPath', 'SetPort']);
    assert.deepEqual(labels(comSource + 'persist!.'), ['Save']);
    assert.deepEqual(labels(comSource + '(link as IPersistFile)!.'), ['Save']);
    assert.deepEqual(labels(comSource + 'try {} catch (COMException ex) { ex.'), ['HResult', 'ErrorCode', 'Message']);

    const saveCall = comSource + 'persist!.Save("a.lnk", ';
    assert.equal(signatureHelp(saveCall, saveCall.length).signatures[0].label, 'void Save(string path, bool remember)');
});

test('native OS systems pack and C# preprocessor directives preserve editor completions, hover, and navigation', () => {
    const preproc = [
        '#define CUSTOM_FEATURE',
        'using System;',
        'using System.Diagnostics;',
        'using System.IO;',
        'using System.IO.Pipes;',
        'using System.IO.MemoryMappedFiles;',
        'using System.Net;',
        'using System.Net.Sockets;',
        'using System.Runtime.InteropServices;',
        'using Microsoft.Win32;',
        '#region PlatformSetup',
        '#if WINDOWS && X64',
        'var sock = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);',
        '#elif LINUX || MACOS',
        'var pipe = new NamedPipeServerStream("demo", PipeDirection.InOut);',
        '#endif',
        '#endregion',
        'using var proc = Process.Start("echo");',
        'using var mmf = MemoryMappedFile.CreateNew(null, 4096);',
        'using var view = mmf.CreateViewAccessor();',
        'var fi = new FileInfo("test.bin");',
        'using var fs = File.Open("test.bin", FileMode.OpenOrCreate);',
        ''
    ].join('\n');

    // Cursor directly on a preprocessor directive suppresses completions like a comment.
    assert.deepEqual(labels('#if OperatingSystem.'), []);

    // Declarations surrounded by #define / #region / #if / #elif / #endif remain live.
    assert.ok(labels(preproc + 'OperatingSystem.Is').includes('IsWindows'));
    assert.ok(labels(preproc + 'OperatingSystem.Is').includes('IsLinux'));
    assert.ok(labels(preproc + 'OperatingSystem.Is').includes('IsMacOS'));
    assert.ok(labels(preproc + 'Environment.System').includes('SystemPageSize'));
    assert.deepEqual(labels(preproc + 'RuntimeInformation.Process'), ['ProcessArchitecture']);
    assert.deepEqual(labels(preproc + 'OSPlatform.'), ['Windows', 'Linux', 'OSX', 'FreeBSD', 'Create']);
    assert.deepEqual(labels(preproc + 'Marshal.GetLast'), [
        'GetLastPInvokeError', 'GetLastWin32Error', 'GetLastSystemError'
    ]);

    // Sockets, Named Pipes, Process, MemoryMappedFile, FileInfo, FileStream.Lock, and Registry.
    assert.ok(labels(preproc + 'sock.').includes('ConnectAsync'));
    assert.ok(labels(preproc + 'sock.').includes('ReceiveFrom'));
    assert.ok(labels(preproc + 'pipe.').includes('WaitForConnectionAsync'));
    assert.ok(labels(preproc + 'pipe.').includes('CopyToAsync'));
    assert.ok(labels(preproc + 'proc.').includes('WriteInputLine'));
    assert.ok(labels(preproc + 'proc.').includes('ReadOutputLine'));
    assert.ok(labels(preproc + 'proc.').includes('WaitForExitAsync'));
    assert.ok(labels(preproc + 'proc.').includes('Kill'));
    assert.ok(labels(preproc + 'view.').includes('AsSpan'));
    assert.ok(labels(preproc + 'view.').includes('AsPointer'));
    assert.ok(labels(preproc + 'view.').includes('Write'));
    assert.ok(labels(preproc + 'fi.').includes('UnixFileMode'));
    assert.ok(labels(preproc + 'fi.').includes('ResolveLinkTarget'));
    assert.deepEqual(labels(preproc + 'fs.Lo'), ['Lock']);
    assert.deepEqual(labels(preproc + 'Registry.CurrentUser.Create'), ['CreateSubKey']);
    assert.ok(!labels(preproc + 'new MemoryMappedFile').includes('MemoryMappedFile'));
    assert.deepEqual(labels(preproc + 'new MemoryMappedViewAccessor'), []);
    assert.deepEqual(labels(preproc + 'new Process'), ['ProcessStartInfo', 'ProcessResult']);
    assert.deepEqual(labels(preproc + 'new RegistryKey'), []);

    const def = definition(preproc + 'Registry.CurrentUser', (preproc + 'Registry.').length + 3);
    assert.equal(path.basename(def.file), 'OsSystems.txt');
});

function decodeSemanticTokens(text, data, legend = SEMANTIC_LEGEND) {
    const lines = text.split(/\r?\n/);
    const out = [];
    let line = 0, character = 0;
    for (let i = 0; i < data.length; i += 5) {
        const deltaLine = data[i];
        const deltaStart = data[i + 1];
        const length = data[i + 2];
        const typeIdx = data[i + 3];
        const modMask = data[i + 4];
        line += deltaLine;
        character = deltaLine === 0 ? character + deltaStart : deltaStart;
        const slice = (lines[line] || '').slice(character, character + length);
        const modifiers = legend.tokenModifiers.filter((_, bit) => (modMask & (1 << bit)) !== 0);
        out.push({
            line,
            character,
            length,
            slice,
            type: legend.tokenTypes[typeIdx],
            modifiers
        });
    }
    return out;
}

test('0.37-1.0 BCL APIs resolve completions, generics, await ValueTask, SIMD intrinsics and attributes', async () => {
    // 1. Option<T> and Result<T, TError>
    const alg = [
        'using System;',
        'var some = Option<string>.Some("ready");',
        'var ok = Result<string, int>.Ok("done");',
        ''
    ].join('\n');
    assert.ok(labels(alg + 'Option<int>.').includes('Some'));
    assert.ok(labels(alg + 'Option<int>.').includes('None'));
    assert.ok(labels(alg + 'some.').includes('IsSome'));
    assert.ok(labels(alg + 'some.').includes('UnwrapOr'));
    assert.deepEqual(labels(alg + 'some.Unwrap().'), stringMembers);
    assert.deepEqual(labels(alg + 'some.Value.'), stringMembers);
    assert.ok(labels(alg + 'Result<string, int>.').includes('Ok'));
    assert.ok(labels(alg + 'Result<string, int>.').includes('Err'));
    assert.deepEqual(labels(alg + 'ok.Unwrap().'), stringMembers);
    assert.deepEqual(labels(alg + 'ok.UnwrapErr().'), ['ToString']);
    assert.ok(labels(alg + 'ok.OkOption().').includes('IsSome'));
    assert.equal(path.basename(definition(alg + 'some.Unwrap()', alg.length + 5).file), 'System.txt');

    // 2. ValueTask, ValueTask<T>, IAsyncEnumerable<T>, and Volatile
    const asyncSrc = [
        'using System.Collections.Generic;',
        'using System.Threading;',
        'using System.Threading.Tasks;',
        'class Streamer {',
        '    public static ValueTask PingAsync() => ValueTask.CompletedTask;',
        '    public static ValueTask<string> ReadAsync() => ValueTask.FromResult("chunk");',
        '}',
        'IAsyncEnumerable<string> seq = null;',
        'int flag = 0;',
        ''
    ].join('\n');
    assert.ok(labels(asyncSrc + 'Volatile.').includes('Read'));
    assert.ok(labels(asyncSrc + 'Volatile.').includes('Write'));
    assert.ok(!labels(asyncSrc + 'Streamer.PingAsync().').includes('Result'));
    assert.ok(labels(asyncSrc + 'Streamer.PingAsync().').includes('IsCompletedSuccessfully'));
    assert.ok(labels(asyncSrc + 'Streamer.ReadAsync().').includes('Result'));
    assert.deepEqual(labels(asyncSrc + '(await Streamer.ReadAsync()).'), stringMembers);
    assert.deepEqual(labels(asyncSrc + 'var text = await ValueTask.FromResult("hi"); text.'), stringMembers);
    assert.deepEqual(labels(asyncSrc + 'foreach (var item in seq) { item.'), stringMembers);
    assert.ok(labels(asyncSrc + 'seq.GetAsyncEnumerator().').includes('MoveNextAsync'));
    assert.equal(path.basename(definition(asyncSrc + 'Volatile.Read(ref flag)', asyncSrc.length + 9).file), 'Tasks.txt');

    // 3. Vector128<T>, Vector256<T>, Sse2, Avx2, AdvSimd
    const simd = [
        'using System.Runtime.Intrinsics;',
        'var v128 = Vector128.Create(1, 2, 3, 4);',
        'var v256 = Vector256.Create(1.0f);',
        ''
    ].join('\n');
    assert.deepEqual(labels('System.Runtime.Intrinsics.').sort(),
        ['AdvSimd', 'Avx2', 'Sse2', 'Vector128', 'Vector256']);
    assert.ok(labels(simd + 'v128.').includes('GetElement'));
    assert.ok(labels(simd + 'v128.').includes('ToScalar'));
    assert.ok(labels(simd + 'v256.').includes('GetLower'));
    assert.ok(labels(simd + 'v256.GetLower().').includes('WithElement'));
    assert.ok(labels(simd + 'Sse2.').includes('IsSupported'));
    assert.ok(labels(simd + 'Sse2.').includes('MoveMask'));
    assert.ok(labels(simd + 'Avx2.').includes('MultiplyLow'));
    assert.ok(labels(simd + 'AdvSimd.').includes('CompareEqual'));
    assert.equal(path.basename(definition(simd + 'Sse2.Add(v128, v128)', simd.length + 5).file), 'Intrinsics.txt');

    // 4. NativeArena & ImmutableArray<T>
    const mem = [
        'using System;',
        'using System.Buffers;',
        'using System.Collections.Immutable;',
        'using var arena = NativeArena.Create(1024);',
        'var arr = ImmutableArray.Create("a", "b");',
        ''
    ].join('\n');
    assert.ok(labels(mem + 'arena.').includes('AllocSpan'));
    assert.ok(labels(mem + 'arena.').includes('Move'));
    assert.ok(labels(mem + 'arena.').includes('Reset'));
    assert.ok(labels(mem + 'arena.AllocSpan<int>(8).').includes('Fill'));
    assert.ok(labels(mem + 'arr.').includes('Length'));
    assert.ok(labels(mem + 'arr.').includes('ToArray'));
    assert.ok(!labels(mem + 'arr.').includes('Add'));
    assert.ok(!labels(mem + 'arr.').includes('items'));
    assert.ok(labels('using System.Threading.Tasks;\nTask.').includes('FromException'));
    assert.deepEqual(labels(mem + 'arr[0].'), stringMembers);
    assert.deepEqual(labels(mem + 'foreach (var s in arr) { s.'), stringMembers);
    assert.equal(path.basename(definition(mem + 'arena.Reset()', mem.length + 6).file), 'Buffers.txt');
    assert.equal(path.basename(definition(mem + 'arr.ToArray()', mem.length + 4).file), 'Collections.txt');

    // 5. Phase 4 Attributes
    const attrs = [
        'using System;',
        'using System.Runtime.CompilerServices;',
        'using System.Runtime.InteropServices;',
        'using System.Text.Json.Serialization;',
        ''
    ].join('\n');
    for (const name of [
        'InlineArrayAttribute', 'MustDisposeAttribute', 'LinkerSectionAttribute',
        'PanicHandlerAttribute', 'FuzzTargetAttribute', 'JsonSerializableAttribute'
    ]) {
        assert.ok(labels(attrs + name.slice(0, 8)).includes(name), name);
    }
});

test('build_vsix.py packages every runtime file in editors/vscode', async () => {
    const vscodeDir = path.resolve(__dirname, '..');
    const script = await fs.readFile(path.join(vscodeDir, 'build_vsix.py'), 'utf8');
    const block = /FILES\s*=\s*\(([\s\S]*?)\)/.exec(script);
    assert.ok(block, 'FILES tuple missing in build_vsix.py');
    const listed = new Set([...block[1].matchAll(/"([^"]+)"/g)].map(m => m[1]));

    for (const rel of listed) {
        await fs.access(path.join(vscodeDir, rel));
    }

    const entries = await fs.readdir(vscodeDir, { withFileTypes: true });
    for (const entry of entries) {
        if (!entry.isFile()) continue;
        if (entry.name === 'build_vsix.py' || entry.name.startsWith('.')) continue;
        if (/\.(?:js|txt|json|md)$/.test(entry.name)) {
            assert.ok(listed.has(entry.name), `build_vsix.py is missing ${entry.name}`);
        }
    }
});

test('semanticTokens classifies UTF-16 emojis, CJK, raw and interpolated strings, preprocessor macros, types and modifiers', () => {
    const katakanaIdentifier = '\u30A2\u30A4';
    const source = [
        '#define FAST_PATH // 🚀 macro comment',
        '#region Engine',
        'using System;',
        'namespace Demo.Core;',
        '#if FAST_PATH && !LEGACY',
        'public interface IWorker<TItem> {',
        '    TItem Process(TItem input);',
        '}',
        'public enum Stage { Draft, Ready }',
        'public readonly struct Packet<T> {',
        '    public readonly T Payload;',
        '}',
        'public class Runner : IWorker<string> {',
        '    public const int Limit = 0x10;',
        `    public string ${katakanaIdentifier} { get; set; }`,
        '    public static async System.Threading.Tasks.Task<string> LoadAsync(int count) {',
        '        /* multi-line 🌎',
        '           block comment */',
        '        const int step = 2;',
        '        var raw = """',
        '            raw 🚀 line',
        '            """;',
        '        var interp = $"🚀 {count + step:X4} {raw.Trim()}";',
        '        var rawInterp = $"""',
        '            item={count}',
        '            """;',
        '        return interp;',
        '    }',
        '    public string Process(string input) => input;',
        '}',
        '#else',
        '#endif',
        '#endregion',
        'int TopHelper(int seed) => seed + Runner.Limit;',
        'var stage = Stage.Ready;',
        'Console.WriteLine(TopHelper(seed: 5));'
    ].join('\n');

    const doc = new Snapshot('/tmp/Semantic.csxx', source, 1);
    const result = semanticTokens(doc, []);
    assert.ok(Array.isArray(result.data) && result.data.length > 0 && result.data.length % 5 === 0);

    const decoded = decodeSemanticTokens(source, result.data);
    // Every emitted token slice must match exact non-empty single-line UTF-16 text!
    for (const tok of decoded) {
        assert.ok(tok.length > 0);
        assert.equal(tok.slice.length, tok.length);
        assert.ok(!tok.slice.includes('\n') && !tok.slice.includes('\r'));
    }

    const findToken = (line, slice, type) =>
        decoded.find(t => t.line === line && t.slice === slice && (!type || t.type === type));

    // Line 0: `#define FAST_PATH // 🚀 macro comment`
    assert.ok(findToken(0, '#define', 'macro'));
    const fastPathDef = findToken(0, 'FAST_PATH', 'macro');
    assert.ok(fastPathDef && fastPathDef.modifiers.includes('declaration'));
    assert.ok(findToken(0, '// 🚀 macro comment', 'comment'));

    // Preprocessor `#region`, `#if`, `#else`, `#endif`, `#endregion`
    assert.ok(findToken(1, '#region', 'macro'));
    assert.ok(findToken(4, '#if', 'macro'));
    assert.ok(findToken(4, 'FAST_PATH', 'macro'));
    assert.ok(findToken(4, '&&', 'operator'));
    assert.ok(findToken(4, '!', 'operator'));
    assert.ok(findToken(4, 'LEGACY', 'macro'));
    assert.ok(findToken(30, '#else', 'macro'));
    assert.ok(findToken(31, '#endif', 'macro'));
    assert.ok(findToken(32, '#endregion', 'macro'));

    // Namespace & stdlib using
    const sysUsing = findToken(2, 'System', 'namespace');
    assert.ok(sysUsing && sysUsing.modifiers.includes('defaultLibrary'));
    const demoNs = findToken(3, 'Demo', 'namespace');
    const coreNs = findToken(3, 'Core', 'namespace');
    assert.ok(demoNs?.modifiers.includes('declaration') && coreNs?.modifiers.includes('declaration'));

    // Interface + TypeParameter declaration & usage
    assert.ok(findToken(5, 'public', 'modifier'));
    assert.ok(findToken(5, 'interface', 'keyword'));
    assert.ok(findToken(5, 'IWorker', 'interface')?.modifiers.includes('declaration'));
    assert.ok(findToken(5, 'TItem', 'typeParameter')?.modifiers.includes('declaration'));
    assert.ok(findToken(6, 'TItem', 'typeParameter'));
    assert.ok(findToken(6, 'Process', 'method')?.modifiers.includes('declaration'));
    assert.ok(findToken(6, 'input', 'parameter')?.modifiers.includes('declaration'));

    // Enum & EnumMember, Readonly Struct
    assert.ok(findToken(8, 'Stage', 'enum')?.modifiers.includes('declaration'));
    const readyDecl = findToken(8, 'Ready', 'enumMember');
    assert.ok(readyDecl && readyDecl.modifiers.includes('declaration') && readyDecl.modifiers.includes('readonly'));
    const packetStruct = findToken(9, 'Packet', 'struct');
    assert.ok(packetStruct && packetStruct.modifiers.includes('declaration') && packetStruct.modifiers.includes('readonly'));

    // Class, CJK property, static async method, multi-line comment, raw & interpolated strings
    assert.ok(findToken(12, 'Runner', 'class')?.modifiers.includes('declaration'));
    assert.ok(findToken(12, 'IWorker', 'interface'));
    const limitDecl = findToken(13, 'Limit', 'property');
    assert.ok(limitDecl && limitDecl.modifiers.includes('static') && limitDecl.modifiers.includes('readonly'));
    assert.ok(findToken(13, '0x10', 'number'));
    const cjkProp = findToken(14, katakanaIdentifier, 'property');
    assert.ok(cjkProp && cjkProp.modifiers.includes('declaration'));

    const loadMethod = findToken(15, 'LoadAsync', 'method');
    assert.ok(loadMethod && loadMethod.modifiers.includes('declaration') &&
        loadMethod.modifiers.includes('static') && loadMethod.modifiers.includes('async'));
    assert.ok(findToken(15, 'count', 'parameter')?.modifiers.includes('declaration'));

    // Multi-line block comment with emoji split cleanly across lines 16 and 17
    assert.ok(findToken(16, '/* multi-line 🌎', 'comment'));
    assert.ok(findToken(17, '           block comment */', 'comment'));

    // const local has readonly + declaration
    const stepVar = findToken(18, 'step', 'variable');
    assert.ok(stepVar && stepVar.modifiers.includes('declaration') && stepVar.modifiers.includes('readonly'));

    // Raw string lines 19..21
    assert.ok(findToken(19, '"""', 'string'));
    assert.ok(findToken(20, '            raw 🚀 line', 'string'));
    assert.ok(findToken(21, '            """', 'string'));

    // Interpolated string on line 22: UTF-16 offsets after `🚀` (surrogate pair) align accurately!
    assert.ok(findToken(22, '$"🚀 ', 'string'));
    assert.ok(findToken(22, 'count', 'parameter'));
    assert.ok(findToken(22, '+', 'operator'));
    assert.ok(findToken(22, 'step', 'variable'));
    assert.ok(findToken(22, 'X4', 'string'));
    assert.ok(findToken(22, 'raw', 'variable'));
    const trimCall = findToken(22, 'Trim', 'method');
    assert.ok(trimCall && trimCall.modifiers.includes('defaultLibrary'));

    // Interpolated raw string on lines 23..25 exposes `{count}` as parameter!
    assert.ok(findToken(24, 'count', 'parameter'));

    // Top-level function, enumMember usage, stdlib Console.WriteLine, named argument `seed:`
    assert.ok(findToken(33, 'TopHelper', 'function')?.modifiers.includes('declaration'));
    assert.ok(findToken(34, 'Stage', 'enum'));
    assert.ok(findToken(34, 'Ready', 'enumMember'));
    const consoleTok = findToken(35, 'Console', 'class');
    assert.ok(consoleTok && consoleTok.modifiers.includes('defaultLibrary') && consoleTok.modifiers.includes('static'));
    const writeLineTok = findToken(35, 'WriteLine', 'method');
    assert.ok(writeLineTok && writeLineTok.modifiers.includes('defaultLibrary') && writeLineTok.modifiers.includes('static'));
    assert.ok(findToken(35, 'TopHelper', 'function'));
    assert.ok(findToken(35, 'seed', 'parameter'));
    assert.ok(findToken(35, '5', 'number'));
});

test('inlayHints provides parameter hints for non-obvious arguments, inferred var types and respects range', () => {
    const source = [
        'using System;',
        'using System.Linq;',
        'using System.Runtime.Intrinsics;',
        'record Ticket(int Id, string Title, bool Open);',
        'class Calc {',
        '    public static int Clamp(int value, int min, int max) => value;',
        '}',
        'var count = 42;',
        'var title = "Launch";',
        'var ticket = new Ticket(7, title, true);',
        'var sub = title.Substring(1, 3);',
        'var clamped = Calc.Clamp(count + 1, min: 0, 100);',
        'var vec = Vector128.Create(1.5f);',
        'var opt = Option<string>.Some("ok");',
        'var ok = count > 0;',
        'var filtered = args.Where(x => x.Length > 0);',
        'Console.WriteLine("silent");'
    ].join('\n');

    const doc = new Snapshot('/tmp/Inlay.csxx', source, 1);
    const all = inlayHints(doc, {
        start: { line: 0, character: 0 },
        end: { line: 30, character: 0 }
    }, []);

    const byLine = line => all.filter(h => h.position.line === line);

    // Line 7: `var count = 42;` -> `: int`
    assert.deepEqual(byLine(7).map(h => h.label), [': int']);
    assert.equal(byLine(7)[0].kind, 1);
    assert.equal(byLine(7)[0].position.character, 'var count'.length);

    // Line 8: `var title = "Launch";` -> `: string`
    assert.deepEqual(byLine(8).map(h => h.label), [': string']);

    // Line 9: `var ticket = new Ticket(7, title, true);`
    // `title` matches parameter `Title` (case-insensitive) -> suppressed! `7` and `true` get `Id:` and `Open:`!
    assert.deepEqual(byLine(9).map(h => h.label), [': Ticket', 'Id:', 'Open:']);
    assert.equal(byLine(9)[1].kind, 2);
    assert.equal(byLine(9)[1].paddingRight, true);

    // Line 10: `var sub = title.Substring(1, 3);`
    assert.deepEqual(byLine(10).map(h => h.label), [': string', 'startIndex:', 'length:']);

    // Line 11: `var clamped = Calc.Clamp(count + 1, min: 0, 100);`
    // `count + 1` -> `value:`, `min: 0` already named -> suppressed, `100` -> `max:`
    assert.deepEqual(byLine(11).map(h => h.label), [': int', 'value:', 'max:']);

    // Line 12..14: SIMD, Option<T>, boolean comparison
    assert.deepEqual(byLine(12).map(h => h.label), [': Vector128<float>', 'value:']);
    assert.deepEqual(byLine(13).map(h => h.label), [': Option<string>', 'value:']);
    assert.deepEqual(byLine(14).map(h => h.label), [': bool']);

    // Line 15: lambda `x => x.Length > 0` does not emit noisy `predicate:` parameter hint
    assert.deepEqual(byLine(15).filter(h => h.kind === 2), []);

    // Line 16: `Console.WriteLine("silent")` single `value` argument suppressed
    assert.deepEqual(byLine(16), []);

    // Range filtering: requesting only lines 10..11 returns strictly hints on lines 10 and 11.
    const scoped = inlayHints(doc, {
        start: { line: 10, character: 0 },
        end: { line: 11, character: 100 }
    }, []);
    assert.ok(scoped.length > 0);
    assert.ok(scoped.every(h => h.position.line === 10 || h.position.line === 11));
});

test('codeActions offers quick-fixes for missing System/BCL usings, CSXX2034 MustDispose and CSXX2036 switch arms', () => {
    // 1. Missing `using System;` (CSXX2028 / CSXX2030 / Console / Span / Option / Result)
    for (const [text, code, message] of [
        ['Span<int> buf = stackalloc int[4];\n', 'CSXX2028', 'import System to use Span<int>'],
        ['Console.WriteLine(1);\n', 'CSXX2030', "unresolved name 'Console'"],
        ['var x = Math.Max(1, 2);\n', 'CSXX2001', "unresolved identifier 'Math'"],
        ['var opt = Option<int>.Some(1);\n', 'CSXX2002', "unknown type 'Option<int>'"],
        ['var res = Result<int, string>.Ok(1);\n', 'CSXX2002', "unknown type 'Result<int, string>'"]
    ]) {
        const doc = new Snapshot('/tmp/FixSystem.csxx', text, 1);
        const diag = {
            range: { start: { line: 0, character: 0 }, end: { line: 0, character: 4 } },
            code,
            message
        };
        const fixes = codeActions(doc, diag.range, { diagnostics: [diag] }, []);
        assert.equal(fixes.length, 1, text);
        assert.equal(fixes[0].title, 'Add using System;');
        assert.equal(fixes[0].kind, 'quickfix');
        const patched = applyTextEdits(text, fixes[0].changes[0].edits);
        assert.equal(patched, 'using System;\n' + text);
    }

    // Duplicate `using System;` is never suggested when already imported.
    const alreadyImported = new Snapshot('/tmp/Already.csxx', 'using System;\nSpan<int> s;\n', 1);
    assert.deepEqual(codeActions(alreadyImported, {
        start: { line: 1, character: 0 }, end: { line: 1, character: 4 }
    }, {
        diagnostics: [{ range: { start: { line: 1, character: 0 }, end: { line: 1, character: 4 } }, code: 'CSXX2028', message: 'import System to use Span' }]
    }, []), []);

    // 2. Known BCL types map to their exact namespaces.
    for (const [snippet, typeName, expectedNs] of [
        ['var v = Vector128.Create(1);\n', 'Vector128', 'System.Runtime.Intrinsics'],
        ['var v = Vector256.Create(1);\n', 'Vector256', 'System.Runtime.Intrinsics'],
        ['var ok = Sse2.IsSupported;\n', 'Sse2', 'System.Runtime.Intrinsics'],
        ['var ok = Avx2.IsSupported;\n', 'Avx2', 'System.Runtime.Intrinsics'],
        ['var ok = AdvSimd.IsSupported;\n', 'AdvSimd', 'System.Runtime.Intrinsics'],
        ['using var b = NativeBuffer<int>.Allocate(4);\n', 'NativeBuffer', 'System.Buffers'],
        ['using var a = NativeArena.Create(64);\n', 'NativeArena', 'System.Buffers'],
        ['unsafe { void* p = NativeMemory.Alloc((nuint)8); }\n', 'NativeMemory', 'System.Runtime.InteropServices'],
        ['[StructLayout(LayoutKind.Sequential)]\nstruct S { public int X; }\n', 'StructLayout', 'System.Runtime.InteropServices'],
        ['var arr = ImmutableArray.Create(1, 2);\n', 'ImmutableArray', 'System.Collections.Immutable']
    ]) {
        const doc = new Snapshot('/tmp/BclFix.csxx', snippet, 1);
        const diag = {
            range: { start: { line: 0, character: 0 }, end: { line: 0, character: 5 } },
            code: 'CSXX2002',
            message: `unknown type '${typeName}'`
        };
        const fixes = codeActions(doc, diag.range, { diagnostics: [diag] }, []);
        assert.ok(fixes.some(f => f.title === `Add using ${expectedNs};`), typeName);
        const fix = fixes.find(f => f.title === `Add using ${expectedNs};`);
        assert.equal(applyTextEdits(snippet, fix.changes[0].edits), `using ${expectedNs};\n` + snippet);
    }

    // 3. CSXX2034: undisposed [MustDispose] / linear handle -> prefix local declaration with `using `.
    const mustDisposeSrc = [
        'void Work() {',
        '    var handle = OpenHandle();',
        '    Use(handle);',
        '}'
    ].join('\n');
    const mdDoc = new Snapshot('/tmp/Dispose.csxx', mustDisposeSrc, 1);
    // Both direct-line diagnostic and scope-exit diagnostic naming 'handle':
    for (const diagLine of [1, 3]) {
        const diag = {
            range: { start: { line: diagLine, character: 4 }, end: { line: diagLine, character: 5 } },
            code: 'CSXX2034',
            message: "undisposed [MustDispose] resource 'handle'"
        };
        const fixes = codeActions(mdDoc, diag.range, {}, [diag]);
        assert.equal(fixes.length, 1);
        const patched = applyTextEdits(mustDisposeSrc, fixes[0].changes[0].edits);
        assert.equal(patched.split('\n')[1], '    using var handle = OpenHandle();');
    }

    // 4. CSXX2036: non-exhaustive `switch` expression missing discard arm -> insert `_ => default`.
    const singleSwitch = 'var label = code switch { 200 => "OK", 404 => "Missing" };';
    const singleDoc = new Snapshot('/tmp/Switch1.csxx', singleSwitch, 1);
    const singleDiag = {
        range: { start: { line: 0, character: 17 }, end: { line: 0, character: 23 } },
        code: 'CSXX2036',
        message: 'non-exhaustive switch expression'
    };
    const singleFix = codeActions(singleDoc, singleDiag.range, { diagnostics: [singleDiag] }, []);
    assert.equal(singleFix.length, 1);
    assert.equal(
        applyTextEdits(singleSwitch, singleFix[0].changes[0].edits),
        'var label = code switch { 200 => "OK", 404 => "Missing", _ => default };'
    );

    const multiSwitch = [
        'var label = code switch',
        '{',
        '    200 => "OK",',
        '    404 => "Not Found" // comment with } brace',
        '};'
    ].join('\n');
    const multiDoc = new Snapshot('/tmp/Switch2.csxx', multiSwitch, 1);
    const multiDiag = {
        range: { start: { line: 0, character: 17 }, end: { line: 0, character: 23 } },
        code: 'CSXX2036',
        message: 'non-exhaustive switch expression'
    };
    const multiFix = codeActions(multiDoc, multiDiag.range, {}, [multiDiag]);
    assert.equal(multiFix.length, 1);
    assert.equal(applyTextEdits(multiSwitch, multiFix[0].changes[0].edits), [
        'var label = code switch',
        '{',
        '    200 => "OK",',
        '    404 => "Not Found", // comment with } brace',
        '    _ => default',
        '};'
    ].join('\n'));
});

test('stdio LSP and VS Code adapter serve semanticTokens/full, inlayHint and cached diagnostic codeAction', { timeout: 15000 }, async t => {
    const root = await workspace(t);
    const mainFile = path.join(root, 'Program.csxx');
    const mainUri = pathToFileURL(mainFile).href;
    await fs.writeFile(path.join(root, 'App.csxxproj'), '<Project Sdk="CSharpX.Sdk"></Project>');

    const fakeCompilerDir = path.join(root, 'fake');
    await fs.mkdir(fakeCompilerDir);
    await fs.writeFile(path.join(root, 'symbols'), 'console.log("[]")');
    await fs.writeFile(path.join(root, 'check'), String.raw`
        const fs = require('node:fs');
        const path = require('node:path');
        const prog = path.join(path.dirname(process.argv[2]), 'Program.csxx');
        const text = fs.readFileSync(prog, 'utf8');
        if (!text.includes('using System;') && text.includes('Span<int>')) {
            console.error('csxx: ' + prog + ':1:1: error CSXX2028: import System to use Span<int>');
            process.exit(1);
        }
        if (text.includes('OpenLinear()') && !text.includes('using var handle')) {
            const ln = text.split(/\r?\n/).findIndex(l => l.includes('OpenLinear()')) + 1;
            console.error('csxx: ' + prog + ':' + ln + ':5: error CSXX2034: undisposed [MustDispose] local \'handle\'');
            process.exit(1);
        }
        if (text.includes('switch { 1 => 10 }')) {
            const ln = text.split(/\r?\n/).findIndex(l => l.includes('switch { 1 => 10 }')) + 1;
            console.error('csxx: ' + prog + ':' + ln + ':9: error CSXX2036: non-exhaustive switch expression');
            process.exit(1);
        }
    `);

    const initialText = [
        'Span<int> data = stackalloc int[2];',
        '#if DEBUG',
        '/*🚀*/ var title = "hello";',
        'var sub = title.Substring(0, 2);',
        '#endif'
    ].join('\n');
    await fs.writeFile(mainFile, initialText);

    const server = spawn(process.execPath, [path.resolve(__dirname, '../server.js')], {
        stdio: ['pipe', 'pipe', 'inherit']
    });
    t.after(() => server.kill());
    const output = responses(server.stdout);
    const receive = async () => {
        const { value } = await output.next();
        assert(value, 'Server exited unexpectedly');
        return value;
    };

    server.stdin.write(frame(1, 'initialize', {
        rootUri: pathToFileURL(root).href,
        initializationOptions: { compilerPath: process.execPath, checkDebounceMs: 25 }
    }));
    const init = await receive();
    assert.deepEqual(init.result.capabilities.semanticTokensProvider, {
        legend: SEMANTIC_LEGEND,
        full: true
    });
    assert.equal(init.result.capabilities.inlayHintProvider, true);
    assert.deepEqual(init.result.capabilities.codeActionProvider, { codeActionKinds: ['quickfix'] });

    server.stdin.write(Buffer.concat([
        frame(undefined, 'initialized', {}),
        frame(undefined, 'textDocument/didOpen', {
            textDocument: { uri: mainUri, version: 1, languageId: 'csharpx', text: initialText }
        })
    ]));
    const published = await receive();
    assert.equal(published.method, 'textDocument/publishDiagnostics');
    assert.equal(published.params.diagnostics[0].code, 'CSXX2028');

    // 1. Cached diagnostic quick-fix via textDocument/codeAction (even with empty context.diagnostics!).
    server.stdin.write(frame(2, 'textDocument/codeAction', {
        textDocument: { uri: mainUri },
        range: { start: { line: 0, character: 2 }, end: { line: 0, character: 2 } },
        context: { diagnostics: [] }
    }));
    const actionsReply = await receive();
    assert.equal(actionsReply.result.length, 1);
    assert.equal(actionsReply.result[0].title, 'Add using System;');
    assert.equal(actionsReply.result[0].kind, 'quickfix');
    assert.deepEqual(actionsReply.result[0].edit.changes[mainUri], [{
        range: { start: { line: 0, character: 0 }, end: { line: 0, character: 0 } },
        newText: 'using System;\n'
    }]);

    // Apply the quick-fix edit in memory via didChange!
    const fixedText = applyTextEdits(initialText, actionsReply.result[0].edit.changes[mainUri]);
    server.stdin.write(frame(undefined, 'textDocument/didChange', {
        textDocument: { uri: mainUri, version: 2 },
        contentChanges: [{ text: fixedText }]
    }));
    const cleared = await receive();
    assert.deepEqual(cleared.params.diagnostics, []);

    // 2. textDocument/semanticTokens/full over UTF-16 emoji & `#if` macro.
    server.stdin.write(frame(3, 'textDocument/semanticTokens/full', {
        textDocument: { uri: mainUri }
    }));
    const semReply = await receive();
    const semTokens = decodeSemanticTokens(fixedText, semReply.result.data);
    assert.ok(semTokens.some(tok => tok.line === 0 && tok.slice === 'System' && tok.type === 'namespace'));
    assert.ok(semTokens.some(tok => tok.line === 1 && tok.slice === 'Span' && tok.type === 'struct'));
    assert.ok(semTokens.some(tok => tok.line === 2 && tok.slice === '#if' && tok.type === 'macro'));
    assert.ok(semTokens.some(tok => tok.line === 3 && tok.slice === '/*🚀*/' && tok.type === 'comment'));
    assert.ok(semTokens.some(tok => tok.line === 3 && tok.slice === 'title' && tok.type === 'variable'));

    // 3. textDocument/inlayHint over fixedText.
    server.stdin.write(frame(4, 'textDocument/inlayHint', {
        textDocument: { uri: mainUri },
        range: { start: { line: 3, character: 0 }, end: { line: 4, character: 50 } }
    }));
    const inlayReply = await receive();
    assert.deepEqual(inlayReply.result.map(h => h.label), [': string', ': string', 'startIndex:', 'length:']);

    // 4. VS Code extension host registration for semanticTokens, inlayHints and codeActions.
    let vsSemantic, vsInlay, vsActions;
    const noop = () => {};
    const snap = new Snapshot(mainFile, fixedText, 2, false);
    const vsDoc = {
        uri: { scheme: 'file', fsPath: mainFile },
        fileName: mainFile,
        version: 2,
        isDirty: false,
        isClosed: false,
        getText: () => fixedText,
        offsetAt: pos => snap.offsetAt(pos)
    };
    activate({ subscriptions: [] }, {
        workspace: {
            isTrusted: false,
            textDocuments: [vsDoc],
            getWorkspaceFolder: () => ({ uri: { fsPath: root } }),
            getConfiguration: () => ({ get: (_, fb) => fb }),
            createFileSystemWatcher: () => ({ onDidCreate: noop, onDidChange: noop, onDidDelete: noop }),
            onDidChangeWorkspaceFolders: noop, onDidChangeTextDocument: noop, onDidRenameFiles: noop,
            onDidOpenTextDocument: noop, onDidSaveTextDocument: noop, onDidCloseTextDocument: noop,
            onDidGrantWorkspaceTrust: noop, onDidChangeConfiguration: noop
        },
        window: { showErrorMessage: assert.fail },
        languages: {
            createDiagnosticCollection: () => ({ clear: noop, set: noop }),
            registerCompletionItemProvider: noop,
            registerDefinitionProvider: noop,
            registerHoverProvider: noop,
            registerSignatureHelpProvider: noop,
            registerDocumentSemanticTokensProvider: (_, p) => { vsSemantic = p; return {}; },
            registerInlayHintsProvider: (_, p) => { vsInlay = p; return {}; },
            registerCodeActionsProvider: (_, p) => { vsActions = p; return {}; }
        },
        CompletionItemKind: {},
        CompletionItem: class {},
        MarkdownString: class { appendText(v) { this.value = v; return this; } },
        Hover: class {},
        SignatureHelp: class {},
        SignatureInformation: class {},
        ParameterInformation: class {},
        CodeActionKind: { QuickFix: 'quickfix' },
        CodeAction: class { constructor(title, kind) { Object.assign(this, { title, kind }); } },
        Position: class { constructor(line, character) { Object.assign(this, { line, character }); } },
        InlayHint: class { constructor(position, label, kind) { Object.assign(this, { position, label, kind }); } },
        SemanticTokensLegend: class { constructor(tokenTypes, tokenModifiers) { Object.assign(this, { tokenTypes, tokenModifiers }); } },
        SemanticTokens: class { constructor(data) { this.data = data; } },
        Uri: { file: v => v },
        Range: class { constructor(sl, sc, el, ec) { this.start = { line: sl, character: sc }; this.end = { line: el, character: ec }; } },
        Location: class {},
        WorkspaceEdit: class {
            constructor() { this.edits = []; }
            replace(uri, range, newText) { this.edits.push({ uri, range, newText }); }
        },
        commands: { registerCommand: noop },
        tasks: { executeTask: noop },
        ProcessExecution: class {},
        Task: class {}
    });

    assert.ok(vsSemantic && vsInlay && vsActions);
    const extTokens = await vsSemantic.provideDocumentSemanticTokens(vsDoc);
    assert.ok(extTokens.data instanceof Uint32Array && extTokens.data.length > 0);
    const extHints = await vsInlay.provideInlayHints(vsDoc, { start: { line: 3, character: 0 }, end: { line: 4, character: 50 } });
    assert.deepEqual(extHints.map(h => h.label), [': string', ': string', 'startIndex:', 'length:']);
    const extFixes = await vsActions.provideCodeActions(
        vsDoc,
        { start: { line: 0, character: 0 }, end: { line: 0, character: 5 } },
        { diagnostics: [{ range: { start: { line: 0, character: 0 }, end: { line: 0, character: 5 } }, code: 'CSXX2002', message: "unknown type 'Vector128'" }] }
    );
    assert.equal(extFixes[0].title, 'Add using System.Runtime.Intrinsics;');

    server.stdin.write(frame(99, 'shutdown', null));
    assert.equal((await receive()).id, 99);
    const exit = once(server, 'exit');
    server.stdin.end(frame(undefined, 'exit'));
    assert.deepEqual(await exit, [0, null]);
});
