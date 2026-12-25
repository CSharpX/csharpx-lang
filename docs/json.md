# Native JSON

Import `System.Text.Json` in a CSharpX program. The compiler includes the
library and its native parser in the executable. JSON support uses the same
UTF-8 strings and garbage collector as the rest of the program. It requires
no external JSON library, .NET assemblies or IL.

## Run the task report

Run this command from the repository or SDK root with `csxx` on your path.

```sh
csxx run examples/Json
```

The [example](../examples/Json/Program.csxx) summarizes three built-in tasks.
It prints one JSON object.

```json
{"project":"CSharpX","completed":2,"total":3}
```

To read your own data, save a UTF-8 file named `tasks.json` and run
`csxx run examples/Json -- tasks.json`.

```json
{
  "project": "Release",
  "tasks": [
    {"done": true, "title": "Build"},
    {"done": false, "title": "Publish"}
  ]
}
```

The example expects a nonempty project name and a boolean `done` on every task.
It writes invalid input diagnostics to standard error and exits with code 1.

The program writes a positional `TaskReport` record. Pass `-- --report`
to read one report from standard input and display a summary. This mode
checks the project name and requires nonnegative counts with completed
tasks at most equal to the total. Missing counts default to zero.

```sh
csxx run examples/Json > report.json
csxx run examples/Json -- --report < report.json
```

The built-in report prints `CSharpX completed 2 of 3 tasks.`

## Read a document

```csharp
using System;
using System.Text.Json;

try
{
    string json = "{\"items\":[{\"price\":12.5}],\"next\":null}";
    var root = JsonDocument.Parse(json).RootElement;
    Console.WriteLine(root.GetProperty("items")[0].GetProperty("price").GetDouble());
    if (root.TryGetProperty("next", out var next) && next.ValueKind != "Null")
    {
        Console.WriteLine(next.GetString());
    }
}
catch (JsonException error)
{
    Console.Error.WriteLine(error.Message);
}
```

`JsonElement.Parse(json)` and `JsonSerializer.Deserialize(json)` return the
root directly. Each element retains the original string and an immutable
index, so a child remains valid after the document leaves scope. There is no
`Dispose` call. Keeping one child alive retains the whole input.

| `JsonElement` member | Result |
| --- | --- |
| `ValueKind` | A string equal to `"Object"`, `"Array"`, `"String"`, `"Number"`, `"True"`, `"False"` or `"Null"`. |
| `GetRawText()` | The source for this value, including its original escapes and internal whitespace. |
| `GetProperty(name)`, `element[name]` | The last matching property. Names compare case-sensitively after decoding. |
| `TryGetProperty(name, out value)` | Returns false and assigns null for a missing name. A JSON null is a present element with kind `"Null"`. |
| `GetPropertyNames()`, `EnumerateObject()` | Arrays of names or `KeyValuePair<string, JsonElement>` entries in source order. Duplicate names are retained. |
| `GetArrayLength()`, `GetElement(i)`, `element[i]` | The length or a zero-based array element. Both indexers are read-only. |
| `EnumerateArray()` | A `JsonElement[]` in source order. |
| `GetString()`, `GetBoolean()` | The decoded string, null for a JSON null read as a string, or a boolean. |
| `ValueEquals(string text)` | Compares a decoded JSON string with `text` case-sensitively. JSON null matches only null text. An empty JSON string matches null text or an empty string. Other JSON kinds throw `JsonException`. |
| `GetInt32()`, `GetInt64()`, `GetDouble()` | A number of the requested width. Integer access requires integer syntax. |
| `TryGetInt32(out int value)`, `TryGetInt64(out long value)` | Return `true` and assign a signed integer on success. For a number with fractional or exponent syntax or a value outside the requested range, return `false` and assign zero. |

Object lookup scans the properties. Array indexing walks preceding siblings.
Prefer `foreach` over `EnumerateArray()` or `EnumerateObject()` for a full pass.
These methods allocate arrays and skip nested subtrees using the index.

