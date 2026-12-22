# Native SQLite

CSharpX includes a small synchronous `System.Data.Sqlite` API.
The compiler emits direct calls to a native SQLite bridge. A program that
does not use this API has no SQLite library dependency. The protocol uses
database file paths, SQL text, positional parameters and string results.

The [visit counter](../examples/Sqlite/Program.csxx) persists a change in
one transaction. The [REST example](../examples/StoreApi/README.md) uses
SQLite for concurrent requests, including conditional updates.

## Try a query

```csharp
using System;
using System.Data.Sqlite;

using var db = new SqliteConnection(":memory:");
db.Open();
db.Execute("CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT NOT NULL)");
db.Execute("INSERT INTO notes(body) VALUES (?)", ["Ada's notebook"]);
long id = db.LastInsertRowId;

string body = db.ExecuteScalar("SELECT body FROM notes WHERE id = ?", [$"{id}"]);
Console.WriteLine(body);
string[,] rows = db.Query("SELECT id, body FROM notes ORDER BY id");
for (int i = 0; i < rows.GetLength(0); i++)
    Console.WriteLine($"{rows[i, 0]} - {rows[i, 1]}");
```

Use a file path in place of `":memory:"` to keep the database across
processes. The connection opens an existing file or creates a new one.
Parent directories must already exist. Relative paths resolve against the
process working directory. The constructor rejects null or empty paths.
`Open()` rejects embedded NUL and the `file:` URI prefix.

## Connections and commands

| Member | Behavior |
| --- | --- |
| `Open()` | Opens the database, sets a busy timeout and enables foreign keys. |
| `BusyTimeoutMilliseconds` | Read at open. The default is 5,000. Zero disables waiting on a busy database. Negative values fail at open. |
| `CacheStatements` | Optional per-connection statement reuse since 0.28. Defaults to false. Read on each command. |
| `IsOpen` | True after opening until close or disposal. |
| `Execute(sql)` | Accepts a statement with no result columns. Returns the number of direct row changes for an INSERT, UPDATE or DELETE. Ordinary schema and transaction commands return zero. |
| `LastInsertRowId` | The connection's last insert row ID after a successful statement, as a signed 64-bit value. Closing resets the property to zero. A row ID alone does not confirm a commit. |
| `ExecuteScalar(sql)` | Returns the first column of the first row as text. No row and SQL NULL both map to null. |
| `Query(sql)` | Returns a `string[,]` from a read-only statement. `GetLength(0)` counts rows and `GetLength(1)` counts columns, even when the result is empty. |
| `Close()` | Releases the connection and rolls back an uncommitted transaction. The same object may be opened again. |
| `Dispose()` | Closes permanently. Repeated close and disposal are safe. |

All three command methods have a second overload with a `string[]`
parameter. Each anonymous `?` placeholder binds one value in order.
A null element binds SQL NULL. Other values bind as text using explicit
UTF-8 byte lengths. SQLite applies the target column's affinity. Use
`CAST(? AS INTEGER)` when a numeric expression has no column to supply
that affinity. Named and numbered placeholders and parameter count
mismatches are rejected. Results preserve empty strings and SQL NULL
as separate values. Convert BLOBs explicitly, for example with `hex(data)`.

Use trusted SQL templates and bind all external values. Parameters cannot
supply identifiers or SQL syntax. Each call accepts one statement with
an optional terminal semicolon and trailing whitespace. This check is
not a sandbox for untrusted SQL. By default a prepared statement is
finalized before the call returns, including on failure. Query cells remain
valid after closing because each result is copied to the calling heap.

## Reusing prepared statements

For a connection that runs a small set of trusted templates repeatedly,
set `db.CacheStatements = true;`. The cache holds up to 12 prepared
statements per connection, replacing entries in insertion order. Keys
match the complete SQL text, including whitespace, up to 256 UTF-8 bytes.
The bridge recognizes an initial uppercase `SELECT`, `INSERT`, `UPDATE`
or `DELETE` with bound parameters and the transaction keywords `BEGIN`,
`COMMIT`, `SAVEPOINT`, `RELEASE` and `ROLLBACK`. Other leading keywords,
including schema changes and pragmas, flush the cache and run uncached.
Use parameters even when the cache is enabled. Literal text in templates
can remain in memory until eviction or close.

Each execution checks the requested result shape and binds fresh values.
Before reuse the bridge resets the cursor and clears every binding. A
failed statement is discarded. The next command with caching disabled or
closing the connection releases cached statements. Closing also rolls back
uncommitted changes. The entry and key limits do not cap the memory SQLite
can use to compile a statement. The [StoreApi measurements](latency.md)
use a separate summary profile to check reuse and SQL call durations.

## Transactions and concurrency

Use `using var` to release the connection along every exit path. For a
transaction that outlives one command, run `BEGIN IMMEDIATE`, issue the
commands on the same connection and finish with `COMMIT`. If an error
is caught and the connection will be reused, roll back the active
transaction before reusing it. Closing on scope exit also rolls back
pending work. No automatic transaction replay is performed.

