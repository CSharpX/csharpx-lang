# Routing HTTP requests

[CSharpX.Routing](../examples/CSharpX.Routing) is an independent CSharpX
source library in the preview SDK. It maps HTTP methods and path templates
to C#-style delegates. The [StoreApi application](../examples/StoreApi/README.md)
uses it for a persistent JSON service.

## Create an application

With `csxx` on the path, run these commands from a checkout or the
extracted SDK. Use a fresh application directory.

```sh
csxx new Greeting
csxx add examples/CSharpX.Routing/CSharpX.Routing.csxxproj --project Greeting
```

Replace `Greeting/Program.csxx` with the following program.

```csharp
using System;
using System.Net;
using System.Text.Json;
using CSharpX.Routing;

var routes = new Router();
routes.MapGet("/hello/{name}", request => {
    string message = "Hello " + request.Param("name");
    if (request.Query("style") == "excited") message += "!";
    return RouteResult.JsonAsync(200, JsonSerializer.Serialize(message));
});

using var listener = new HttpListener();
listener.KeepAlive = true;
listener.MaxConnections = 32;
listener.Start(8090);
var server = new RouteServer(listener, routes, 32, 0);
Console.WriteLine("Listening on http://127.0.0.1:8090");
while (server.Advance(out var ready)) await ready;
```

Run `csxx run Greeting --release`. In another terminal, run
`curl "http://127.0.0.1:8090/hello/Ada?style=excited"`. The service returns
the JSON string `"Hello Ada!"`. Stop it with Ctrl+C.

To distribute just the library, use the [source package commands](packages.md).

```sh
csxx pack examples/CSharpX.Routing --version 0.30.0-alpha.1 --output packages
csxx new AnotherApp
csxx add packages/CSharpX.Routing.0.30.0-alpha.1.csxxpkg --project AnotherApp
```

## Selecting an endpoint

Use `MapGet`, `MapPost`, `MapPut` and `MapDelete` before serving requests.
Each accepts a template and a `Func<RouteRequest, Task<RouteResult>>`.
A method group can replace the lambda. For a direct dispatch test, call
`await routes.DispatchAsync("GET", "/hello/Ada", "")`.

* The root template is `/`. A template can contain up to 30 case-sensitive
  segments. Each parameter occupies an entire segment, as in `/teams/{team}/jobs/{id}`.
  Use a letter or underscore followed by letters, digits or underscores
  from ASCII. Each parameter name must be unique within the template.
* Empty segments, a trailing slash other than the root, a query or fragment
  in the template and repeated routes for the same method raise
  `ArgumentException`. For example, `/jobs/{id}` and `/jobs/{number}` have
  the same shape. A null handler raises `ArgumentNullException`.
* A request must match every segment. A parameter matches one nonempty
  segment. At the first difference between two matching templates, a literal
  takes precedence over a parameter, independent of registration order.
  This ordering is applied before selecting a method. If `GET /jobs/new`
  and `DELETE /jobs/{id}` exist, `DELETE /jobs/new` returns 405 with
  `Allow: GET`. An unknown path returns 404. Matching scans the registered
  endpoints, so keep route tables small.
* `RouteRequest.Method`, `Path` and `Body` expose the verb, the path without
  query and the buffered request string. `Param(name)` and `Query(name)`
  return null for absent values. A flag such as `?draft` has an empty value.
  Separate fields with `&`. The first `=` in each field separates its name
  from its value. An empty name, repeated name or additional `?` returns 400.
* Matching uses the raw ASCII target from the [listener](http-server.md).
  The router leaves percent escapes and `+` unchanged. It does no URL
  decoding, path normalization or type conversion. Validate inputs before
  using them in application logic. Transport errors such as invalid HTTP
  framing may close a connection before dispatch.

## Handlers and responses

The delegate runs on the listener owner. Keep that work short. Pass the
strings or scalars needed by a static `async` method to run work on the
native scheduler. The request, router and listener stay on their original
heap. The worker returns a `RouteResult`. The [Notes handlers](../examples/StoreApi/Notes.csxx)
send values to two long-lived tasks. One owns a SQLite reader and the
other owns the writer. Each queue uses a [channel](channels.md) permit
to pair commands with pending replies. Callers release admission before
awaiting the result. The writer can [commit several queued mutations
together](latency.md), with replies published only after commit.

`new RouteResult(status, body)` sets the media type to `application/json`.
Supply a third argument for another media type. `RouteResult.JsonAsync(status, body)`
returns a task for a prepared JSON string. The application must serialize
its own values and respect the listener's response limits. Use an empty
body for 204. `RouteServer` sends a generic JSON 500 if a handler throws,
faults or returns null. Direct `DispatchAsync` callers observe handler
exceptions themselves.

## Waiting for a string reply

`MapGetReply(template, tryBegin, complete, fallback)` is an opt-in GET
overload for producers such as the [StoreApi reader](../examples/StoreApi/Program.csxx).
All three delegates are required. Register it for an unscoped route.
Authentication, rate limits, route priority and response logging still apply.

* When serving directly through `RouteServer` without middleware,
  `tryBegin` receives a `RouteRequest` and can return a `Task<string>`.
  The slot tracks it alongside other pending operations. Return null
  **before** submitting work to decline the request and invoke `fallback`.
* `complete` maps the finished string, including a possible null, to a
  `RouteResult`. Both callbacks run on the listener owner. Use nonblocking
  admission and keep SQL and other blocking work on the producer. A fault,
  a thrown callback or a null result from `complete` yields a generic 500.
  The server never retries a failed operation through `fallback`.
* The ordinary `Func<RouteRequest, Task<RouteResult>>` fallback also
  serves direct `DispatchAsync` calls and the middleware chain. Provide
  the same validation and response semantics for both paths.

## Serving concurrent requests

Construct `RouteServer(listener, routes, slots, requestLimit)` after
starting the listener. Dedicate it to this server and leave its settings
unchanged. The number of slots must be positive and at most
`listener.MaxConnections`. The request limit is zero for unlimited service
or a positive count of fully decoded requests. A failed write still counts,
since a handler may have committed a change. The server does not retry a
mutation after disconnect.

`Advance` handles completed accepts, handlers and writes in circular order.
It reuses the slot for the next accept. Only completed jobs are observed
through `Result` or `Wait`. If no stage is ready, the method supplies a
`Task.WhenAny` wait for the caller to await. The loop ends when all
budgeted requests and outstanding writes have finished. Dispose the
listener on exit. Leave room in the [scheduler](tasks.md) for the
outstanding accepts, application jobs and any nested operations.

See [authentication, middleware and request logs](middleware.md) to
protect routes with a bearer token, run filters and record JSON response
events. The [listener](http-server.md) defaults to IPv4 loopback. See [service operations](service-operations.md)
for explicit HTTPS binding, `RouteServer.BeginDrain()` and `GetMetricsJson()`.
Public network binding, streaming and automatic model binding remain
unsupported. A handler or filter that blocks before returning its task can
delay all other slots. Limit request sizes and concurrent work according
to the memory and worker budget of the host.
