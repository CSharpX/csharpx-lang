# NotesClient

Use two terminals in a checkout or a preview SDK. Start the [local service](../StoreApi/README.md)
in the first terminal with a fresh disposable database.

```sh
csxx run examples/StoreApi --release -- notes.db 8090
```

Create a note in the second terminal. Eight editors try to change revision
one. The client expects one HTTP 200, seven 409 conflicts and a GET that
returns the winning edit at revision two. The winner can change between runs.

```sh
csxx run examples/NotesClient --release -- 8090
```

Restart the server using the same file and read the note by ID. A fresh
database assigns ID 1. Substitute the printed ID if the database already
contained notes.

```sh
csxx run examples/NotesClient --release -- 8090 1
```

An explicit `--delete` after the ID reads its current revision, deletes that
revision and verifies a subsequent 404. Use this only with disposable notes.
If another editor changes the note between reading and deleting, the server
rejects the stale deletion.

```sh
csxx run examples/NotesClient --release -- 8090 1 --delete
```

The client accepts a loopback port. It uses the native [HTTP client](../../docs/http-async.md),
JSON and `Task.WhenAll`, with no database connection of its own.
