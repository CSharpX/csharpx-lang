# FileHash

Calculate the Adler-32 checksum of each input file. The program reads original
bytes and reuses a 64 KiB array. It does not interpret text, strip a BOM or
load entire files. Adler-32 is a checksum for detecting accidental changes.

From the checkout or SDK root, run the built-in `Wikipedia` byte sample.

```sh
csxx run examples/FileHash --release
```

The expected checksum is `300286872`. Supply paths after `--` to process
your own files, including images, empty files and arbitrary binary data.

```sh
csxx run examples/FileHash --release -- examples/BatchReport/east.txt examples/BatchReport/west.txt
```

Each success prints a decimal checksum and the input path. A file error
goes to standard error and processing continues. The program exits with
status 1 if any file failed. Each iteration releases its file with `using`.

See [binary streams](../../docs/streams.md) for resource lifetime and
[measurements](../../docs/performance.md) for the comparison against a
whole-file byte array.
