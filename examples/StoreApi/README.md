# StoreApi

StoreApi is a persistent JSON notes service on IPv4 loopback. It uses
[CSharpX.Routing](../../docs/routing.md), an asynchronous
[HTTP listener](../../docs/http-server.md) with HTTP/1.1 Keep-Alive and a
[SQLite database](../../docs/sqlite.md) in write-ahead logging mode.

## Try it

From the repository or an extracted SDK, start the service with a fresh
local database file in a writable directory. The following command serves
exactly two requests on port 8090 and drains the replies before exit.

```sh
csxx run examples/StoreApi --release -- notes.db 8090 2
```

In a second terminal, create and read the first note.

```sh
curl -sS -H "Content-Type: application/json" -d '{"text":"Review"}' http://127.0.0.1:8090/notes
curl -sS http://127.0.0.1:8090/notes/1
```

Both responses contain the stored record.

```json
{"id":1,"text":"Review","revision":1}
```

Restart the application with the same database and a new port. Omit the
request limit to serve until interrupted.

```sh
csxx run examples/StoreApi --release -- notes.db 8091
```

Read the note again, update it, then delete revision two. The final
request returns HTTP 204 with an empty body.

```sh
curl -sS http://127.0.0.1:8091/notes/1
curl -sS -X PUT -H "Content-Type: application/json" -d '{"text":"Done","revision":1}' http://127.0.0.1:8091/notes/1
curl -i -X DELETE "http://127.0.0.1:8091/notes/1?revision=2"
```

## Contract

| Endpoint | Successful response |
| --- | --- |
| `GET /health` | 200 with `{"ok":true}`. This is a process liveness check. |
| `POST /notes` | 201 with the created note. Supply a JSON object containing only `text`. |
| `GET /notes/{id}` | 200 with the current note. |
| `PUT /notes/{id}` | 200 with the updated note. Supply `text` and the current integer `revision`. |
| `DELETE /notes/{id}?revision=N` | 204 after deleting the matching revision. |

IDs are positive, canonical decimal integers. The database assigns them
and never reuses a deleted ID. Each new note starts at revision one.
Updates increment the revision. A stale update or deletion returns 409.
Read the current note before deciding how to retry. A missing record
returns 404. An unsupported route method returns 405 with an `Allow` header.

The listener closes a request over 65,536 bytes before reading the full
body. For a request within the transport limit, a create or update body
over 16,384 UTF-16 code units returns 413 after decoding. The service
accepts JSON regardless of media type. A note
must contain 1–2,048 UTF-16 code units with at least one non-whitespace
character. Invalid JSON, unexpected or duplicate object keys and invalid
revisions return 400. Database errors return 503 without exposing SQL or
local paths. A suppressed insert cannot reuse a previous row ID. An update
or deletion that affects no rows despite a matching revision also returns
503. Use the supplied schema. Triggers that rewrite rows are unsupported.
The response to a dropped connection can be lost after commit.
Creating a note again can create a duplicate.

## Scheduling and storage

`StoreApi DATABASE [port [request-count [slots]]]` chooses a free port by
default. Zero requests means unlimited service. The default is 32 active
slots, configurable from 1 to 1,024. Read the bound URL at startup.
The listener uses 15-second read, write and idle timeouts and accepts up to
1,000 requests per persistent connection.

The [entry point](Program.csxx) holds an anchor connection for the lifetime
of the service. Two long-lived [tasks](Notes.csxx) open their own
connections on demand. One handles reads and the other handles writes.
A suspended task can move to a different worker without sharing its
connection. A slow lookup can delay other reads. Readers bypass the
writer queue and see the last committed version.

