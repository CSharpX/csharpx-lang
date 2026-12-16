# Authentication, middleware and request logs

The [routing library](routing.md) accepts a shared bearer token or
an RS256 JWT, route permissions, a rate limit, ordered request filters and
an optional JSON log. Configure the router
before starting the server. These features are opt-in.
[OrdersApi](../examples/OrdersApi/Program.csxx) uses them together with
HTTPS and PostgreSQL.

## Protect a router

Follow the [routing setup](routing.md#create-an-application) and replace
`Program.csxx` with this example. Pass the certificate chain, private key
and token **file paths** in that order. Supply a certificate valid for
`127.0.0.1` and trusted by the client. Keep the key and token files private
and outside the project.

```csharp
using System;
using System.IO;
using System.Net;
using CSharpX.Routing;

if (args.Length != 3) return 2;
var routes = new Router();
routes.UseBearerToken(File.ReadAllText(args[2]).Trim());
routes.UseRequestLogging();
routes.Use((request, next) => {
    if (request.Param("id") == "reserved") return RouteResult.JsonAsync(403, "{}");
    return next.InvokeAsync();
});
routes.MapGet("/items/{id}", request => RouteResult.JsonAsync(200, "{}"));

using var listener = new HttpListener();
listener.KeepAlive = true;
listener.StartHttps(0, args[0], args[1]);
var server = new RouteServer(listener, routes, 8, 0);
Console.WriteLine($"Listening on https://127.0.0.1:{listener.Port}");
while (server.Advance(out var pending)) await pending;
return 0;
```

Generate a random token for this service, for example 32 random bytes
encoded as 64 hexadecimal digits. A token grants access to **every route**.
Do not put it in source code, URLs, command arguments or logs. CSharpX
strings and native buffers can retain copies in memory. Restart both
programs with a new token to rotate it. This shared credential mode has no issuer,
expiration or per-user roles.

## Signed tokens and permissions

Configure `UseJwtBearer` once with a trusted RSA public key (PEM, 2,048
to 4,096 bits, up to 4 KiB), an issuer and one audience. Use OpenSSL 3.
The router permits one authentication mode. Configure JWT before mapping
a handler that requires a scope.

```csharp
routes.UseJwtBearer(File.ReadAllText("issuer-public.pem"), "https://issuer.example", "orders");
routes.UseRateLimit(300, 1000);
routes.MapGet("/stock", "orders.read", request => RouteResult.JsonAsync(200, "{}"));
```

This preview accepts a narrow profile of compact signed tokens up to
8,192 bytes. Header fields must be exactly `alg` (`RS256`) and `typ`
(`JWT`). Required claims are `iss`, a single string `aud`, `sub` and
an unexpired integer `exp`. Issuer, audience and subject use 1–256 visible
ASCII bytes without spaces. Optional `iat` and `nbf` must be nonnegative
integer Unix seconds no later than the current clock. Synchronize clocks.
Optional `scope` contains at most 16 case-sensitive names separated by
single spaces, up to 512 bytes in total. A name contains 1–64 ASCII
letters, digits or characters from `_:.-/`. Unknown or duplicate fields
are rejected. The issuer must issue this exact profile. Discovery,
multiple keys, revocation, account management and token issuance are outside
the library. The router performs verification synchronously on its owner.

Each scoped GET, POST, PUT or DELETE requires one exact match. An unscoped
route on this router still requires a valid token. Handlers can read
`request.Subject` and call `request.HasScope(name)`. They receive no
raw token. Use [OrdersApi](service-operations.md) for a complete example.

## Request order

1. The [listener](http-server.md) reads the headers and bounded body.
   Duplicate Authorization fields cause a framing error. Apply listener
   size and concurrency limits even with authentication enabled.
2. `UseRateLimit(maxRequests, windowMilliseconds)` counts decoded requests
   in one router-wide fixed window starting at first admission. Exhaustion
   returns 429 before authentication. This in-process limit is shared by
   clients and cannot enforce a distributed quota. `UseBearerToken` or
   `UseJwtBearer` then checks each admitted request, including requests on
   a reused connection and unknown routes. A missing or incorrect credential
   produces a generic 401 before target parsing or route matching.
   `RouteServer` adds `WWW-Authenticate: Bearer` to 401 responses. A token
   never becomes part of `RouteRequest`.
3. The router resolves the endpoint and binds parameters. A 400, 404
   or 405 from routing skips the filters and handler. A matched route
   with insufficient scope returns 403 before any application filter.
4. `Use(RouteMiddleware)` runs filters on the listener owner in registration
   order. Return `next.InvokeAsync()` to continue or return a response task
   immediately to stop. Only the last continuation starts the handler.
   Invoking a continuation twice or after the filter returns throws
   `InvalidOperationException`. Keep the synchronous part short. Move
   asynchronous work to the handler and leave the continuation on the owner.
5. `RouteServer` converts an exception, a faulted task or a null result
   into a generic 500. A direct `DispatchAsync` caller observes exceptions
   itself. The optional fourth argument to `DispatchAsync` is the full
   Authorization value, including the scheme. Omitting the argument
   represents a request without credentials.

## Credential format

Use the [Bearer header syntax](https://www.rfc-editor.org/rfc/rfc6750#section-2.1).
The [scheme](https://www.rfc-editor.org/rfc/rfc9110#section-11.1) is
case-insensitive and one or more spaces separate it from the case-sensitive
token. Shared credentials on client and server require at least 32 ASCII letters, digits or
characters from `-._~+/`, followed by optional `=` padding. The total length
is at most 256 bytes. The client also accepts longer compact JWTs. `UseBearerToken` throws `ArgumentException` on invalid
configuration and `InvalidOperationException` on a second valid registration.
Let startup fail if the token file is missing, empty or invalid.

For a custom listener, `HttpListenerRequest.IsValidBearerToken(token)` checks
the configured value. `HttpListenerRequest.MatchesBearerToken(request.Authorization,
token)` returns false for a missing header, mismatched credential or invalid
configuration. It compares every byte of equal-length credentials.

## Send a request

In a second CLI project, pass the HTTPS URL ending in `/items/1` and the
token file path. Use the same trusted origin for every authenticated call.

```csharp
using System;
using System.IO;
using System.Net.Http;

if (args.Length != 2) return 2;
var client = new HttpClient();
var request = new HttpRequestMessage(HttpMethod.Get, args[0]);
request.BearerToken = File.ReadAllText(args[1]).Trim();
var response = await client.SendAsync(request);
Console.WriteLine(response.StatusCode);
return 0;
```

Expect 200 for `/items/1` and 403 for `/items/reserved`. Omitting
`request.BearerToken` produces 401. The [native client](http-async.md)
checks certificates and returns redirects to the caller. The router can
also run on a plain loopback listener for local tests. Use HTTPS for real
credentials.

## JSON events

`UseRequestLogging()` makes `RouteServer` write one line to standard error
when it selects a response, before submitting the write.

```json
{"event":"http.response","id":1,"method":"GET","status":200}
```

The ID counts decoded requests per server in dispatch order. Replies can
finish out of order. The log contains only the event name, ID, supported
HTTP method and selected status. It omits paths, queries, headers, bodies
and exception details. A log line does not prove delivery. Accept failures
and direct router calls produce no event. Drain standard error promptly
because a blocked log sink stalls the owner.

Run `cargo test --locked --test routing --test listener --test http` to
exercise both listener modes, the native client, continuation lifetime,
Keep-Alive isolation, failure handling and the exact JSON fields.
