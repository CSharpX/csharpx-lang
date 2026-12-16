# PostgreSQL in CSharpX 0.27

`System.Data.Postgres` is an optional CSharpX library for native programs.
It uses [libpq](https://www.postgresql.org/docs/current/libpq.html) directly.
The API is specific to this preview. It does not implement ADO.NET or
Npgsql. Building the compiler or an application requires no PostgreSQL
headers. The first `Open()` needs a thread-safe libpq 5 shared library.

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

using var db = new PostgresConnection("", 4);
db.Open();
db.Execute("CREATE TEMP TABLE shipments (id bigint PRIMARY KEY, label text)");
using (var tx = db.BeginTransaction())
{
    db.Execute("INSERT INTO shipments VALUES ($1, $2)", new string[] { "7", "queued" });
    int changed = db.Execute("UPDATE shipments SET label=$1 WHERE id=$2",
        new string[] { "sent", "7" });
    if (changed != 1) throw new InvalidOperationException("Shipment missing.");
    tx.Commit();
}
Console.WriteLine(db.ExecuteScalar("SELECT label FROM shipments WHERE id=$1",
    new string[] { "7" }));
```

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
inside each worker. Database calls, including connect, reset and transaction
control, **block the calling thread**. Use a bounded number of workers.
Configure `PGCONNECT_TIMEOUT` and server-side statement and lock timeouts for
the workload. This version has no asynchronous query cancellation.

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
  unknown. Reconcile by application key before retrying. The provider
  never automatically replays a statement.
- `new PostgresConnection(connectionString)` opens an independent session.
  Passing a second argument from 1 to 128 opts into **one process-wide
  pool**. The limit includes connecting, resetting and idle sessions.
  Other connection strings and capacities cannot silently share the pool.
  Keep the environment and role configuration stable for the pool lifetime.
  Independently opened connections are outside this limit.
- `Open()` borrows an idle connection or creates one. Exhaustion fails
  immediately with `53300`. There is no queue, wait timeout, background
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
[fixture](../tests/native/postgres.csxx) runs under both Debug and Release,
with normal GC on one worker and forced collection on four. It verifies
parameter binding, SQLSTATE, failed and completed transactions, session
reuse by backend PID, cleanup, concurrent workers and result limits.
[Compiler tests](../tests/postgres.rs) cover invalid usage and unavailable
libpq without a running server.
