# ConcurrentApi

Run an in-memory measurement service on IPv4 loopback. Clients post a batch
of signed readings, retrieve the summary by ID, or wait for the next
creation event. A consumer can wait before the producer connects, even
with a single compute worker.

## Try four requests

From a checkout or extracted SDK with `csxx` on the path, run this in one
terminal.

```sh
csxx run examples/ConcurrentApi --release -- 8090 4
```

Run the following commands in another terminal.

```sh
csxx run examples/Http -- http://127.0.0.1:8090/reports "[7,-2,12]"
csxx run examples/Http -- http://127.0.0.1:8090/reports/1
csxx run examples/Http -- http://127.0.0.1:8090/events/next "{}"
csxx run examples/Http -- http://127.0.0.1:8090/health
```

The first request returns HTTP 201. The next two return HTTP 200 with
the same JSON object. The fourth shows the counters, then the service exits.

```json
{"id":1,"count":3,"sum":17,"min":-2,"max":12}
```

For an interactive session, omit the request count. With the server on
port 8090, run these commands together in a shell that supports background
jobs. The event consumer and producer receive the same summary when the
queue starts empty.

```sh
curl -sS -X POST -d '' http://127.0.0.1:8090/events/next &
curl -sS -H 'Content-Type: application/json' -d '[3,5,8]' http://127.0.0.1:8090/reports
wait
```

## Request contract

| Route | Behavior |
| --- | --- |
| `POST /reports` | Supply a JSON array of 1–4,096 signed 32-bit integers. A successful request creates a summary with a 64-bit sum and returns 201. An invalid array returns 400. Input exceeding 65,536 UTF-16 code units returns 413 after transport decoding. |
| `GET /reports/{id}` | Return a summary by its positive decimal ID without leading zeroes. Only the last 128 summaries remain available. Missing or expired IDs return 404. |
| `POST /events/next` | Consume a single queued summary. The body is ignored. An empty queue suspends the request for up to two seconds, subject to scheduling delay. Returns 200 on delivery, 204 without a body on timeout, or 503 if admitting another wait would use the last slot. |
| `GET /health` | Return `ok`, the total number of published reports, outstanding event waits and dropped event count. |

Methods and raw paths match exactly. Unknown routes return 404. Sending
GET to a POST route or POST to a GET resource returns 405 with the allowed
method in the `Allow` header. The service accepts a JSON body regardless
of its media type. Validation begins after the listener accepts the HTTP
framing. A malformed frame or a timed-out read can close the connection
without a JSON response.

## Concurrency and lifetime

`ConcurrentApi [port [positive-request-count [slots]]]` defaults to port zero,
unlimited requests and eight slots. Read the actual port from the startup
line. Choose 1–16 slots. One slot serializes requests and rejects waits
when the event queue is empty. The listener uses a 15-second deadline per
accept and a separate deadline per write. Failed accepts are replaced.
A complete request counts toward the limit even if the peer disconnects
during the response. The server drains admitted work before a normal exit
at the limit. Interrupt an unlimited run to stop it.

[Program.csxx](Program.csxx) keeps a task per slot and waits for the next
completion with `Task.WhenAny`. Each slot moves between accepting, computing
and writing. [Exchange.csxx](Exchange.csxx) routes requests and awaits event
delivery. [Report.csxx](Report.csxx) computes a summary on a worker and
stores it on the owner heap. IDs increase in publication order. The listener,
response handles and mutable history stay on the owner.

A bounded `Channel<string>` holds up to 32 creation events. A full queue
drops the new event and increments `dropped`. The report remains in history.
Consumers compete for messages. Delivery order across concurrent connections
may differ from publication order. A client disconnect can lose an event
already claimed by its handler. At timeout, the handler cancels the pending
read and still returns an item if delivery won the race.

This sample has no persistence, authentication or TLS. Use it only for local
experiments with non-sensitive data. The [listener guide](../../docs/http-server.md)
covers protocol limits. In a source checkout, run the integration checks and
the optional throughput comparison below. Select `ConcurrentApi.exe` on Windows.

```sh
csxx build examples/ConcurrentApi --release
python3 tools/verify_concurrent_api.py examples/ConcurrentApi/bin/Release/ConcurrentApi
python3 benchmarks/concurrent_api.py --compiler target/release/csxx --output target/api.json
```

The benchmark builds one Release executable. Eight clients send identical
sets of 128 POSTs, each carrying 2,048 integers. With four compute workers,
it alternates one and eight request slots for six rounds. It checks all
summaries and unique IDs, and reports the median throughput and per-round
latency percentiles. The timer covers connection setup through response
reading. It excludes process start, warm-up requests, validation and shutdown.
The loopback client, HTTP connection costs and CPU contention affect these
measurements. See the JSON output for raw timings and the input digest.
