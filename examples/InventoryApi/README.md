# InventoryApi

A single-product reservation service with 64 units of stock. The native server
and [client](../InventoryClient/README.md) use IPv4 loopback. Use a disposable
SQLite file on a local filesystem with WAL support. On Ubuntu install the
SQLite and libcurl development headers first.

```sh
csxx run examples/InventoryApi --release -- stock.db 8091
```

In another terminal, run the following commands against a fresh database.

```sh
csxx run examples/InventoryClient --release -- 8091 7 3
csxx run examples/InventoryClient --release -- 8091 7 3
csxx run examples/InventoryClient --release -- 8091
csxx run examples/InventoryClient --release -- 8091 7 --cancel
csxx run examples/InventoryClient --release -- 8091 7
csxx run examples/InventoryClient --release -- 8091
```

The first two calls return `{"id":7,"quantity":3,"state":"reserved"}`.
There are 61 available units. Cancellation restores the count to 64. Stop
with Ctrl+C and restart with the same file. Key 7 stays cancelled even if
a delayed copy of the original request arrives.

## Contract

| Request | Result |
| --- | --- |
| `GET /health` | Process liveness only. |
| `GET /stock` | Current available count. |
| `PUT /reservations/7` with `{"quantity":3}` | 201 on creation. Repeating the quantity returns 200 and the current record. A different quantity for that key returns 409. |
| `GET /reservations/7` | 200 with quantity and state, or 404 if absent. |
| `DELETE /reservations/7` | 204 for either a new or repeated cancellation, 404 if absent. |

Use a positive decimal `long` key without a sign or leading zeros. Invalid keys
return 404. Quantities must be JSON integers in 1–64. Missing, extra and
duplicate fields return 400. The listener drops bodies over 4 KiB before
dispatch. Insufficient stock returns 409 without claiming the key. A later
retry can succeed after other reservations are cancelled.

PUT and DELETE share one permit in a [bounded channel](../../docs/channels.md).
When a write is in progress, other writers suspend before opening SQLite.
Waiting requests still occupy listener slots. GET requests skip the channel.
Each writer returns the permit after closing its connection, including
when a failed transaction rolls back.

The permit coordinates this server process only. SQLite serializes
writers with `BEGIN IMMEDIATE`. The stock update and the reservation
change commit together. Each required mutation must affect exactly one
row. A trigger that silently skips a mutation causes rollback and HTTP
503. A failed debit returns 409 only if the same transaction confirms
insufficient stock. Other storage errors return 503. After
a lost reply or a transient failure, look up the same key and retry the
same payload with bounded backoff. Never mint a second key for the retry.

## Operating limits

`InventoryApi DATABASE [port [request-count [slots]]]` defaults to an
ephemeral port, unlimited requests and 64 slots. Set a positive request
count to drain after that many decoded requests. Slots range from 1 to 128.
The listener budgets 32 KiB of transport credit per slot. Requests and
idle connections time out after 15 seconds. Each handler uses a dedicated
connection with a 1.5 second busy timeout. SQLite calls block a worker.

There is no authentication, TLS, key expiry, disk quota or distributed lock.
Cancelled records consume disk space indefinitely. Use a separate database
per test. Read the [stability checks](../../docs/backend-stability.md)
before interpreting the concurrency results.

## Verify contention and recovery

Run these checks from a source checkout with Python 3. On Windows use
`python` and append `.exe` to the executable path.

```sh
csxx build examples/InventoryApi --release
python3 -B tools/verify_inventory_api.py examples/InventoryApi/bin/Release/InventoryApi --clients 128
python3 -B tools/verify_inventory_api.py examples/InventoryApi/bin/Release/InventoryApi --clients 128 --normal
```

The verifier uses temporary databases and IPv4 loopback. The first run
forces frequent collections. The second uses the normal GC schedule.
Both check duplicate submissions, stock exhaustion and transaction rollback.
The verifier injects `RAISE(IGNORE)` at the debit, reservation insert,
cancellation and stock restoration. Each failure must preserve both tables
and release the permit for the next request.

The contention check starts eight writes with two workers and leaves a
ninth listener slot for reads. A separate SQLite connection holds a write
lock and changes stock without committing. After a writer times out with
503, the service must still return the committed stock and answer a health
probe while the lock is held. Once the lock is released, one waiting
request creates the reservation and retries return the same record.

The verifier then observes a second commit through SQLite, discards the
unread HTTP response and kills the server. A new server must recover the
same reservation from the WAL. Sixteen concurrent retries and cancellations
race on that key. The final audit checks both reservation states, the exact
stock count and SQLite integrity.