`ValueEquals`, `GetProperty` and `TryGetProperty` compare unescaped UTF-8
directly and decode escapes as they compare. These comparisons avoid
creating a temporary managed string for the value or property name.

```csharp
using System;
using System.Text.Json;

var root = JsonElement.Parse("{\"st\\u0061te\":\"r\\u0065ady\",\"next\":null,\"label\":\"\"}");
Console.WriteLine(root.GetProperty("state").ValueEquals("ready"));
Console.WriteLine(root["next"].ValueEquals(null));
Console.WriteLine(root["label"].ValueEquals(null));
```

All three comparisons return `true`. Passing the string `"null"` to the
second comparison would return `false`.

## Serialize and deserialize

```csharp
using System;
using System.Collections.Generic;
using System.Text.Json;

int[] ids = JsonSerializer.Deserialize<int[]>("[7,11]");
var payload = new Dictionary<string, JsonElement>();
payload["ids"] = JsonElement.Parse(JsonSerializer.Serialize(ids));
payload["ready"] = JsonSerializer.SerializeToElement(true);
string body = JsonSerializer.Serialize(payload);
Console.WriteLine(body);
var data = JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(body);
Console.WriteLine(data["ids"][1].GetInt32());
```

To send `body` with the [HTTP client](language.md#http-client), use
`new StringContent(body, Encoding.UTF8, "application/json")` as the content of
a POST request. Parse a JSON response with `JsonDocument.Parse(response.Body)`.

| Supported type | `Serialize(value)` | `Deserialize<T>(json)` | `SerializeToElement(value)` |
| --- | --- | --- | --- |
| `bool`, `int`, `long`, `double`, `string` | Yes | Yes | Yes |
| [Positional record classes and structs](#positional-records) with supported properties | Yes | Yes | Yes |
| [One-dimensional arrays of supported records](#record-arrays) | Yes | Yes | Yes |
| `float` | Yes | No | Yes |
| `JsonElement` | Yes | Yes | Already an element |
| `bool[]`, `int[]`, `long[]`, `double[]`, `string[]`, `JsonElement[]` | Yes | Yes | No |
| `Dictionary<string, string>`, `Dictionary<string, JsonElement>` | Yes | Yes | No |

- Supply an explicit type argument to `Deserialize<T>`. The compiler checks
  the supported types and selects a concrete method. This preview has no
  reflection-based class binding, serializer options or custom converters.
- A typed null reference serializes as `null`. To select a string overload,
  use a variable declared as `string`. JSON null deserializes to null for
  strings, record classes, arrays and dictionaries. It remains an element for
  `JsonElement`. A record struct requires a JSON object.
- Dictionary reads keep the last value for each name. String dictionaries
  require every value to be a string or null. Use an element dictionary for
  mixed values. Serializing an element preserves its raw source text.
- `SerializeToElement` serializes a primitive, record or record array and parses the resulting value.
  It is useful for constructing heterogeneous objects without manual quoting.

<a id="positional-record-classes"></a>

## Positional records

The compiler generates a reader and writers for positional
[record classes](language.md#positional-record-classes) and mutable or
readonly [record structs](language.md#positional-record-structs)
with these property types.

- `bool`, `int`, `long`, `double` and `string`
- Other supported positional record classes and structs
- One-dimensional arrays of these scalars or records

Reference annotations such as `string?` or `Customer?` are allowed. A closed
generic record such as `Entry<string>` follows the same rules after type
substitution. Use concrete type arguments at the JSON call site. A generic
method cannot assume an unknown `T` supports JSON.

The reader calls the positional constructor and ignores computed properties.
The writer emits positional properties in declaration order, including nulls,
followed by public computed getters in declaration order. Extra instance
fields, methods and nonpublic getters do not appear in JSON. Additional
constructors do not change the constructor used for JSON. This differs
from System.Text.Json, which can select a public parameterless constructor
when several constructors exist. Field initializers still run.

```csharp
using System;
using System.Text.Json;

string wire = "{\"Id\":7,\"Paid\":true,\"Extra\":123}";
var invoice = JsonSerializer.Deserialize<Invoice>(wire);
Console.WriteLine(JsonSerializer.Serialize(invoice));
var element = JsonSerializer.SerializeToElement(invoice);
Console.WriteLine(element.GetProperty("Id").GetInt32());

public record Invoice(int Id, bool Paid, string? Note);
```

The program prints the following two lines.

```text
{"Id":7,"Paid":true,"Note":null}
7
```

Use a record struct for a value snapshot. This example reads an inventory
balance, changes the reserved count on a copy and writes both counts.

```csharp
using System;
using System.Text.Json;

var opening = JsonSerializer.Deserialize<Balance>("{\"OnHand\":12}");
var updated = opening with { Reserved = 5 };
Console.WriteLine(JsonSerializer.Serialize(updated));
var snapshot = JsonSerializer.SerializeToElement(opening);
Console.WriteLine(snapshot.GetProperty("Reserved").GetInt32());

public readonly record struct Balance(long OnHand, long Reserved);
```

The first line is `{"OnHand":12,"Reserved":5}`. The opening balance still
has zero reserved.

- A record class accepts JSON `null` and serializes a typed null reference
  as `null`. A record struct rejects JSON `null` with `JsonException`,
  including a record struct with no properties. Other inputs must be objects.
- Property names are case-sensitive after decoding escapes. For example,
  the JSON key `"\u0049d"` matches `Id`. A lowercase `id`
  is a different key. Unknown properties are ignored.
- The reader converts every matching property in input order. The last
  valid duplicate wins. An invalid value still raises `JsonException` even
  when a later duplicate is valid, as in `{"Id":false,"Id":7}`.
- Missing values use `default(T)`. Numbers become zero and booleans become
  false. Strings, arrays and record classes become null, even for unannotated
  references. A missing record struct receives a zero-initialized value.
- An incompatible value raises `JsonException`. For example, an `int`
  property rejects a quoted number, a fractional number, an out-of-range
  integer or an explicit JSON null.

### Record arrays

Use `Deserialize<T[]>` for a list of objects. This example accepts a null
element and recomputes `Available` from the stored quantity.

```csharp
using System;
using System.Text.Json;

string wire = "[{\"Code\":\"A\",\"Quantity\":5,\"Available\":false},null]";
var rows = JsonSerializer.Deserialize<Stock<string>[]>(wire);
Console.WriteLine(JsonSerializer.Serialize(rows));
Console.WriteLine(JsonSerializer.SerializeToElement(rows).GetArrayLength());

public record Stock<T>(T Code, int Quantity)
{
    public bool Available => Quantity > 0;
}
```

```text
[{"Code":"A","Quantity":5,"Available":true},null]
2
```

The reader parses the input once and converts each element in order with
the same rules as a single record. JSON `null` produces a null array for
both record classes and structs. An empty array produces an array of
length zero. Inside the array, only record classes accept null elements.
An invalid element raises `JsonException` for the whole operation. No
partial array is returned.

### Nested records

This example reads an order with a customer and an array of line items.
The compiler specializes the row type before generating the reader.

```csharp
using System;
using System.Text.Json;

string body = "{\"Buyer\":{\"Name\":\"Ada\"},\"Lines\":[{\"Qty\":2},{\"Qty\":3}]}";
var order = JsonSerializer.Deserialize<Order>(body);
Console.WriteLine(order.Buyer.Name);
Console.WriteLine(order.Lines[0].Qty + order.Lines[1].Qty);
Console.WriteLine(JsonSerializer.Serialize(order));

record Order(Customer Buyer, Line<int>[] Lines);
record Customer(string Name);
readonly record struct Line<T>(T Qty);
```

```text
Ada
5
{"Buyer":{"Name":"Ada"},"Lines":[{"Qty":2},{"Qty":3}]}
```

Nested readers share the original document index, so no child is reparsed.
Every matching property and every array element is validated, including
earlier duplicates. The writer counts each object and array toward the same
64-level limit as the reader. A cyclic graph or excessive nesting raises
`JsonException`. The format does not preserve shared object identity.

`Deserialize<T>` reports `CSXX2023` for unregistered ordinary classes and structs,
multidimensional arrays, and records with unsupported properties such as
`byte`, `uint`, `ulong` or `float`. This check includes nested properties and
public computed getters. A single unsupported property excludes the entire
containing record and its array from automatic binding. Use
`JsonElement` and construct the target type explicitly for those shapes, or register supported value `struct`s explicitly on a `JsonSerializerContext` (below).

## Source-generated `JsonSerializerContext` and `<SourceGenerator>` modules

Starting in `0.37`, CSharpX supports .NET Native AOT-compatible `System.Text.Json.Serialization.JsonSerializerContext` declarations alongside user-defined `<SourceGenerator>` plugins:

```csharp
using System;
using System.Text.Json;
using System.Text.Json.Serialization;

var metric = new MetricPoint { Timestamp = 1700000000L, Value = 42.5 };
string wire = JsonSerializer.Serialize(metric, AppJsonContext.Default.MetricPoint);
var roundTrip = JsonSerializer.Deserialize(wire, AppJsonContext.Default.MetricPoint);
Console.WriteLine(roundTrip.Value);

public struct MetricPoint
{
    public long Timestamp;
    public double Value;
}

[JsonSerializable(typeof(MetricPoint))]
public partial class AppJsonContext : JsonSerializerContext
{
}
```

- **`[JsonSerializable(typeof(T))]`**: Generates strongly typed `JsonTypeInfo<T>` properties on `ContextName.Default` with zero reflection, enabling AOT JSON serialization and deserialization for both positional `record`s and explicitly registered value `struct`s.
- **Deterministic `<SourceGenerator>` items**: Add `<SourceGenerator Include="Gen.csxx" />` (or a precompiled `wasm32-wasip1` `.wasm` generator) to `.csxxproj`. During compilation, `csxx` passes project AST and declaration metadata as JSON on standard input, caches generated `.g.csxx` outputs by SHA-256 digest under `obj/generated/`, and compiles them alongside project sources without requiring a .NET SDK or CLR.

## Validation and limits

The parser accepts one complete value with up to 64 nested arrays or objects.
It validates number syntax, escaped UTF-16 surrogate pairs and control
characters. Comments, trailing commas, unpaired surrogates and extra values
are invalid. Escaped NULs round-trip in string values and property names.

Catch `JsonException` for invalid input, type mismatches, missing properties,
invalid indexes, integer overflow in `GetInt32()` or `GetInt64()` and
non-finite floating-point results.
Syntax errors include a zero-based UTF-8 byte position. A syntactically valid
number can exceed the range of a requested numeric type. Use `GetRawText()`
when the original decimal representation matters.

`GetInt32()` and `GetInt64()` parse the original UTF-8 token directly,
without allocating a temporary string for its digits. Both require integer
syntax and check the signed range. For example, `-0` yields zero and keeps
its spelling in `GetRawText()`. Both `1.0` and `1e0` raise `JsonException`
with these getters. The same checks apply to integer record parameters.

Use the `TryGet` methods to handle numeric conversion failures without
throwing. Both `1.0` and `1e0` return `false` and write zero. Check
`ValueKind` first if the input might contain a string, null or another
non-number. For those kinds CSharpX throws `JsonException` and leaves an
existing output variable unchanged. The corresponding .NET methods throw
`InvalidOperationException`.

```csharp
using System;
using System.Text.Json;

var id = JsonElement.Parse("2147483648");
if (id.ValueKind == "Number" && !id.TryGetInt32(out var small))
{
    Console.WriteLine(small); // 0
    if (id.TryGetInt64(out var wide))
        Console.WriteLine(wide); // 2147483648
}
```

Parsing validates and counts tokens before allocating a five-integer record
per token, including property names. Input and output are buffered in memory.
The depth limit applies when parsing. Keep composed documents within that
limit if they will be parsed again. File I/O errors and memory exhaustion
follow the [native runtime rules](language.md) and do not raise `JsonException`.
