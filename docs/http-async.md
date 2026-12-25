# Asynchronous HTTP

`HttpClient.GetAsync(url)`, `GetBytesAsync(url)`, `PostAsync(url, content)`, `PostBytesAsync(url, binaryContent)`, `PutAsync(url, content)`, `PutBytesAsync(url, binaryContent)`,
`DeleteAsync(url)` and `SendAsync(request)`
return `Task<HttpResponseMessage>` (or `Task<byte[]>` for `GetBytesAsync`). Each also accepts a trailing
`CancellationToken`. Start several requests before awaiting them to let
them overlap. This example starts two GETs and cancels the second if it
is still pending when the first finishes.

```csharp
using System;
using System.Net.Http;
using System.Threading;

if (args.Length != 2) return 2;
var client = new HttpClient();
client.TimeoutMilliseconds = 5000;
var source = new CancellationTokenSource();
var first = client.GetAsync(args[0]);
var other = client.GetAsync(args[1], source.Token);
Console.WriteLine((await first).StatusCode);
source.Cancel();
try
{
    Console.WriteLine((await other).StatusCode);
}
catch (OperationCanceledException error)
{
    Console.WriteLine("Canceled");
}
return 0;
```

## Bearer authentication

Set `request.BearerToken` to the token alone, then call `SendAsync(request)`
or `Send(request)`. The default `null` omits the Authorization header.
An empty or malformed token raises `HttpRequestException`. The
[authentication example](middleware.md#send-a-request) shows token
loading and the accepted format.

Use a trusted HTTPS URL. For local tests only, an authenticated request
can use plain HTTP with the literal host `127.0.0.1` and an optional
decimal port from 1 to 65535. This exception bypasses the HTTP proxy.
Redirects are returned to the caller without sending another request.
Reusing a request sends its token again unless you first clear it.

## What happens during a request

1. The client checks the request shape and positive timeout synchronously.
   It snapshots the method, URL, content, media type, optional bearer
   token and timeout in a private task heap. The transfer checks the
   atomic flag in the cancellation token's shared native state.
2. One process-wide loop handles pending transfers. On macOS and Linux,
   it drives the [libcurl multi interface](https://curl.se/libcurl/c/libcurl-multi.html)
   and reuses its connection cache.
   On Windows, asynchronous WinHTTP callbacks signal the loop. The loop
   retains request buffers through the final
   [handle-closing notification](https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nf-winhttp-winhttpclosehandle).
3. The loop publishes each terminal outcome once. A compute worker decodes
   the buffered UTF-8 response or constructs an exception in the private
   heap. The [task runtime](tasks.md) transfers that result to the waiter.
   Subsequent awaits observe the same response or exception.

Pending sockets do not reserve a compute worker or a CSharpX thread per
transfer. Native libraries may use resolver or callback threads. Use a
libcurl build with `AsynchDNS` to keep name resolution off the loop.
Synchronous resolvers can delay other requests, deadlines and cancellation.
On libcurl versions before 7.68 that lack
[`curl_multi_wakeup`](https://curl.se/libcurl/c/curl_multi_wakeup.html),
the loop limits active polling waits to 10 ms.

The Windows backend targets native WinHTTP. In a macOS test using Wine
11.13 (staging), `WinHttpReceiveResponse` blocked the loop while waiting for
headers despite asynchronous mode. The blocked-server cancellation tests
failed under that emulator. Run them on Windows to check native behavior.

## Large payloads (>8 MiB) and binary transfers

- **Configurable response buffer limit (`MaxResponseContentBufferSize`)**: `client.MaxResponseContentBufferSize` defaults to `8,388,608` bytes (8 MiB) and can be raised up to `int.MaxValue` (`2,147,483,647` bytes, ~2 GiB) to receive large JSON documents, archives, or model artifacts without hitting a fixed ceiling.
- **Binary request bodies (`ByteArrayContent`)**: Construct `new ByteArrayContent(bytes)` (defaulting to `application/octet-stream`) or `new ByteArrayContent(bytes, "application/protobuf")` and send arbitrary multi-megabyte binary uploads via `await client.PostBytesAsync(url, content)`, `await client.PutBytesAsync(url, content)`, or `request.BinaryContent = content`.
- **Binary response bodies (`RawBody` & `GetBytesAsync`)**: Call `await client.GetBytesAsync(url)` (or synchronous `client.GetBytes(url)`) to download raw `byte[]` payloads directly, or set `client.AllowBinaryResponse = true` (or `request.AllowBinaryResponse = true`) so `SendAsync` populates `response.RawBody` without rejecting non-UTF-8 bytes.

## Cancellation and limits

- A token canceled before submission prevents a valid request from being
  sent. During a transfer the loop checks the flag between transport events
  and limits its polling wait to 10 ms. Closing the local request cannot
  undo a change already committed by the server. Awaiting a canceled request
  throws `OperationCanceledException`. Cancellation after completion has no
  effect on the published outcome.
- `TimeoutMilliseconds` defaults to 30,000. The deadline starts at submission
  and covers the transport through reading the body. Native transport
  errors, timeouts, invalid UTF-8 (when binary responses are not enabled), and bodies exceeding `MaxResponseContentBufferSize` produce
  `HttpRequestException`. Cleanup, worker scheduling and decoding can add
  time before the task completes. HTTP status codes remain readable until
  `EnsureSuccessStatusCode()` is called.
- Dropping a task handle leaves the transfer running. Normal shutdown waits
  for detached transfers too. Bound concurrency when processing a large
  collection of URLs. Each request needs memory for its snapshot, response
  and native transport state, and OS connection limits still apply.
- `Get`, `GetBytes`, `Post`, `Send`, `.Result` and `.Wait()` wait synchronously.
  The [local listener](http-server.md) also has asynchronous entry points and zero-buffering `HttpResponseStream` / `SendFileAsync` downloads.
  [Send](language.md#http-client) accepts `HttpMethod.Get`, `Post`, `Put`
  and `Delete`. Supply `StringContent` or `ByteArrayContent` for POST and PUT. GET and DELETE
  require no content. Automatic redirects are not followed.
  The [notes client](../examples/NotesClient/README.md) uses all four verbs.

## Regression checks

Run `cargo test --locked --test http --test listener --test http_large_streaming`. The loopback tests
use Debug and Release binaries under GC stress with one compute worker.
A server waits for all 24 POST bodies before replying in reverse arrival
order. A second barrier confirms that 32 POSTs are waiting for replies
before their shared cancellation token is signaled. The tests also cover
pre-cancellation, timeouts, request mutation, repeated awaits after errors,
timer progress, truncated bodies, oversized responses with and without
`Content-Length`, and shutdown with dropped tasks.
