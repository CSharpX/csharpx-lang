# SQLite visit counter

Run these commands from a checkout or extracted SDK. Choose a new database
path for a fresh counter.

```sh
csxx run examples/Sqlite -- visits.db
csxx run examples/Sqlite -- visits.db
csxx run examples/Sqlite -- visits.db "Ada's notebook"
```

The output on successive runs is shown below.

```text
sample = 1
sample = 2
Ada's notebook = 1
```

With no arguments the program uses a transient in-memory database. A file
path persists the counts. An optional second argument chooses the label.
The [program](Program.csxx) binds that label as data. The update, optional
insert and read run inside a single write transaction. If a statement
fails, disposing the connection rolls back the pending changes.

See the [SQLite guide](../../docs/sqlite.md) for platform requirements,
query limits and worker ownership.
