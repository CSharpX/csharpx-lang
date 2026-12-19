# Search a request log row

Run `csxx run examples/ByteSearch --release` from the repository or SDK root.
This example uses a small UTF-8 fixture so it needs no input file.

```text
Route bytes 18
XXH32 3682637423
```

The [byte range scan](../../docs/byte-views.md#searching-and-parsing-byte-spans)
locates the first control byte. The program requires a tab after a nonempty
route and computes XXH32 over the preceding bytes. Neither the slice nor
the hash requires a copy. A real table must still compare keys on a hash
match. The example scans one field and does not validate the rest of the row.
