# Native HTTP and HTTPS services

[StoreApi](../examples/StoreApi/README.md) combines [persistent connections](#persistent-connections),
[route handlers](routing.md) and [native SQLite](sqlite.md) in a local notes service.
[ConcurrentApi](../examples/ConcurrentApi/README.md) runs an in-memory JSON
service. It accepts multiple requests, computes summaries
on workers and publishes events over a bounded [channel](channels.md).
See [asynchronous requests](#asynchronous-requests) for the programming model.

## HTTPS

Call `listener.StartHttps(port, chainPath, keyPath)` in place of `Start(port)`.
Use a PEM certificate chain with the leaf first and a matching unencrypted
PEM private key. Protect the key with filesystem permissions. A bad key,
certificate or missing TLS provider fails startup. There is no HTTP fallback.
A client must still validate the certificate and address.

The server loads OpenSSL 3 when requested. Set `CSXX_LIBSSL` to the absolute
path of the trusted library. Windows requires this setting and a matching
libcrypto beside the DLL. On Unix the loader otherwise looks for
`libssl.so.3` or `libssl.3.dylib`. The minimum protocol is TLS 1.2.
The reactor handles nonblocking handshakes and encrypted HTTP/1.1 I/O.
Synchronous calls wait for the reactor. OpenSSL session buffers and native
allocator overhead are outside `MaxBufferedBytes`. Connections during a
handshake consume listener slots. Size the timeout and slot budget accordingly.

[OrdersApi](../examples/OrdersApi/README.md) combines HTTPS, [request
authentication](middleware.md) and [PostgreSQL transactions](postgres.md).
Both default overloads bind to `127.0.0.1`. The HTTPS-only overload
`StartHttps(address, port, chainPath, keyPath)` accepts a literal IPv4 address,
including `0.0.0.0` for all interfaces. Choose it explicitly. Plain HTTP always
stays on loopback. Client certificates and HTTP/2 are unsupported.

`ReloadCertificate(chainPath, keyPath)` loads a replacement context. A
failure throws `HttpListenerException` and preserves the old context.
Existing TLS sessions continue. `BeginDrain()` stops new work and retires
pending reads while keeping response handles valid. `IsDraining` remains
true until `Stop()`. `GetBufferedBytes()` reports the current listener
buffer charge. `HttpListener.EnableShutdownSignals()` installs process-wide
handlers and `HttpListener.IsShutdownRequested()` exposes a sticky flag.
See [service operations](service-operations.md) for signal and lifetime details.

## Sequential example

The [Api project](../examples/Api/Program.csxx) runs a small, sequential
HTTP/1.1 service on IPv4 loopback. It uses the CSharpX `System.Net` subset,
the built-in JSON reader and a native socket transport. The server alone
needs only the host SDK and Clang. The separate HTTP client uses libcurl on
Unix or WinHTTP on Windows.

## Run both programs

From a source checkout or an extracted SDK with `csxx` on the path, start
the server in one terminal.

```sh
csxx run examples/Api --release -- 8090 2
```

Run these commands in a second terminal before the 60-second idle timeout.

```sh
csxx run examples/Http -- http://127.0.0.1:8090/health
csxx run examples/Http -- http://127.0.0.1:8090/sum "[40,2]"
```

The first command prints `HTTP 200` and `{"ok":true}`. The second prints
`HTTP 200` and `{"count":2,"sum":42}`. The server exits after two requests.
Omit the count to keep serving until a timeout, a transport failure or
interruption. Port zero asks the OS for an available port. The startup
line includes the actual URL. The default invocation uses port zero.

`POST /sum` accepts a JSON array of signed 32-bit integers and uses a
64-bit accumulator. Invalid JSON, null or a different input shape produces
HTTP 400. Unknown routes produce HTTP 404. Matching uses the method and
raw path including any query. No URL decoding takes place.

## API and lifetime

1. Construct `HttpListener`, set `TimeoutMilliseconds` if needed and call
   `Start(int port)`. A positive timeout defaults to 5,000 ms. `Port` and
   `IsListening` are read-only. This overload binds `127.0.0.1`.
2. `GetContext()` blocks until a complete request is available. A single
   deadline covers accepting a connection and reading its headers and body.
   Read `context.Request.HttpMethod`, `RawUrl`, `ContentType` and `Body`.
   `Authorization` contains the header value with surrounding whitespace
   trimmed or null if absent. Duplicate fields close the connection.
   Keep credentials out of logs. See [bearer authentication](middleware.md).
3. Set `context.Response.StatusCode` and `ContentType`. Defaults are 200
   and `text/plain; charset=utf-8`. Call `Close(string body)` once to send
   the response. By default the connection closes after the reply. Each response uses the timeout
   captured by its own `GetContext()`. The write deadline starts on close.
4. Declare the listener with `using var server = new HttpListener();` or
   call `Stop()` in a `finally` block. In CSharpX `Dispose()`, `Close()`
   and `Stop()` release the listener and all pending connections. They are
   idempotent. After restarting the listener, an old response cannot write
   to a new connection.

Transport failures, timeouts, invalid HTTP framing, invalid responses and
repeated response closes raise `HttpListenerException`. A malformed request
or an expired read closes the affected client connection. A failed write
also releases its slot. Other pending responses remain usable. The Api
sample exits on transport errors. A service that wants to continue can
handle these errors inside its accept loop.

## Responding out of order

The [PairedRequests example](../examples/PairedRequests/Program.csxx)
starts both ends on the same machine. The listener holds a GET open, takes
a second request, replies to the POST first and then finishes the GET.
`Task.WhenAny` checks which client completed first. `Task.WhenAll` lets the
program print the replies in input order.

```sh
csxx run examples/PairedRequests --release
```

```text
GET /first
POST /second
```

By default one listener can retain up to 16 accepted connections with pending
responses. Configure `MaxConnections` before `Start` to change the limit. At capacity, `GetContext()` throws `HttpListenerException`
before accepting another connection. Finish a response and try again.
The OS controls how many additional clients can wait in its listen queue.
Collection closes an unreachable response socket, but a local reference
can survive until its method returns. Close responses explicitly to
release slots promptly.

Both `GetContext()` and `Response.Close(body)` block their caller.
Waiting for the next request can therefore delay earlier replies.
Keep listener and response handles on the owning heap. To process work
on a worker, copy the request data into supported arguments and send the
response from the owner after awaiting the result.

## Asynchronous requests

This program admits two requests, responds to the first complete one and
then responds to the other. Both accepts start before either is awaited.

```csharp
using System;
using System.Net;
using System.Threading.Tasks;

using var server = new HttpListener();
server.TimeoutMilliseconds = 30000;
server.Start(0);
Console.WriteLine($"Listening on http://127.0.0.1:{server.Port}");

var left = server.GetContextAsync();
var right = server.GetContextAsync();
var first = await Task.WhenAny(left, right);
var other = first == left ? right : left;
var a = await first;
var sending = a.Response.CloseAsync(a.Request.RawUrl);
var b = await other;
await Task.WhenAll(sending, b.Response.CloseAsync(b.Request.RawUrl));
```

- `GetContextAsync()` returns `Task<HttpListenerContext>`. It reserves
  one slot from submission through response completion. Each pending call
  accepts at most one client and reads its headers and body. Keep multiple
  calls outstanding to handle slow senders independently. One slow client
  can occupy a slot for the entire read deadline. When all slots are busy,
  a further async accept faults with `HttpListenerException`.
- `CloseAsync(string body)` returns `Task`. It captures status, content
  type, supported headers and body at submission. A successful await means
  that the transport accepted the reply. The peer may still disconnect.
  For method diagnostics use `AddHeader("Allow", "GET, PUT, DELETE")`.
  List any nonempty subset of GET, POST, PUT and DELETE in that order,
  separated by comma and space. For a 401 challenge use
  `AddHeader("WWW-Authenticate", "Bearer")`. A repeated call replaces the
  same field. Other names raise `NotSupportedException`. Invalid values
  raise `HttpListenerException`.
- Both async methods accept a trailing `CancellationToken`. Cancellation
  wakes the socket loop. Await the canceled task to observe
  `OperationCanceledException`. A write can already have sent a prefix.
  A completion that wins the race is final. Failed or canceled accepts
  release their slots. Once a write has been admitted the response is
  consumed even on failure. If the global scheduler refuses admission,
  the call throws `InvalidOperationException` and a reply can be retried.
- `TimeoutMilliseconds` covers accepting and reading one whole request.
  A reply gets a separate deadline of the same duration. Expiry faults
  the task with `HttpListenerException`. `Stop()` invalidates all old
  contexts and wakes pending operations. Await outstanding writes before
  stopping if their results matter. Pending accepts retain the listening
  socket until the loop has removed it from polling. Await their terminal
  states before trying to bind the same explicit port again. The OS may
  impose further restrictions. With reuse disabled a synchronous accept
  is rejected while an asynchronous read is pending. With reuse enabled
  both entry points use the same asynchronous queue. Synchronous calls
  wait on their corresponding operations.
- One native thread multiplexes listener sockets with `poll` on Unix and
  `WSAPoll` on Windows. No compute thread is needed while waiting for
  socket readiness. Completed requests are decoded on a compute worker.
  Managed listener and context handles stay on their owning heap. Pass
  request strings to worker methods and reply from the owner.
- Deferred operations retain native resources until completion. A dropped
  task handle does not cancel an operation. Close responses explicitly.
  Accepted jobs share the [scheduler limit](tasks.md#pool-capacity-and-shutdown).
  Keep enough room for application jobs and timers.

The [integration checks](../tools/verify_concurrent_api.py) hold a POST
body open after the interim 100 response. With only one compute worker,
other requests can wait for an event, check service health and submit
a report before that first body arrives.

## Persistent connections

Set the following options before `Start`. Their values are captured at startup.
Changing them on a running listener only affects its next start.

| Property | Default | Meaning |
| --- | --- | --- |
| `KeepAlive` | `false` | Allow sequential requests on an HTTP/1.1 connection. |
| `MaxConnections` | 16 | Active slots, from 1 to 65,536. A separate pool holds at most this many idle peers. |
| `KeepAliveTimeoutMilliseconds` | 15,000 | Positive idle timeout measured from a successful write. |
| `MaxRequestsPerConnection` | 100 | Positive request budget for a socket, including the initial request. |
| `MaxBufferedBytes` | 16,777,216 | Per-listener transport budget. Reserve at least 16,384 bytes per active slot plus body space (expands automatically to `MaxConnections * 16384 + max(MaxRequestBodyBytes, MaxResponseBodyBytes)` when left at its default and either body limit is raised above 8 MiB). |
| `ListenBacklog` | 0 | Request 1–65,535 pending connections from the OS. Zero selects the larger of 16 and `MaxConnections`. The OS may adjust it. |
| `MaxRequestBodyBytes` | 8,388,608 | Maximum accepted request body in bytes (`0` through `int.MaxValue` = `2,147,483,647`, ~2 GiB), enforced for both `Content-Length` and `Transfer-Encoding: chunked` uploads. Zero permits only empty bodies. |
| `MaxResponseBodyBytes` | 8,388,608 | Maximum buffered single-call response body in bytes (`0` through `int.MaxValue` = `2,147,483,647`, ~2 GiB) for `Close[Async]` and `CloseBytes[Async]`. Zero-buffering `HttpResponseStream` / `SendFile[Async]` responses are not capped by `MaxResponseBodyBytes`. |
| `AllowBinaryBody` | `false` | Permit arbitrary non-UTF-8 request payloads regardless of `Content-Type` (binary and `multipart/*` media types allow `RawBody` automatically). |
| `EnableIpv6` | `false` | Allow IPv6 addresses on `StartHttps` (`Start(address, port)` accepts IPv4 and IPv6 directly). |

```csharp
using System;
using System.Net;

using var server = new HttpListener();
server.KeepAlive = true;
server.MaxConnections = 32;
server.MaxRequestBodyBytes = 65536;
server.Start(0);
Console.WriteLine($"Listening on http://127.0.0.1:{server.Port}");
for (int i = 0; i < 2; i++)
{
    var ctx = await server.GetContextAsync();
    if (i == 1) ctx.Response.KeepAlive = false;
    await ctx.Response.CloseAsync(ctx.Request.RawUrl);
}
```

This short example handles two requests in sequence. Use the
[route server](routing.md) to process several in parallel.
`Request.KeepAlive` reports eligibility at request completion. This includes
the listener policy, the request budget and every `Connection: close` token.
`Response.KeepAlive` starts with that value. A handler can force closure by
setting it to false. It cannot override a client close or a request limit.
A full idle pool also causes `Connection: close`. A disconnect after a
successful write still remains possible.

Idle sockets hold no task, worker, request buffer or managed reference.
A single reactor watches for data, EOF and idle expiry. It alternates
between ready peers and fresh connections when both have work. No
request bytes are parsed for the next operation until a handler reserves
an accept. A partially received request occupies its slot until completion,
cancellation or timeout. Budget descriptors for up to twice `MaxConnections`
plus the listener and process overhead. Check OS descriptor limits, worker
capacity, memory per body, scheduler limits and actual load before raising
the cap. The reactor scans its poll set each turn. More slots alone do not
guarantee higher throughput.

`Stop()` wakes the reactor and retires idle connections. Normal process
exit cancels outstanding accepts and writes, including abandoned writes
to non-reading clients. Await response writes before ending the program.
Use the [connection checks](../tools/verify_connections.py) from a source
checkout after building StoreApi to exercise both pools.

```sh
python3 tools/verify_connections.py examples/StoreApi/bin/Release/StoreApi --slots 128 --workers 1 --stress
```

The test reuses every TCP connection, fills the idle pool, then holds
all but one upload open after `100 Continue`. It requires the final socket
to answer a health check before any sender supplies its body.

## Buffer budgets

In 0.23 the listener accounts for native HTTP buffers across concurrent
operations. Set the limits before `Start`. A negative backlog, a backlog
above 65,535 or a budget below `MaxConnections * 16384` causes
`HttpListenerException` at startup. Existing programs get a 64 MiB default.
Large simultaneous transfers can therefore fail even when every individual
request is below `MaxRequestBodyBytes`.

```csharp
using System.Net;

using var listener = new HttpListener();
listener.MaxConnections = 8;
listener.ListenBacklog = 32;
listener.MaxRequestBodyBytes = 65536;
listener.MaxBufferedBytes = 8 * 16384 + 4 * 65536;
listener.Start(0);
```

This allows eight active slots and 256 KiB of shared body space. Header
capacity is reserved in the calculation. The runtime allocates the actual
buffers on demand. Idle Keep-Alive peers retain no HTTP buffers.

- An upload charges its full declared byte count before `100 Continue` and
  before allocating a separate body. The same rule applies if the payload
  arrived with the headers. The charge ends after decoding, or on read
  error, cancellation or timeout. A failed admission closes that connection
  and faults the accept without sending an interim response.
- Each response charges its UTF-8 byte length while being written.
  `CloseAsync` takes one native snapshot containing headers and body.
  A short write advances a single cursor through that snapshot. The reactor
  sends at most 64 KiB per ready operation per turn and releases the
  storage before publishing the terminal result. A canceled write can
  already have sent a prefix. A rejected body faults with
  `HttpListenerException` and consumes the response. The next request
  can use the released slot.
- This accounting excludes managed strings, application queues, task
  metadata, allocator overhead, kernel buffers and other listeners.
  Set a separate application concurrency limit to bound retained request
  data. A connection waiting in the OS backlog has no managed request yet.

[CapacityApi](../examples/CapacityApi/README.md) adds a bounded application
policy. It keeps an extra exchange available to reject excess work with
HTTP 503 or handle a control request. The transport cannot guarantee an
HTTP reply when all slots or bytes are occupied. See the
[per-request profile](listener-profile.md) for observed outcomes and
[scheduled arrivals](listener-capacity.md) for throughput, error and
recovery measurements.

## Cloud-native binding, binary payloads, SSE, and WebSockets

- **Container & IPv6 binding**: `server.Start(port)` defaults to `127.0.0.1` for safe local development, while `server.Start("0.0.0.0", port)` and `server.Start("::", port)` / `server.Start("::1", port)` bind container-ready IPv4 and dual-stack/loopback IPv6 interfaces directly.
- **Event-driven OS reactor**: The async socket loop uses `kqueue` on macOS/BSD, `epoll` on Linux, and `WSAPoll` on Windows, scaling up to `65,536` concurrent active connection slots (`MaxConnections`).
- **Routing, headers, >8 MiB binary bodies, chunked uploads, and Multipart**: `HttpListenerRequest` provides percent-decoded `Path`, `QueryString`, `Query` (`Dictionary<string, string>`), typed `QueryValue`/`QueryInt`/`QueryLong`/`QueryBool` helpers, lowercase `Headers`, raw `byte[] RawBody`, `MultipartPart[] ParseMultipart()`, and static `UrlEncode`/`UrlDecode`. Incoming POST, PUT, and PATCH requests accept both decimal `Content-Length` and **`Transfer-Encoding: chunked`** streams up to `MaxRequestBodyBytes` (configurable up to `int.MaxValue` ~2 GiB). `HttpListenerResponse` supports arbitrary non-framing `AddHeader(name, value)` headers and `CloseBytes(byte[])` / `CloseBytesAsync(byte[])` up to `MaxResponseBodyBytes`.
- **Zero-buffering chunked & fixed-length streaming (`HttpResponseStream`, `SendStreamAsync`, `SendFileAsync`)**: Stream multi-megabyte or multi-gigabyte responses over HTTP or OpenSSL 3 HTTPS without allocating the full payload in memory:
  - `await context.Response.StartChunkedAsync()` (or synchronous `StartChunked()`) sends `Transfer-Encoding: chunked` headers immediately and returns an `HttpResponseStream` supporting `WriteBytes[Async]`, `WriteText[Async]`, and `Complete[Async]` (which emits the final `0\r\n\r\n` trailer).
  - `await context.Response.StartStreamAsync(contentLength)` streams an exact byte count with a `Content-Length` header and verifies completeness on `Complete[Async]`.
  - `await context.Response.SendStreamAsync(stream, contentLength)` and **`await context.Response.SendFileAsync(path, cancellationToken)`** (plus synchronous `SendStream` / `SendFile`) pump arbitrary `Stream`s or disk files in reusable 64 KiB chunks directly through the native socket/TLS transport with zero whole-file heap allocation.
- **Server-Sent Events (`HttpEventStream`)**: Call `await context.Response.StartEventStreamAsync()` to switch the socket to `TCP_NODELAY` `text/event-stream` mode and stream real-time events via `SendEventAsync(data, eventName, id)`, `SendCommentAsync(comment)`, and `CompleteAsync()`.
- **RFC 6455 WebSockets (`HttpWebSocket`)**: Check `context.Request.IsWebSocketRequest` and call `await context.AcceptWebSocketAsync()` to complete the SHA-1 `101 Switching Protocols` handshake. `HttpWebSocket` supports `SendTextAsync`, `SendBytesAsync`, `SendPingAsync`, `ReceiveAsync` (with frame unmasking, continuation reassembly, and automatic Pong replies), and `CloseAsync`.

## Protocol boundaries

- One HTTP/1.1 request in progress per connection prior to streaming, SSE, or WebSocket upgrade. GET, POST, PUT, PATCH, DELETE, HEAD, and OPTIONS are accepted with a single `Host` header. POST, PUT, and PATCH accept either a decimal `Content-Length` or `Transfer-Encoding: chunked`, and support `100-continue`. HTTP/2 and HTTP request pipelining remain outside the built-in transport.
- Headers are limited to 16 KiB and the media type to 1,024 bytes. Buffered request bodies and WebSocket messages are bounded by `MaxRequestBodyBytes` (default 8 MiB, configurable up to `int.MaxValue` = `2,147,483,647` bytes), buffered `Close*` responses by `MaxResponseBodyBytes` (default 8 MiB, up to `int.MaxValue`), and streamed `HttpResponseStream` / `SendFileAsync` responses have no 2 GiB buffer ceiling. Status codes must be 200 through 599; codes 204, 205, and 304 require empty bodies.
