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
| `GetInt32()`, `GetInt64()`, `GetDouble()` | A number of the requested width. Integer access requires integer syntax. |

Object lookup scans the properties. Array indexing walks preceding siblings.
Prefer `foreach` over `EnumerateArray()` or `EnumerateObject()` for a full pass.
These methods allocate arrays and skip nested subtrees using the index.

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
| `float` | Yes | No | Yes |
| `JsonElement` | Yes | Yes | Already an element |
| `bool[]`, `int[]`, `long[]`, `double[]`, `string[]`, `JsonElement[]` | Yes | Yes | No |
| `Dictionary<string, string>`, `Dictionary<string, JsonElement>` | Yes | Yes | No |

- Supply an explicit type argument to `Deserialize<T>`. The compiler checks
  the supported types and selects a concrete method. This preview has no
  reflection-based class binding, serializer options or custom converters.
- A typed null reference serializes as `null`. To select a string overload,
  use a variable declared as `string`. JSON null deserializes to null for
  strings, arrays and dictionaries. It remains an element for `JsonElement`.
- Dictionary reads keep the last value for each name. String dictionaries
  require every value to be a string or null. Use an element dictionary for
  mixed values. Serializing an element preserves its raw source text.
- `SerializeToElement` serializes a primitive and parses the resulting value.
  It is useful for constructing heterogeneous objects without manual quoting.

## Validation and limits

The parser accepts one complete value with up to 64 nested arrays or objects.
It validates number syntax, escaped UTF-16 surrogate pairs and control
characters. Comments, trailing commas, unpaired surrogates and extra values
are invalid. Escaped NULs round-trip in string values and property names.

Catch `JsonException` for invalid input, type mismatches, missing properties,
invalid indexes, integer overflow and non-finite floating-point results.
Syntax errors include a zero-based UTF-8 byte position. A syntactically valid
number can exceed the range of a requested numeric type. Use `GetRawText()`
when the original decimal representation matters.

Parsing validates and counts tokens before allocating a five-integer record
per token, including property names. Input and output are buffered in memory.
The depth limit applies when parsing. Keep composed documents within that
limit if they will be parsed again. File I/O errors and memory exhaustion
follow the [native runtime rules](language.md) and do not raise `JsonException`.
