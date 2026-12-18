# BatchTotals

Sum weights from JSON Lines with a 0.30 development compiler. Run the built-in
batch from the repository or SDK root with `csxx` on PATH.

```sh
csxx run examples/BatchTotals --release
```

```text
1,595.50 kg, 1 rejected
```

For your own batch, save one object per line in `readings.jsonl`.

```jsonl
{"Station":"north","Grams":1000000}
{"Station":"south","Grams":1250}
{"Station":"west","Grams":-4}
```

```sh
csxx run examples/BatchTotals --release -- readings.jsonl
```

The expected output is `1,001.25 kg, 1 rejected`. Each input must have
a nonblank station name and a positive 32-bit integer weight. Malformed
lines, null records and invalid values count as rejections. A bad path
or incorrect argument count exits with status 2.

The main task reads the entire file, so use small batches. It offers each
line to a [bounded collection](../../docs/bounded-queue.md) with eight
slots. A worker waits for lines until adding ends and the queue drains.
It deserializes the records on its own heap. Only strings cross the queue.
The enqueue timeout is ten seconds per line. A timeout ends production,
drains accepted work and exits with status 1 without printing a partial total.

The [positional pattern](../../docs/language.md#pattern-variables-and-positional-records)
binds the station and weight before the guard runs. The worker sums grams
as a `long` and converts once to kilograms for display. The [numeric
format](../../docs/numerics.md) uses invariant comma grouping and two decimal
places. It does not select a locale from the host.
