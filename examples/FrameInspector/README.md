# FrameInspector

FrameInspector reads the first 33 bytes of a PNG, verifies the signature and
IHDR checksum, and estimates how many bytes a tightly packed RGBA buffer would
need at 16 bits per channel. It does not decode pixels, allocate that buffer,
or validate the rest of the file.

From this directory, run the built-in sample and its tests.

```sh
csxx run
csxx test
```

The sample prints

```text
1920 x 1080
IHDR CRC32 E8D3C143
RGBA16 buffer 16588800 bytes
```

To inspect a file, pass its path after `--`.

```sh
csxx run --release -- /path/to/image.png
```

The program reads big-endian `uint` values from a `ReadOnlySpan<byte>` and
computes CRC-32 over a slice of the same array. The buffer size calculation
widens the width to `ulong` before multiplying. A `checked` expression catches
dimensions that would wrap the 64-bit byte count. Input and overflow errors
go to standard error and return exit code 1. Extra arguments return 2.
