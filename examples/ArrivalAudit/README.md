# ArrivalAudit

Read raw fixed-rate StoreApi reports and emit one JSON record per file in
argument order. Run from the repository or SDK root with the path to a trial.

```sh
csxx run examples/ArrivalAudit --release -- trial.json
```

Save this small example as `trial.json` to try it without running a server.

```json
{
  "schema": 1, "complete": true, "verified": true,
  "settings": {"clients": 1, "rate": 2, "seconds": 1},
  "columns": ["due_ns", "release_ns", "issue_ns", "end_ns", "client", "result", "note_id"],
  "rows": [
    [0, 0, 0, 500000010, 0, "ok", 2],
    [500000000, 500000000, 500000011, 500000020, 0, "ok", 3]
  ]
}
```

At 500 ms, one request is waiting and one is in flight. The first reply
arrives 10 ns later. Both scheduled percentiles are 500,000,010 ns.

- `P99Ns` and `P999Ns` use nearest rank on reply time minus scheduled time.
  `DispatchP99Ns` measures time from schedule to issue.
- `Peak` counts released requests still waiting to be issued. `PeakNs` marks
  the first maximum, after grouping simultaneous events. `InFlightAtPeak`
  counts issued requests awaiting a reply then. All three are zero if no
  request waited. The three gap fields measure adjacent events in time order.
- If a SQLite trace is present, the last three fields describe the longest
  recorded COMMIT in the measured window, its batch size and its end time
  relative to the start. A batch of zero means no measured sample was found.

Pass individual schema 1 reports, excluding aggregate verdicts. The reader
checks the flags, column layout, event ordering, client reuse and unique
acknowledgments. The harness must still verify the database and the original
evidence. The program reads one file at a time, keeps the document in memory
and sorts timestamp arrays in place. It drops references to rows as it reads
them. For exact P99 and P99.9 it retains only the largest
`floor(count / 100) + 1` delays in each of two heaps. A full sort of the
scheduled or dispatch delays is unnecessary.

The program accepts up to 250,000 rows per file,
128 clients, 50,000 arrivals per second and 3,600 seconds. Invalid input
stops the run with exit code 2. Earlier output lines remain valid.
