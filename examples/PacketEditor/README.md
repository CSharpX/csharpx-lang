# In-place sensor packet editor

Run this example from an extracted 0.21 SDK or a matching source checkout.
It formats a small sample payload, verifies the frame and extracts the
original bytes. All processing happens locally.

```sh
csxx run examples/PacketEditor --release
csxx test examples/PacketEditor
```

The built-in sample prints

```text
Frame 43580600017F80FEFF62
Payload 00017F80FEFF
```

Supply up to 255 decimal byte values to try your own payload.

```sh
csxx run examples/PacketEditor --release -- 1 2 3
```

This prints `Frame 4358030102035C` and `Payload 010203`. An invalid argument
or an oversized payload exits with status 2.

## Frame layout

| Offset | Contents |
| --- | --- |
| 0–1 | Magic bytes `43 58` in hexadecimal |
| 2 | Unsigned payload length N |
| 3 through N + 2 | N payload bytes |
| N + 3 | Additive checksum that makes the low byte of the frame sum zero |

The format belongs to this example. The checksum can miss changes that
cancel each other out. It provides no authentication.

[Program.csxx](Program.csxx) allocates a 259-byte stack buffer once.
`Wrap` checks capacity before shifting the payload right by three bytes
and writing the header and checksum. `Unwrap` checks the whole frame
before shifting left and clearing the last four bytes. These copies may
overlap, so copying one byte at a time in the wrong direction would
destroy unread bytes.

A `ReadOnlySpan<byte>` observes mutations to the same storage. Each helper
uses its view synchronously and returns a length or a byte. No copy of the
view survives the call. The tests cover empty and maximum payloads, an
undersized destination and corruption before decoding.
