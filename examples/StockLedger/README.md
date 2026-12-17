# StockLedger

Two depots receive M8 bolts. West reserves five and ships three of those
bolts, leaving nine on hand and two reserved. Try one more reservation
at West. All transactions run in memory.

```sh
csxx run examples/StockLedger
csxx run examples/StockLedger --release -- 8
csxx run examples/StockLedger --release -- --summary 5
```

The default request reserves four more bolts, leaving three available.
The second request exceeds the seven available at West. The ledger declines
it without drawing from East. A quantity must be a positive 32-bit integer.

Each lookup constructs an equal `StockKey` from the depot and part number.
The dictionary matches both fields. A `with` expression copies the position
so the opening balance stays intact. Checked arithmetic detects overflow
before the new balance can replace the previous one. The final loop
deconstructs each position into `onHand` and `held` in declaration order.

Use `--summary` before the optional quantity to aggregate the same part
across depots. The loop deconstructs the dictionary entries, checks the
part number and updates a value-type accumulator. The totals are
independent of dictionary iteration order. The third command prints

```text
West opened with 12 on hand and 0 reserved.
SKU M8    On hand   17 Reserved    7 Available   10
```
