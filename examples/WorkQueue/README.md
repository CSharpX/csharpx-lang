# WorkQueue

Four tasks drain a [concurrent queue](../../docs/concurrent-queue.md) of
order lines and compute a total in cents. Run the example from the repository
or SDK root with the preview compiler on your path.

```sh
csxx run examples/WorkQueue --release
```

The sample input has three valid orders, a malformed row and a negative price.

```text
Accepted 3, rejected 2, total 3000 cents
```

Pass one argument per order to replace the sample. Each argument contains
a quantity from 1 to 1,000 and a unit price from 0 to 1,000,000 cents,
separated by a comma. Both fields must be integers. The bounds keep each
product in the signed 32-bit range and the total in a signed 64-bit value.

```sh
csxx run examples/WorkQueue --release -- 4,125 1,499 2,0 bad
```

This run reports three accepted lines, one rejection and 999 cents. The
program returns 1 if every line was rejected and 0 otherwise.

All orders are enqueued before the consumers start. Each successful
`TryDequeue` transfers one line to one task. The tasks keep private
subtotals and use `Interlocked.Increment` for the shared rejection count.
The final result is deterministic even when one worker handles the whole
queue. The example uses in-memory input and requires no network service.
