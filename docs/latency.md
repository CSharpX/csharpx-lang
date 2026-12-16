# StoreApi latency under contention

The [0.26 CI run](https://github.com/CSharpX/csharpx-lang/actions/runs/49719437351)
at `bed63dc` checked the same 79,200 responses in each Windows GC mode.
All 1,200 waves per mode exceeded the 100 ms work budget. The client P99
bucket ended at 46 ms. Passing the correctness checks does not establish a
latency target. The runner stretches the workload when the service falls
behind. Inspect `slow_waves`, duration and client latency together.

## Reducing work on the critical path

In 0.26 a mutation kept the writer permit until its result arrived. Every
successful mutation required its own SQLite commit. Readers opened and
closed a connection for each lookup. Storage synchronization, connection
setup and waiting behind earlier writers all contribute to end-to-end
latency. A request histogram alone cannot attribute stalls to one cause.

The [0.27 service](../examples/StoreApi/Notes.csxx) uses two bounded queues.
One private connection serves lookups and another serves writes. Handlers
reserve a reply in FIFO order before releasing admission. Each handler can
have at most one command outstanding. The input capacity covers all slots.
One buffered reply suffices because only the current sender can have
submitted a command without yet registering its read. A disconnected client
cannot give its reply to the next handler.

The writer starts a `BEGIN IMMEDIATE` transaction for the first complete
command. It consumes up to 15 more complete commands that are already
available. It never sleeps or suspends to fill a group. The original WAL
and synchronization settings stay in effect. This bounds group size while
allowing several mutations to share one commit. Waiting for other members
can add latency, particularly with few clients or fast storage. One slow
lookup can delay other lookups on the single reader.

- A busy timeout on the initial `BEGIN` affects the first command. Other
  queued commands still have their own opportunity to acquire the lock.
- A later mutation gets a savepoint. A rejected statement or silently
  skipped write rolls back to that savepoint. A stale revision or missing
  note returns the corresponding conflict or missing response.
- If a savepoint is lost, or the final commit fails, all members already
  consumed in that group get HTTP 503. Closing the handle discards any
  uncommitted work. Recovery opens a fresh connection. No operation gets
  replayed automatically. A failed or lost reply can still have an
  ambiguous outcome.
- Successful write replies are sent only after commit. Reads on the
  independent connection cannot observe provisional results.

## Reproduce a paired comparison

Use a fresh checkout and output directory. Both variants use the same
compiler and routing sources. Only the two StoreApi source files change.
The native applications build with `--release --no-cache`. Use Git Bash
on Windows and replace `python3` with `python` if necessary.

```sh
cargo build --locked --release
cargo test --locked --test store_writer
mkdir -p target/latency/examples/CSharpX.Routing
git archive bed63dc examples/StoreApi | tar -x -C target/latency
cp examples/CSharpX.Routing/*.csxx* target/latency/examples/CSharpX.Routing/
python3 -B benchmarks/store_compare.py --baseline target/latency --output target/paired-8.json
python3 -B benchmarks/store_compare.py --baseline target/latency --clients 32 --slots 64 --records 1024 --output target/paired-32.json
python3 -B benchmarks/backend_soak.py --seconds 120 --summary --max-wal-mib 32 --output target/waves.json
```

The [paired driver](../benchmarks/store_compare.py) uses four workers,
fresh databases and persistent sockets. It alternates the order over 12
rounds. Each sample warms with eight requests per client and then times
2,048 or 4,096 operations. It checks every response, the final sequence,
the empty table and integrity. Compare medians of per-round percentiles.
This is a closed-loop CRUD workload. The separate [paced
driver](../benchmarks/backend-soak/README.md) also races a shared revision
and checks intentional error responses. Its timings include client
scheduling. CI hosts vary, so report their results separately.

On pushes to main the Windows job checks out only StoreApi from `bed63dc`,
adds the current routing library and builds both programs with the same
compiler. The `store-paired-windows` artifact retains all 12 alternating
pairs for eight clients. Treat these as same-run application comparisons.
Runner load, scheduling and disk behavior still vary. A noisy throughput
or P99 estimate does not replace correctness and durability checks.

The [regression fixture](../tests/native/store_writer.csxx) preloads 35
mutations to exercise the grouping bound independently of worker scheduling.
It forces statement failures, silently skipped writes with trigger side
effects, a deferred constraint failure at commit and loss of a transaction.
The service verifier also checks that an unreadable row cannot poison the
next reader or return another caller's data.
