# BatchReport

Read signed integer measurements from UTF-8 files and print a JSON report.
Run from the checkout or the extracted SDK root.

```sh
csxx run examples/BatchReport --release
```

With no arguments, the program reads [east.txt](east.txt) and [west.txt](west.txt).
The two files contain six lines. One is malformed and one exceeds the
32-bit range. Only accepted values contribute to the 64-bit total.

```json
{"files":2,"accepted":4,"rejected":2,"total":42}
```

Pass file paths after `--` to replace the sample inputs.

```sh
csxx run examples/BatchReport --release -- examples/BatchReport/west.txt
```

The program starts up to eight reads at a time. `Task.WhenAll` preserves
the input order. `Task.WhenAny` races each group against one shared
30-second timer. It checks the deadline when waiting for reads. Parsing
runs synchronously and a filesystem call already in progress can outlive
the deadline. On timeout the program requests cancellation and observes
the group before exiting. The `finally` block cancels and observes the
timer.

The application returns 0 on success, 1 on file or admission failure and
2 on timeout. An unreadable file prevents a partial report. If admission
fails mid-batch the runtime drains already submitted work during shutdown.
The sample retains whole files in memory. For large inputs, account for
the decoded text and line arrays when choosing a batch size.

See [task composition](../../docs/task-composition.md) and
[asynchronous file I/O](../../docs/file-async.md).
