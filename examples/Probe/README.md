# Probe

Probe checks up to 32 HTTP or HTTPS URLs concurrently. It prints a histogram
ordered by descending frequency and then ascending status code. Run it from
the repository root or an extracted SDK directory.

```sh
csxx run examples/Probe --release
```

With no URLs, the program reads a built-in JSON sample. It opens no sockets.

```text
HTTP 200 x 3
HTTP 404 x 2
HTTP 503 x 2
```

To try live GET requests, start the sample [local API](../../docs/http-server.md)
in a terminal and run Probe in a second terminal.

```sh
csxx run examples/Api --release -- 8090 3
```

```sh
csxx run examples/Probe --release -- http://127.0.0.1:8090/health http://127.0.0.1:8090/missing http://127.0.0.1:8090/health
```

Expect two HTTP 200 responses, one HTTP 404 response and `2/3 successful`.
The exit code is 0 when every GET succeeds, 1 when a response is outside the
2xx range or a request fails, and 2 when there are too many URLs. Transport
failures have their own group. Each request has a five-second timeout.

The loop copies the URL and slot for each worker. The workers update distinct
elements of one array. `Interlocked.Increment` protects the common success
counter. All requests start before the first wait in the caller. A pending
[HTTP transfer](../../docs/http-async.md) releases its worker. Set
`CSXX_WORKERS=1` to exercise this path with just one compute thread.
