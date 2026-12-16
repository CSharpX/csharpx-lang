# Profiling loopback HTTP requests

Set [`CSXX_GC_PROFILE`](gc-profile.md) to a new path when starting a
server. The default `events` mode records one `type = listener` event for each
`GetContextAsync` admitted by the task scheduler. Use a separate run for
profiling. The extra clocks, slot counting and event output can affect
latency. The profile contains no request paths, headers, bodies or client
addresses. Set `CSXX_GC_PROFILE_MODE=summary` for bounded GC statistics on
long runs. That mode omits individual listener events.

Build the [concurrent API](../examples/ConcurrentApi/README.md) on macOS
or Linux. Run a single request from a second terminal using the printed
port. The server exits after the response, which closes the JSON report.

```sh
csxx build examples/ConcurrentApi --release
CSXX_GC_PROFILE=listener.json examples/ConcurrentApi/bin/Release/ConcurrentApi 8090 1 1
```

```sh
curl --http1.1 http://127.0.0.1:8090/health
```

A slot limit rejection can still have an event because the accept job
reports that failure. A scheduler rejection before job creation has no
event. A synchronous `GetContext` uses the asynchronous path only when
connection reuse is enabled. A synchronous response to an async accept
also completes its record. The profile does not cover purely synchronous
accepts.

## Reading a request

The accept job's `heap_id` identifies a request within the process. Join
`reply_heap_id` to the corresponding reply job heap when present. A
synchronous write has no reply heap. Event order follows reporting, so
sort by timestamps for a timeline. A missing stage has a JSON null
timestamp. Differences are monotonic elapsed nanoseconds and can include
scheduler delays. Short stages can have the same timestamp.

| Start | End | Meaning |
| --- | --- | --- |
| `submitted_ns` | `accepted_ns` | From submission of the native accept operation to assignment of a configured connection. This includes time waiting for a client. A reused socket enters the measurement when it becomes readable and is assigned. |
| `accepted_ns` | `read_completed_ns` | Request headers, any interim continue exchange, body and framing until the reactor publishes a complete request. |
| `read_completed_ns` | `decode_started_ns` | Wait for the completion worker to enter the native request decoder. |
| `decode_started_ns` | `decoded_ns` | Decode UTF-8, construct managed strings and the native connection handle, and release the input buffers. |
| `decoded_ns` | `delivered_ns` | Construct the managed context, publish the task and wait for the owner to consume it. |
| `delivered_ns` | `reply_submitted_ns` | Time the application holds the context before submitting its response. Includes other tasks, application queues, waits and handler work. This interval cannot isolate handler CPU time. |
| `reply_submitted_ns` | `write_started_ns` | Prepare and queue the response up to the first write attempt. |
| `write_started_ns` | `finished_ns` | First write attempt through terminal processing, including partial writes or backpressure. Successful writes only confirm local socket acceptance. |

`delivery` is `wait` for the first explicit wait or await of the context.
For `Task.WhenAll` it can be `when_all` when the result array first receives
the context. This may happen while creating an already-complete group.
`Task.WhenAny` alone selects a task. It does not consume the context.
GC adoption does not count as delivery, and repeated reads leave the first
timestamp unchanged. An unconsumed result has `delivery = none`.

`outcome` is `ok`, `capacity`, `budget`, `timeout`, `canceled`, `stopped`,
`read_error`, `decode_error`, `write_error` or `abandoned`. A valid HTTP 503
can have `outcome = ok` because the response was sent successfully.
`finished_ns` also marks failures before any write. If a response is never
submitted, its final observation can be deferred until collection or
shutdown. A stopped listener can therefore have closed its socket earlier.

| Field | Meaning |
| --- | --- |
| `capacity`, `active_slots` | Configured active slot limit and occupied count at accept admission, including outstanding accepts and this reservation when successful. Parked connections are excluded. |
| `slot` | Reusable slot index, or −1 on a capacity rejection. It is unsuitable as a request ID. |
| `request_number` | One-based request ordinal on a connection, or zero before assignment. |
| `parked` | Whether this reply returned the socket to the idle connection pool. A parked connection may close without being reused. |
| `status` | Submitted HTTP response status, including an invalid attempt. Zero if no reply was submitted. |
| `response_bytes` | Actual bytes accepted by local writes for the final response, including headers and any partial body. Excludes interim 100 Continue. |
| `body_budget`, `peak_buffered` | Listener-wide variable body budget after fixed headers, and highest simultaneous body charge observed so far. A peak includes other requests and can be repeated across rows. |
| `read_buffer_bytes` | Bytes allocated separately for this async read's header buffer and any separate body buffer. |
| `write_buffer_bytes` | Bytes allocated separately for this async response snapshot, including its headers. A synchronous reply reports zero. |

## Native buffers

In 0.26, each asynchronous operation includes 256 bytes of private
storage. A short request or response that fits there can report zero
extra buffer bytes. The reactor uses one shared 16 KiB scratch area to
keep the full receive window while reading short requests. It copies
received bytes to private storage before processing another connection.
An incoming header read that exceeds 256 bytes, including any body bytes
received with it, gets a separate 16 KiB buffer. A later body read can
use remaining space after the headers. A larger body gets a separate
allocation of its declared length.

The two buffer fields count successful extra allocations, including
those on requests that later fail. They exclude the operations themselves,
the shared scratch area, managed objects, allocator overhead and kernel
buffers. Their sum across requests measures cumulative allocation volume.
Use OS measurements for process memory. The [buffer budget](http-server.md#buffer-budgets)
still charges the entire declared upload or encoded response body, even
when the operation needs no extra allocation.

Run `cargo test --test listener_profile concurrent_reuse` to check 32
persistent connections through small uploads, a wave that occupies the
entire body budget and another round of small uploads. The test checks
each response and the allocation counts at the 256-byte and 16 KiB
header boundaries.

## Example analysis

This prints successful requests with a measured application interval.
Filter on the transport outcome and the HTTP status separately when
calculating application success rates.

```python
import json

with open("listener.json", encoding="utf-8") as f:
    report = json.load(f)
for row in report["events"]:
    if row["type"] != "listener" or row["outcome"] != "ok":
        continue
    start = row["delivered_ns"]
    end = row["reply_submitted_ns"]
    if start is not None and end is not None:
        print(row["heap_id"], row["status"], (end - start) / 1e6, "ms",
              row["response_bytes"], "wire bytes")
```

Use the [scheduled-arrival benchmark](listener-capacity.md) for client
latency. Server timestamps cannot recover when a client intended to send a
request or how long it waited in the OS listen queue before acceptance.
