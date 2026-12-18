# RecordStress

Run a small order ledger with four producers and one consumer. Each producer
sends batches of eight orders through a bounded channel with three slots.
The channel carries JSON strings. Each heap owns its own record arrays.
The consumer alone updates the dictionary. Producers use an interlocked
counter to close the writer after the last producer exits.

```sh
csxx run examples/RecordStress --release -- 4
```

The optional cycle count is 1 through 64. Four cycles print this line.

```text
Verified 1024 orders, 32 keys, 1536 net units, 302592 cents.
```

The program first cancels a pending read on an empty channel. It then
checks the order ID, payload and sequence within each store, including
non-ASCII and escaped product names. Different stores can interleave.
A return uses a `with` copy of a generic readonly record struct. A computed
getter checks the signed units. A mutable record struct accumulates totals
for each key. The final pass checks every key against the known eight-order
pattern and verifies a second JSON round trip.

For a collection stress run, set `CSXX_GC_STRESS=1` and use a small cycle
count. Compare `CSXX_WORKERS=1` and `CSXX_WORKERS=4`. Worker count does
not change the expected result. See [task ownership](../../docs/tasks.md)
and [record JSON](../../docs/json.md#positional-records) for the supported
boundaries.
