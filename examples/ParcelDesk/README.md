# ParcelDesk

Route a JSON manifest with positional records and property patterns. Run
the four built-in parcels from the SDK directory with a 0.30 development
compiler on PATH.

```sh
csxx run examples/ParcelDesk --release
```

```text
1 bike
2 van
3 depot
4 review
```

Each line starts with the one-based **input position**. A positive ID and
weight are required for automatic routing. Local parcels up to 500 grams
go by bike, heavier ones up to 20,000 grams go by van. Remote parcels up
to 20,000 grams go to the depot. Zone comparisons are case-sensitive.

Save this array as `manifest.json` in the current directory.

```json
[
  {"Id": 92, "Grams": 501, "ShipTo": {"Zone": "local"}},
  {"Id": 51, "Grams": 120, "ShipTo": null}
]
```

```sh
csxx run examples/ParcelDesk --release -- manifest.json
```

The output is `1 van` and `2 review`. Both the nested `ShipTo: { Zone: ... }`
and extended `ShipTo.Zone: ...` patterns fail safely on a null address.
Unmatched entries, including null parcels, go to manual review. The program
reads a small file in full. An invalid manifest or unreadable file exits
with status 2. See the [JSON guide](../../docs/json.md) for decoding rules
and [first run](../../docs/first-run.md) to launch the resulting executable
without the compiler.
