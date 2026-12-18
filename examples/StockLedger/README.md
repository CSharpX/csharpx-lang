# StockLedger

Two depots receive M8 bolts. West reserves five and ships three of those
bolts, leaving nine on hand and two reserved. Try one more reservation
at West. All transactions run in memory.

```sh
csxx run examples/StockLedger
csxx run examples/StockLedger --release -- 8
csxx run examples/StockLedger --release -- --summary 5
csxx run examples/StockLedger --release -- --summary 8
```

The default request reserves four more bolts, leaving three available.
The second request exceeds the seven available at West. The ledger declines
it without drawing from East. A quantity must be a positive 32-bit integer.

The dictionary uses two positional record classes, `StockKey` and `Position`.
Each lookup constructs an equal `StockKey` from the depot and part number.
The dictionary matches both fields. A `with` expression copies the position
so the opening balance stays intact. Checked arithmetic detects overflow
before the new balance can replace the previous one. The final loop
deconstructs each position into `onHand` and `held` in declaration order.

Use `--summary` before the optional quantity to aggregate one part across
depots. The loop deconstructs each dictionary entry and adds matching
positions to a `readonly record struct Totals(long OnHand, long Reserved)`.
Each `with` expression produces a new value. The final deconstruction
gives the two 64-bit counts used to calculate availability.

The third command reserves five more bolts and prints

```text
West opened with 12 on hand and 0 reserved.
SKU M8    On hand   17 Reserved    7 Available   10
```

The last command requests eight bolts at West. The reservation fails,
leaving two reserved and fifteen available across both depots.

For a machine-readable result, use `--json` in place of `--summary`.
The program writes one `StockSnapshot` record struct to standard output.

```sh
csxx run examples/StockLedger --release -- --json 5
```

```json
{"Sku":"M8","Accepted":true,"OnHand":17,"Reserved":7,"Available":10}
```

A declined reservation returns the previous balance with `Accepted` set to
`false`. An invalid quantity exits with status 2 and writes only to standard error.
