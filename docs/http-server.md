# Native loopback HTTP services

[ConcurrentApi](../examples/ConcurrentApi/README.md) runs a concurrent JSON
service on the 0.18 listener. It accepts multiple requests, computes summaries
on workers and publishes events over a bounded [channel](channels.md).
See [asynchronous requests](#asynchronous-requests) for the programming model.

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
   `IsListening` are read-only. Only `127.0.0.1` can be bound.
2. `GetContext()` blocks until a complete request is available. A single
   deadline covers accepting a connection and reading its headers and body.
   Read `context.Request.HttpMethod`, `RawUrl`, `ContentType` and `Body`.
3. Set `context.Response.StatusCode` and `ContentType`. Defaults are 200
   and `text/plain; charset=utf-8`. Call `Close(string body)` once to send
   the response and close that connection. Each response uses the timeout
   captured by its own `GetContext()`. The write deadline starts on close.
4. Declare the listener with `using var server = new HttpListener();` or
   call `Stop()` in a `finally` block. In this preview `Dispose()`, `Close()`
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

One listener can retain up to 16 accepted connections with pending
responses. At capacity, `GetContext()` throws `HttpListenerException`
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
  type, optional `Allow` and body at submission. A successful await means
  that the transport accepted the reply. The peer may still disconnect.
  `AddHeader("Allow", "GET")`, `"POST"` and `"GET, POST"` are supported
  for method diagnostics. A repeated call replaces this field. Other names
  raise `NotSupportedException`. Invalid values raise `HttpListenerException`.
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
  impose further restrictions. A synchronous accept is rejected
  while an asynchronous read is pending.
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

## Protocol boundaries

- One request and one response per connection. Only HTTP/1.1 GET
  and POST, an ASCII request target starting with `/` and one Host header
  are accepted. A POST needs one decimal Content-Length. A valid POST can
  request `100-continue`. Chunked bodies and pipelining are unsupported.
- Headers are limited to 16 KiB, the media type to 1,024 bytes and each
  UTF-8 body to 8 MiB. The transport rejects invalid UTF-8. Lengths on
  the wire count bytes. A null response body is empty. Status codes must
  be 200 through 599. Codes 204, 205 and 304 require empty bodies.
- This preview is for local tools and tests. Other local processes may
  connect. It provides no authentication, TLS, general header API, streaming,
  WebSockets, keep-alive or public network binding. Avoid serving
  sensitive data or privileged operations. The API differs from the .NET
  `HttpListener` prefix, stream and asynchronous APIs.
