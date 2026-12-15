# PairedRequests

Run `csxx run examples/PairedRequests --release`. The process starts a listener
on a free IPv4 loopback port, submits a GET and keeps that response open.
It then submits a POST, accepts it and replies to it first. `Task.WhenAny`
checks completion order and `Task.WhenAll` returns the two results in input order.

```text
GET /first
POST /second
```

The client and server run in one process. No external service is involved.
This sample uses synchronous `GetContext` and `Close` calls. See the
[listener limits](../../docs/http-server.md) before adapting it.
