# CapacityApi

Run a bounded loopback service with a fixed response and an integer JSON
workload. Use it to measure how the number of active requests affects
throughput, tail latency and rejection. Both workloads use the same
[asynchronous listener](../../docs/http-server.md) and scheduler.

## Try it

From a source checkout or extracted SDK, start this server in one terminal.

```sh
csxx run examples/CapacityApi --release -- 8090 8 1
```

In another terminal, run the following requests.

```sh
curl -i http://127.0.0.1:8090/fixed
curl -i -H 'Content-Type: application/json' -d '[7,-3,38]' http://127.0.0.1:8090/sum
curl -i -d '' http://127.0.0.1:8090/stop
```

The responses contain `ok`, `{"count":3,"sum":42}` and `bye`. The server
exits after draining outstanding work. Each curl invocation above opens a
new connection. To see two replies on a single connection, make both
requests in one curl invocation before stopping the server.

```sh
curl -iv http://127.0.0.1:8090/fixed http://127.0.0.1:8090/health
```

[Program.csxx](Program.csxx) accepts up to three positional arguments.

| Argument | Default | Meaning |
| --- | --- | --- |
| Port | 0 | Bind to IPv4 loopback. Zero asks the OS to assign a port. Read the actual address from the startup line. |
| Slots | 8 | Admit 1 to 16 active application requests. |
| Keep-Alive | 0 | Zero closes each connection after its response. One permits sequential HTTP/1.1 reuse. The client can still request closure. |

## Workloads and overload

- `GET /fixed` returns HTTP 200 with the two ASCII bytes `ok`.
- `POST /sum` sends the immutable body to a worker. A JSON array of 1 to
  4,096 signed 32-bit integers gives HTTP 200 with a compact JSON object
  containing the count and a signed 64-bit sum. Invalid input gives
  HTTP 400 and `invalid`. A declared body over 65,536 bytes exceeds the
  listener limit and is rejected before dispatch.
- Other method and path combinations outside the controls below return
  HTTP 404 with `missing`. Matching includes the raw query string.
- When all application slots are occupied, a newly decoded workload
  request gets HTTP 503 with `busy` and `Connection: close`. There is no
  additional application waiting queue.

[CapacityServer.csxx](CapacityServer.csxx) owns the listener handles and
tracks a fixed set of exchanges. Each exchange holds one pending accept,
worker operation, timer or response write. An admitted request counts
against its slot until the owner observes the final write or failure.
A worker never receives the response handle.

There are `slots + 1` exchanges. The extra exchange can return a rejection
or run a control request. A partial upload or slow write can occupy any
exchange. If all exchanges are occupied, a new client may wait in the OS
backlog or time out before receiving any HTTP status. The listener's
connection table is fixed at 128 to keep the idle pool independent of
the workload slot count. An idle connection can stay open up to 15 seconds.
The request limit per connection is 1,000,000. A separate 15-second
deadline covers each accept and read, with a fresh deadline for the reply.

## Exercise admission and recovery

Start the service with one slot, then issue `GET /hold` in a second
terminal. From a third terminal, wait for `GET /waiting` to report `1`.
Now `GET /fixed` returns 503 while `GET /health` still returns 200.
Send `POST /release` and let the first request finish. Retry `GET /fixed`
to see the service recover.

| Route | Behavior |
| --- | --- |
| `GET /hold` | Occupy one application slot using a cancellable timer. Return `released` on cancellation or `expired` after 30 seconds. |
| `GET /waiting` | Return the number of pending hold operations. |
| `POST /release` | Cancel the current group of timers and return `released`. |
| `GET /health` | Return `ok` even when the application slots are occupied. |
| `POST /stop` | Cancel pending reads and timers, acknowledge with `bye` and close the control connection. Drain admitted work and writes before exiting. |

The last four controls bypass application admission. The process has
no authentication. Keep this example on loopback. Its measurements apply
only to a local HTTP/1.1 workload with small buffered requests.

From the source checkout, build the compiler and run the functional
checks independently of any timed measurements.

```sh
cargo build --release --locked
python3 tools/verify_capacity_api.py --compiler target/release/csxx
python3 benchmarks/listener_capacity.py --compiler target/release/csxx --smoke --output target/quick-check.json
```

The verifier fills 1, 2, 4, 8 and 16 slots with one compute worker and
stress GC, verifies 503 responses and checks recovery and shutdown.
The smoke run checks the load generator. Use longer measured runs and
inspect the client calibration before reporting sustainable throughput.
