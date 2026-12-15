# A native loopback JSON API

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
   the response under a fresh deadline and close the connection. An active
   response must be closed before the next `GetContext()`.
4. Use `Stop()` in a `finally` block. `Stop()` and `Close()` release the
   listener and any active connection. They can be repeated. The listener
   can be started again. Collection also closes unreachable native handles.

Transport failures, timeouts, invalid HTTP framing, invalid responses and
out-of-order operations raise `HttpListenerException`. A malformed request
closes that client connection before returning a context. The sample exits
on transport errors. A service that wants to continue can handle these
errors inside its accept loop.

## Protocol boundaries

- One active request and one response per connection. Only HTTP/1.1 GET
  and POST, an ASCII request target starting with `/` and one Host header
  are accepted. A POST needs one decimal Content-Length. A valid POST can
  request `100-continue`. Chunked bodies and pipelining are unsupported.
- Headers are limited to 16 KiB, the media type to 1,024 bytes and each
  UTF-8 body to 8 MiB. The transport rejects invalid UTF-8. Lengths on
  the wire count bytes. A null response body is empty. Status codes must
  be 200 through 599. Codes 204, 205 and 304 require empty bodies.
- This preview is for local tools and tests. Other local processes may
  connect. It provides no authentication, TLS, general header API, streaming,
  WebSockets, concurrent handlers or public network binding. Avoid serving
  sensitive data or privileged operations. The API differs from the .NET
  `HttpListener` prefix, stream and asynchronous APIs.
