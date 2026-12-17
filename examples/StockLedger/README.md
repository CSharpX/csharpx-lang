# StockLedger

Two depots receive M8 bolts. West reserves five and ships three of those
bolts, leaving nine on hand and two reserved. Try one more reservation
at West. All transactions run in memory.

```sh
csxx run examples/StockLedger
csxx run examples/StockLedger --release -- 8
```

The default request reserves four more bolts, leaving three available.
The second request exceeds the seven available at West. The ledger declines
it without drawing from East. A quantity must be a positive 32-bit integer.

Each lookup constructs an equal `StockKey` from the depot and part number.
The dictionary matches both fields. A `with` expression copies the position
so the opening balance stays intact. Checked arithmetic detects overflow
before the new balance can replace the previous one.