```csharp
using System;
using System.Data.Sqlite;

try
{
    using var db = new SqliteConnection("visits.db");
    db.BusyTimeoutMilliseconds = 1000;
    db.Open();
    db.Execute("BEGIN IMMEDIATE");
    db.Execute("CREATE TABLE IF NOT EXISTS visits(name TEXT)");
    db.Execute("INSERT INTO visits(name) VALUES (?)", ["Ada"]);
    db.Execute("COMMIT");
}
catch (SqliteException error)
{
    Console.Error.WriteLine($"SQLite error {error.SqliteErrorCode} - {error.Message}");
    return 1;
}
return 0;
```

A connection has one owner. The compiler rejects passing it as an async
argument or capturing it in `Task.Run`. Pass the file path and open a
connection in each worker. A suspended task can resume on another thread
with its private heap. SQLite uses serialized connections. The explicit
close path and the collector share the same idempotent native cleanup.
[StoreApi](../examples/StoreApi/README.md) keeps one connection on a
dedicated task between writes. It transfers only values through channels.
On a failed transaction, closing the handle rolls back uncommitted work
before a subsequent operation opens another connection.

Keep write transactions short. Avoid waiting for other tasks while holding
a write lock. For a file database with concurrent readers, set
`PRAGMA journal_mode=WAL` through `ExecuteScalar` during initialization
and check the returned mode. Keep the database and SQLite sidecar files
on a supported local filesystem. Only one writer can commit at a time.

Choose the [SQLite synchronization level](https://sqlite.org/pragma.html#pragma_synchronous)
on each connection. A separate writer does not inherit the anchor's
setting. StoreApi requires WAL with FULL or EXTRA on every open, including
recovery after a failed commit. The general-purpose `SqliteConnection`
continues to use the system SQLite default. A successful process restart
cannot establish that a device preserves acknowledged writes through
power loss.

Database calls and busy waits occupy their calling thread. Run database
work outside the HTTP accept loop and limit concurrent writers. For
long-running services, plan for overload, database backups, migrations,
disk space and access control. The built-in driver has no connection pool, async
database driver, query cancellation or streaming reader.

## Errors and bounds

`SqliteException.Message` contains a diagnostic. `SqliteErrorCode` carries
the primary SQLite result code or the corresponding bridge validation
code. Common examples include busy (5), cannot open (14), result too large
(18), constraint failure (19), unsupported result type or malformed UTF-8
(20), invalid command shape (21) and parameter mismatch (25). Bad
arguments and connection state use the standard argument, invalid operation
and disposed-object exceptions.

SQL text is limited to 1 MiB and cannot contain NUL. SQLite's length limit
for strings and encoded rows is capped at 8 MiB. A materialized query
accepts at most 65,536 cells and 8 MiB of result text. Use a deterministic
`ORDER BY` and bounded pages for large tables. These bounds do not cap
SQLite's total memory use or execution time.

## Slow call diagnostics

From 0.29, setting `CSXX_SQLITE_TAIL=1` before launch enables bounded
diagnostics. On normal shutdown, after workers have joined, the runtime
writes one `CSharpX SQLite: ` line to standard error. It contains schema 1
JSON with six groups based on the first uppercase keyword. SELECT maps to
`read`, INSERT, UPDATE and DELETE to `write`, BEGIN and COMMIT to `begin`
and `commit`, and SAVEPOINT, RELEASE and ROLLBACK to `control`. Unrecognized
forms, including leading comments or lowercase keywords, go to `other`.
The trace has one optional group, `checkpoint`, for calls using the exact
text `PRAGMA wal_checkpoint(PASSIVE)`. Automatic checkpoints inside SQLite
remain part of the enclosing call. The GC summary still groups this PRAGMA
under `other` and the statement cache still excludes it.

Each group stores a count, earliest monotonic start, cumulative time,
count over 100 ms and up to 32 intervals ordered by descending duration.
An interval is `[start_ns, duration_ns]`. COMMIT adds the most recent
explicit BEGIN start and attempted write count on that connection. Those
two fields describe the simple uppercase transactions in StoreApi. They
do not track implicit transactions, rollback semantics or successful rows.
Timestamps share the native monotonic clock and have no wall-clock epoch.

Timing covers the command bridge, including bindings, result conversion,
lock waits and storage synchronization. It excludes connection setup and
application queues. The trace keeps fixed-size numeric records in memory
and performs no per-command file writes. It records no SQL text, bound
values, paths or result data. It changes no SQLite settings. Timing and
aggregation add overhead. The switch defaults to off and is independent
of GC profiling. See [same-run HTTP correlation](../benchmarks/backend-soak/README.md#same-run-sqlite-timing)
for the loopback workload.

## Native dependencies

- macOS uses the SQLite header and library in the system SDK.
- Linux requires SQLite development headers and the library at build time.
  On Ubuntu, install `libsqlite3-dev`. The resulting application uses the
  system shared library.
- Windows loads the system copy of [winsqlite3.dll](https://learn.microsoft.com/en-us/uwp/win32-and-com/win32-extension-apis).
  If the library or a required export is missing, opening fails with a
  `SqliteException`.

The SQLite build must support threads. SQL features depend on the installed
SQLite version. Use `db.ExecuteScalar("SELECT sqlite_version()")` to inspect it.
From a compiler checkout, run `cargo test --locked --test sqlite` to exercise
persistence, binding, limits, concurrency and error handling.