Both tasks opt into [prepared statement reuse](../../docs/sqlite.md#reusing-prepared-statements).
Each connection keeps its own bounded cache. Values are bound for each call
and cleared before reuse.

The anchor enables WAL before creating the schema. The anchor, writer,
reader and optional checkpoint connection require at least
[`synchronous=FULL`](https://sqlite.org/pragma.html#pragma_synchronous).
Every worker checks WAL when it opens or reopens its own connection.
StoreApi sets FULL explicitly, even if the handle already reports FULL,
and keeps EXTRA when selected. The check after setting the mode matters
when an existing database switches to WAL. The initial reading may still
reflect a rollback-journal default before the first schema access. It rejects an unknown mode or level. These checks happen before
the first transaction on a handle. The library-wide defaults are unchanged.
The additional WAL sync can increase commit latency on systems that
previously used NORMAL. The storage must honor flush requests.

Each queue has a one-slot permit. A writer sends three nullable strings
(ID, text and revision), registers the matching reply and returns the
permit in `finally` before awaiting the result. A reader does the same
with a canonical positive 64-bit ID. The queues have room for one
command per listener slot.
Closing admission after the final request lets both tasks dispose their
connections before process exit.

For a valid GET with an available permit, [`MapGetReply`](../../docs/routing.md#waiting-for-a-string-reply)
lets the listener slot track the channel read directly. The slot registers
the reply before returning the permit. The reader still runs a bound SELECT
for every lookup, including repeated IDs. It returns JSON, null for a
missing row, or an empty string for a database error. The listener maps
those results to 200, 404 and 503 once the reply is ready. An occupied
permit sends the request through the ordinary async handler. A raw ID
such as `01` or `+1` still returns 404 without submitting a query.

The writer can [commit up to 16 queued commands](../../docs/latency.md)
in one `BEGIN IMMEDIATE` transaction. On slow storage, it can wait once
before opening a transaction to let concurrent writes share one flush.
The writer measures the last 16 successful commits that changed at least
one row. It needs a full history with at least 12 commits taking 3 ms or
longer before it considers waiting. Groups containing only conflicts or
missing records leave this history unchanged.

When 12 or more complete commands are ready, the writer drains the queue
immediately up to the 16-command limit. Committing a group of 12 or more
also disables waiting for 50 ms, even if the next group is smaller.
Otherwise, the writer needs at least two complete commands or a previous
multi-command commit less than 50 ms ago. A single-command commit clears
that burst hint. The optional `await Task.Delay(2)` releases the worker.
A rejected timer or a wait of at least 4 ms disables the timer for the
next 64 groups. The scheduler can wake the writer late. An individual
request can take longer even if the burst requires fewer commits.

### Experimental wait policy

Pass `--steady-wait` as the fifth argument to opt into a stricter rule
for starting the 2 ms delay. This is an unverified experiment for storage
whose commit times fluctuate around 3 ms. It leaves the default rule
above in place when the flag is absent.

```sh
csxx run examples/StoreApi --release -- notes.db 8091 0 64 --steady-wait
```

The experimental policy requires 16 consecutive changed commits of at
least 3 ms each to enable waiting. Waiting remains eligible with 12 to
15 slow commits in the rolling window. Dropping below 12 disables it
until another full slow window. All existing queue, cooldown and saturation
checks still apply. Choose at most one of `--steady-wait`, `--burst-wait`,
`--drain-ready` and `--passive-checkpoint`. No switch can shorten a flush
already in progress.

### Experimental queue draining

```sh
csxx run examples/StoreApi --release -- notes.db 8091 0 64 --drain-ready
```

This policy limits the usual 2 ms timer to at most three complete
commands, including the current one. A single insert still requires a
recent multi-command commit within 50 ms. The current command and any
peeked second ID must be inserts. A conditional third command can still
wait. A failed transaction,
a group of at least 12 commands or a measured COMMIT of at least 8 ms
suppresses this timer for 50 ms after publishing replies. The usual slow
history and cooldown checks still apply. No new timer is added.

After the first statement succeeds, the sole reader counts complete
commands in the FIFO. It can process that many without recounting after
each one. Producers can only append. The writer refreshes the count if it
exhausts that prefix before reaching 16 commands. It never reserves unseen
commands or waits for another field inside the transaction. A failure can
therefore leave the unread suffix for a new transaction. The same savepoint,
FULL or EXTRA sync, checkpoint and reply rules apply. See the
[evaluation protocol](../../docs/latency.md#testing-queue-draining-in-034)
before drawing conclusions about performance.

### Experimental insert bursts

```sh
csxx run examples/StoreApi --release -- notes.db 8091 0 64 --burst-wait
```

This opt-in policy keeps the usual 2 ms rule. When that rule declines,
the writer may request **one 1 ms timer before BEGIN**. It requires all
of the following conditions.

* Three to five complete commands are ready, including the current one.
  Both the current and the next ID indicate inserts. The writer only
  peeks at the next ID. A conditional change farther back can still wait.
* A completed observation interval of at least 40 ms and less than
  100 ms reached 900 committed inserts per second. The most recent
  group had multiple members and ended less than 50 ms ago.
* At least 12 of the last 16 eligible commits took 2 ms or longer.
  The regular cooldown and saturation checks permit a delay.

A failed member, an update or delete, a commit taking at least 50 ms,
a batch of at least 12 commands or an observation interval reaching
100 ms clears the burst history. The usual timer rule remains independent.
Both rules share the 64-group cooldown after timer rejection or a wait
of at least 4 ms. The writer never combines the two delays. The timer
can resume late. Commit, reply and checkpoint ordering stay unchanged.
See the [evaluation protocol](../../docs/latency.md#testing-guarded-insert-bursts-in-033)
before drawing conclusions about Windows write latency.

### Transaction outcomes

The writer never waits for more work inside a transaction. Each
subsequent command has a savepoint. A local statement
failure can return 503 without aborting its neighbors. Losing the transaction
or failing the final commit fails all replies in that group with 503 and
discards the connection. The service never retries a failed write.
An external process can still hold the database lock. Each SQLite call
is synchronous on a worker with a 1,000 ms busy timeout. Waiting requests
consume listener slots. Total queue time can exceed the busy timeout.

Keep the database and its SQLite side files on a writable local filesystem.
Use a new database dedicated to this example. The service has no schema
migration, access control, TLS, rate limiting, backups or public binding.
Other local processes can connect. Use non-sensitive test data only.

### Optional WAL maintenance

To try background checkpoints, provide the port, request count and slots
before the final switch.

```sh
csxx run examples/StoreApi --release -- notes.db 8091 0 64 --passive-checkpoint
```

After each 256 successful commits that changed the database, the writer
publishes the replies and signals a maintenance task through a one-entry
channel. A full channel coalesces signals. The task owns a separate SQLite
connection with zero busy timeout and runs `PRAGMA wal_checkpoint(PASSIVE)`.
The writer never waits for a checkpoint before acknowledging a transaction.
On shutdown the writer completes the channel and joins the task.

Normal automatic checkpoints and synchronization stay enabled. The service
continues with those defaults if no task slot is available. A maintenance
error closes its connection until the next signal. The task still uses
the same worker pool. It can delay other work on a single worker. A reader
holding an old snapshot can prevent WAL reclamation. Monitor WAL size and
read duration even with this switch.

See the [fixed-rate test](../../docs/latency.md#fixed-rate-writes)
to compare scheduled latency with and without the option.

## Reproduce the checks

From a source checkout, run the following commands. Append `.exe` to the
application and compiler names on Windows.

```sh
csxx build examples/StoreApi --release
python3 tools/verify_store_api.py examples/StoreApi/bin/Release/StoreApi
python3 benchmarks/store_api.py --compiler target/release/csxx --output target/store.json
```

The verifier uses private test databases. It checks repeated requests over
one socket, recovery after forcibly stopping its own test process, stale
revisions, lock contention and recovery, a race between 32 updates to the
same revision, persistence across restarts and SQLite integrity. A separate
single-worker run interleaves 16 concurrent inserts with injected failures
and checks every returned ID and text against SQLite. See the
[performance guide](../../docs/performance.md) for the paired comparison.

The benchmark compares explicit connection close with Keep-Alive on the
same Release binary. It alternates modes over six rounds with fresh
databases, four workers, 32 slots and eight Python clients. Each mode warms
up with 32 requests, then creates, updates, reads and deletes 128 notes
for 512 measured requests. The client checks that reused sockets stay open
and that every close ends a connection. It verifies record contents and
database integrity after timing. Throughput includes connection setup,
SQLite transactions, parsing each generated ID and client scheduling.
Individual latency samples span request submission through reading the
response. Results depend on local filesystem, networking and CPU load.
