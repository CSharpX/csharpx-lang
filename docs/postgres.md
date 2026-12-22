# Native PostgreSQL pools and async queries

`System.Data.Postgres` is an optional CSharpX library for native programs.
It uses [libpq](https://www.postgresql.org/docs/current/libpq.html) directly.
The API is specific to this preview. It does not implement ADO.NET or
Npgsql. Building the compiler or an application requires no PostgreSQL
headers. The first `Open()` or `OpenAsync()` needs a thread-safe libpq 5
shared library. Use libpq 17 or later for server-side cancellation.

## Local setup

Use an absolute path in `CSXX_LIBPQ` to select a trusted installation of
`libpq.so.5` on Linux, `libpq.5.dylib` on macOS, or `libpq.dll` on Windows.
Windows requires an absolute drive path. Place the dependencies of the DLL
beside it or in the Windows system directory. Unix can also resolve the
versioned library name through the platform loader if the variable is unset.

An empty connection string selects the standard [libpq defaults](https://www.postgresql.org/docs/current/libpq-envars.html).
Set `PGHOST`, `PGPORT`, `PGDATABASE` and `PGUSER`. For password authentication,
use a [password file](https://www.postgresql.org/docs/current/libpq-pgpass.html)
with the appropriate permissions. Keep credentials out of source files,
command lines and logs. An explicit connection string uses libpq syntax.
For remote databases, configure server identity verification with
[`sslmode=verify-full` and a trusted CA](https://www.postgresql.org/docs/current/libpq-ssl.html)
in a TLS-enabled libpq installation. The disposable cluster test uses
local loopback only and does not verify remote TLS.

## Example

This example uses a temporary table in one session, a pool of four
connections and a transaction containing two dependent statements.

```csharp
using System;
using System.Data.Postgres;
using System.Threading;

var stop = new CancellationTokenSource();
await using var db = new PostgresConnection("options='-c statement_timeout=5000'", 4);
await db.OpenAsync(3000, stop.Token);
await db.ExecuteAsync("CREATE TEMP TABLE shipments (id bigint PRIMARY KEY, label text)", stop.Token);
await using (var tx = await db.BeginTransactionAsync(stop.Token))
{
    await db.ExecuteAsync("INSERT INTO shipments VALUES ($1, $2)",
        new string[] { "7", "queued" }, stop.Token);
    int changed = await db.ExecuteAsync("UPDATE shipments SET label=$1 WHERE id=$2",
        new string[] { "sent", "7" }, stop.Token);
    if (changed != 1) throw new InvalidOperationException("Shipment missing.");
    await tx.CommitAsync(stop.Token);
}
Console.WriteLine(await db.ExecuteScalarAsync("SELECT label FROM shipments WHERE id=$1",
    new string[] { "7" }, stop.Token));
```

### Async I/O and cancellation

Use `OpenAsync()`, `BeginTransactionAsync()`, `ExecuteAsync(sql)`,
`ExecuteScalarAsync(sql)`, `QueryAsync(sql)`, `CommitAsync()` and
`RollbackAsync()` with an optional final `CancellationToken`. A query's
optional parameter array goes before the token. Results are `Task<int>`,
`Task<string>` and `Task<string[,]>` for the three query methods.
Use `CloseAsync()` for a reusable connection object or `await using` for
asynchronous disposal. Dispose and close run cleanup without a caller token.

- One process-wide reactor polls libpq sockets for readiness, including
  [connect](https://www.postgresql.org/docs/current/libpq-connect.html),
  [prepare, describe, execution](https://www.postgresql.org/docs/current/libpq-async.html),
  transaction control, rollback and session reset. SQL and parameters are
  copied before submission. Native handle ownership survives suspension and
  abandoned tasks. A worker builds each managed result in a private heap.
  There is no thread per query. One blocked SQL statement can coexist with
  unrelated tasks on a single compute worker.
- Use an explicit `hostaddr` or numeric address to avoid possible blocking
  name resolution during connection setup. Local configuration, certificate
  and password file access, authentication and CPU work inside libpq can
  still delay the reactor. Keep sessions scoped to one owner. A second
  operation on a busy connection throws `InvalidOperationException`.
  Await each operation before reusing or disposing its connection.
- `OpenAsync(int timeout)` sets one **millisecond** deadline for pool wait
  and connection establishment. It defaults to 15,000 ms and must be
  positive. The libpq `connect_timeout` setting applies to synchronous
  opens. Pool exhaustion queues up to 128 asynchronous borrowers in order.
  An expired pool wait or full queue reports `53300`, while a connect
  timeout reports `08001`. Reset has a separate five-second budget.
  A process admits up to 512 pending PostgreSQL operations, also subject
  to the [task scheduler's limits](tasks.md).
- Cancellation before submission skips the operation. Cancelling an open
  removes the waiter or drops its connecting session. Once a command is in
  flight, cancellation raises `OperationCanceledException` and retires the
  session. Reopen before issuing another command. Dropping a connection
  rolls back its uncommitted transaction once the server sees the disconnect.
- With **libpq 17 or later**, the reactor also attempts a
  [nonblocking cancel request](https://www.postgresql.org/docs/current/libpq-cancel.html)
  over a separate socket for up to one second. With older clients the driver
  only disconnects. A running statement may continue on the server. The
  client library version determines this capability independently of the
  server version. Set server-side `statement_timeout` and `lock_timeout`.
  Cancellation can race with completion, including COMMIT and autocommit
  writes. A canceled task does not prove a write was undone. Reconcile by
  application key before retrying. No SQL is automatically replayed.

### Commands and values

- `Execute(sql)` returns an `int` count for commands that report affected
  rows and zero for commands such as table creation. `ExecuteScalar(sql)`
  reads the first column of the first row, or null on an empty result or
  SQL NULL. `Query(sql)` returns a rectangular `string[,]`, preserving
  the column count on zero rows. Both support `RETURNING`.
- Every method accepts an optional `string[]` argument. Bind positional
  values with `$1`, `$2` and so on. A null entry binds SQL NULL. Values
  are sent separately from SQL as text. PostgreSQL infers types. Use
  explicit casts such as `$1::bigint` where needed. Parameters cannot
  stand in for identifiers. Use trusted SQL templates.
- The provider [prepares and describes](https://www.postgresql.org/docs/current/libpq-exec.html)
  a single unnamed statement before executing it. A wrong parameter count
  or a command/result shape mismatch fails before the mutation. Preparing
  and describing a statement adds round trips.
- Start SQL with a supported keyword. The preview accepts SELECT, VALUES,
  TABLE, WITH, INSERT, UPDATE, DELETE, MERGE, CREATE, ALTER, DROP, TRUNCATE,
  SHOW, SET, RESET, EXPLAIN, LOCK, ANALYZE, VACUUM, REFRESH, REINDEX,
  COMMENT, GRANT and REVOKE. Leading comments, transaction control via
  SQL, COPY, binary transport, streaming to callers, notifications and
  stored procedure calls are unsupported. Keep client encoding at UTF-8.
- No embedded NUL is allowed in SQL, connection strings or values. The
  connection string must be shorter than 64 KiB. SQL is limited to
  1 MiB, parameters to 65,535 and 8 MiB combined. Each result permits
  65,536 cells and 8 MiB of UTF-8 field data, including the rows consumed
  by `ExecuteScalar`. [Single-row mode](https://www.postgresql.org/docs/current/libpq-single-row-mode.html)
  limits the result accumulated by the driver. PostgreSQL can still send
  a single large row into native memory. Bound query size on the server.
  A budget failure retires the connection and does not return partial rows.

### Transactions, failures and pool ownership

Each connection belongs to one task heap. A suspended task may keep its
own connection and transaction across `await`. Create a separate connection
inside each worker. Synchronous calls, including `Open()`, `Close()`,
`Dispose()` and transaction control, **block the calling thread**.
The synchronous and asynchronous APIs share the same pool and can be used
sequentially on the same connection.

- `BeginTransaction()` starts a block at the server default isolation level.
  Nested transactions are rejected. Commands on that connection enlist
  automatically. `Commit()` and `Rollback()` complete the active scope.
  Disposing an unfinished scope rolls back, including on exception unwind.
  Closing a connection invalidates its outstanding transaction. An expired
  scope cannot commit a new transaction after reopening.
- `PostgresException.SqlState` reports the five-character server code when
  available. Messages intentionally omit server details, parameter data
  and connection strings. Examples include `23505` for unique violations,
  `25P02` for a failed transaction rolled back by COMMIT and `54000` for
  result limits. A connection failure can leave the result of a commit
  unknown.
- `new PostgresConnection(connectionString)` opens an independent session.
  Passing a second argument from 1 to 128 opts into **one process-wide
  pool**. The limit includes connecting, resetting and idle sessions.
  Other connection strings and capacities cannot silently share the pool.
  Keep the environment and role configuration stable for the pool lifetime.
  Independently opened connections are outside this limit.
- `Open()` borrows an idle connection or creates one. Exhaustion fails
  immediately with `53300` for synchronous callers. There is no background
  health check or idle eviction. A stale backend can fail the next command.
- `Close()` or `Dispose()` rolls back pending work and runs
  [DISCARD ALL](https://www.postgresql.org/docs/current/sql-discard.html)
  before reuse. This clears temporary tables, prepared statements and
  session settings. A broken connection, a failed reset or a handle
  abandoned to GC is dropped. Dispose leases promptly. The GC does not
  guarantee when an abandoned slot becomes available.
- `PostgresConnection.ClearPool()` returns false if a lease is active.
  Drain and clear the pool before changing its settings. Conflicting
  configuration returns `55000`. Normal process shutdown closes idle
  connections after the workers join.

## Live verification

Use a source checkout and a local PostgreSQL installation including
`initdb`, `pg_ctl`, `postgres`, `psql` and libpq. Run under an ordinary
user account. The harness creates a temporary cluster with a generated
password, starts the server on IPv4 loopback, runs the fixture and shuts
the server down. Supply `--bindir /path/to/postgres/bin` before `--` if
the installation is outside the detected directories.

```sh
cargo build --locked --release
python3 -B tools/with_postgres.py -- python3 -B tools/verify_postgres.py --compiler target/release/csxx
```

Use `python` and `target/release/csxx.exe` on Windows. The
[synchronous fixture](../tests/native/postgres.csxx) and
[async fixture](../tests/native/postgres_async.csxx) run under Debug and Release,
with normal GC on one worker and forced collection on four. They verify
parameter binding, SQLSTATE, failed and completed transactions, session
reuse by backend PID, cleanup, concurrent workers and result limits.
The async fixture fills the pool queue, cancels pending borrowers and
observes a real blocked query through a second connection. When the
selected client exposes the new cancel API it also checks that transaction
locks disappear before the blocking session releases its lock.
[Compiler tests](../tests/postgres.rs) cover invalid usage and unavailable
libpq without a running server.
