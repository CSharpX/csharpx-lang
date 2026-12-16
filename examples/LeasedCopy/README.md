# Copy and verify with one pooled buffer

Run from a CSharpX 0.22 checkout or a writable copy of the SDK.

```sh
csxx run examples/LeasedCopy --release
```

This copies two 64 KiB blocks and a one-byte tail between memory streams.
Expected output

```text
Verified 131073 bytes with one pooled buffer
```

To copy an existing file, provide a source and a **new** destination.

```sh
csxx run examples/LeasedCopy --release -- input.bin copy.bin
```

The program rents at least 128 KiB once and slices the rental into two
windows. It waits for each write before refilling the first window. After
flushing it rewinds both streams, reads the destination into the second
window and compares each byte in a synchronous helper. Only the bytes
actually read participate in a write or comparison. The owner remains
alive through verification and stream cleanup.

Use stable, seekable inputs. An existing destination is left untouched.
An interrupted copy can leave a partial file. A successful comparison
checks the data visible through the streams and makes no durability
guarantee. Exit code 2 indicates incorrect arguments and 1 reports a
copy or verification error.

See [asynchronous memory and stream lifetimes](../../docs/stream-memory.md).
