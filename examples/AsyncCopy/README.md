# AsyncCopy

Copy a binary file with a reusable 64 KiB buffer. The program waits for
each write before reading into that buffer again. Short reads and the
last partial block use the count returned by `ReadAsync`.

## Run without touching any data files

From the checkout or SDK root, run the built-in memory stream example.

```sh
csxx run examples/AsyncCopy --release
```

The example generates two full blocks and a five-byte tail, copies them,
then checks every byte of the result. The expected output is

```text
Verified 131077 bytes in memory
```

## Copy a file

Pass the source and a fresh destination path after `--`.

```sh
csxx run examples/AsyncCopy --release -- examples/BatchReport/east.txt east-copy.txt
```

The file path runs the same transfer loop on two file streams. It preserves
all bytes, including embedded zeros and any byte order mark. It calls
`FlushAsync` and exits the two `await using` scopes before printing the total
byte count. The source and destination each stay open for one transfer.

`File.Open(path, FileMode.CreateNew)` creates the destination exclusively.
An existing destination, including an empty file or the source itself, causes
the copy to fail without overwriting it. If two copies race for the same new
destination, only one can create it. An I/O error after creation can leave a
partial file. Inspect it before retrying with a fresh path.

Exit status is 0 on success, 1 for a copy or verification failure and 2 for
an invalid argument count. Errors go to standard error.

See [streams and disposal](../../docs/streams.md) for the supported operations
and resource lifetime rules.
