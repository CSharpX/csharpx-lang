# Read a packet without copying its payload

Run the example from a checkout or an extracted SDK.

```sh
csxx run examples/ByteViews --release
```

```text
63
65
True
```

The first two bytes encode the payload length. The program slices the frame,
sums the readings and writes through the original array. The view observes
the change. Slicing at the end produces a valid empty view.

The example assumes a complete frame. Truncated input fails the range or
index checks. See the [byte view guide](../../docs/byte-views.md) for the
exception types and restrictions on storage and suspension.
