//! Exercise the native HTTP client against a native listener in one process.
use std::{fs, process::Command};

#[test]
fn round_trip_and_disposal_in_both_profiles() {
    loopback(
        r#"using System;
using System.Net;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;

var server = new HttpListener();
try { server.Start(-1); return 2; }
catch (HttpListenerException e) { Console.WriteLine("invalid"); }
server.Start(0);
if (!server.IsListening || server.Port < 1 || server.Port > 65535) return 3;
try { server.Start(0); return 4; }
catch (HttpListenerException e) { Console.WriteLine("started"); }
var other = new HttpListener();
try { other.Start(server.Port); return 5; }
catch (HttpListenerException e) { Console.WriteLine("occupied"); }
server.TimeoutMilliseconds = 10;
try { server.GetContext(); return 6; }
catch (HttpListenerException e) { Console.WriteLine("timeout"); }

server.TimeoutMilliseconds = 10000;
var client = new HttpClient();
client.TimeoutMilliseconds = 10000;
string url = $"http://127.0.0.1:{server.Port}";
var first = client.GetAsync(url + "/health?v=2");
var context = server.GetContext();
// Hold the HTTP response open while the only compute worker runs a timer.
// A blocking transport on that worker would time out before this can return.
await Task.Delay(5);
if (first.IsCompleted) return 13;
Console.WriteLine(context.Request.HttpMethod + " " + context.Request.RawUrl);
server.TimeoutMilliseconds = 10;
try { server.GetContext(); return 7; }
catch (HttpListenerException e) {
    if (!e.Message.Contains("timed out")) return 14;
}
// An accept timeout must leave the first connection untouched. A new
// connection can complete before the earlier response is sent.
server.TimeoutMilliseconds = 10000;
var second = client.GetAsync(url + "/second");
var following = server.GetContext();
following.Response.Close(following.Request.RawUrl);
if (await Task.WhenAny(first, second) != second || (await second).Body != "/second") return 15;
if (first.IsCompleted) return 16;
Console.WriteLine("second");
context.Response.Close("ready");
Console.WriteLine((await first).Body);
string token = "local-test-abcdefghijklmnopqrstuvwxyz=";
var authorized = new HttpRequestMessage(HttpMethod.Get, url + "/authorized");
authorized.BearerToken = token;
var pendingAuth = client.SendAsync(authorized);
var authContext = server.GetContext();
if (!HttpListenerRequest.MatchesBearerToken(authContext.Request.Authorization, token)) return 17;
try { authContext.Response.AddHeader("WWW-Authenticate", "Bearer\r\nx: y"); return 18; }
catch (HttpListenerException error) {}
authContext.Response.StatusCode = 401;
authContext.Response.AddHeader("WWW-Authenticate", "Bearer");
authContext.Response.Close("");
if ((await pendingAuth).StatusCode != 401) return 19;
for (int i = 0; i < 4; i++) {
    string json = JsonSerializer.Serialize("caf\u00e9 \U0001F680 " + i);
    var post = client.PostAsync(url + "/echo", new StringContent(json, Encoding.UTF8, "application/json"));
    var next = server.GetContext();
    try { context.Response.Close("old"); return 8; }
    catch (HttpListenerException e) {}
    if (next.Request.HttpMethod != "POST" || next.Request.RawUrl != "/echo" ||
        next.Request.ContentType != "application/json; charset=utf-8" ||
        next.Request.Body != json) return 9;
    for (int j = 0; j < 20; j++) { string tmp = "transient" + j; }
    next.Response.StatusCode = 201;
    next.Response.ContentType = "application/json";
    next.Response.Close(next.Request.Body);
    var reply = await post;
    if (reply.StatusCode != 201 || reply.Body != json) return 10;
}
Console.WriteLine("echo");
server.Stop();
server.Close();
if (server.IsListening || server.Port != 0) return 11;
try { server.GetContext(); return 12; }
catch (HttpListenerException e) { Console.WriteLine("stopped"); }
server.Start(0);
server.Close();
return 0;
"#,
        "invalid\nstarted\noccupied\ntimeout\nGET /health?v=2\nsecond\nready\necho\nstopped\n",
    );
}

#[test]
fn bounded_connections_reuse_slots_and_reject_stale_responses() {
    loopback(
        r#"using System;
using System.Net;
using System.Net.Http;
using System.Threading.Tasks;

var listener = new HttpListener();
var client = new HttpClient();
listener.TimeoutMilliseconds = 10000;
client.TimeoutMilliseconds = 15000;
listener.Start(0);
string url = $"http://127.0.0.1:{listener.Port}";
var requests = new Task<HttpResponseMessage>[17];
var pending = new HttpListenerContext[16];
for (int i = 0; i < pending.Length; i++) {
    requests[i] = client.GetAsync(url + "/item/" + i);
    pending[i] = listener.GetContext();
}
requests[16] = client.GetAsync(url + "/last");
try { listener.GetContext(); return 1; }
catch (HttpListenerException e) {
    if (!e.Message.Contains("pending HTTP response")) return 2;
}
// The seventeenth request is still waiting. Free one non-terminal slot,
// accept the next client and reject a second close on the retired context.
pending[6].Response.Close(pending[6].Request.RawUrl);
var last = listener.GetContext();
try { pending[6].Response.Close("stale"); return 3; }
catch (HttpListenerException e) {}
last.Response.Close(last.Request.RawUrl);
for (int i = 15; i >= 0; i--) {
    if (i != 6) pending[i].Response.Close(pending[i].Request.RawUrl);
}
var replies = await Task.WhenAll(requests);
for (int i = 0; i < 16; i++) {
    if (replies[i].Body != "/item/" + i) return 4;
}
if (replies[16].Body != "/last") return 5;
Console.WriteLine("reused");

var unfinished = client.GetAsync(url + "/held");
var stale = listener.GetContext().Response;
var other = client.GetAsync(url + "/other");
var staleOther = listener.GetContext().Response;
listener.Stop();
try { await Task.WhenAll(unfinished, other); return 6; }
catch (HttpRequestException error) {}
listener.Start(0);
var fresh = client.GetAsync($"http://127.0.0.1:{listener.Port}/fresh");
var current = listener.GetContext();
try { stale.Close("old"); return 7; }
catch (HttpListenerException error) {}
try { staleOther.Close("old"); return 8; }
catch (HttpListenerException error) {}
current.Response.Close("fresh");
if ((await fresh).Body != "fresh") return 9;
listener.Close();
Console.WriteLine("restarted");
return 0;
"#,
        "reused\nrestarted\n",
    );
}

#[test]
fn using_releases_the_listener_on_exception_and_after_await() {
    loopback(
        r#"using System;
using System.Net;
using System.Threading.Tasks;

var listener = new HttpListener();
try {
    using (listener) {
        listener.Start(0);
        await Task.Delay(1);
        throw new Exception("done");
    }
} catch (Exception error) {
    if (error.Message != "done") return 1;
}
if (listener.IsListening || listener.Port != 0) return 2;
listener.Dispose();
{
    using var second = new HttpListener();
    listener = second;
    second.Start(0);
    await Task.Delay(1);
    if (!listener.IsListening) return 3;
}
if (listener.IsListening || listener.Port != 0) return 4;
Console.WriteLine("disposed");
return 0;
"#,
        "disposed\n",
    );
}

fn loopback(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Loop.csxx"), source).unwrap();
    for release in [false, true] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Loop.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_WORKERS", "1")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    }
}

#[test]
fn listener_ownership_is_private() {
    let dir = tempfile::tempdir().unwrap();
    for body in [
        "var handle = new ListenerHandle();",
        "var server = new HttpListener(); server.Port = 9000;",
        "new HttpListener().GetContext().Request.KeepAlive = true;",
        "var listener = new HttpListener(); listener.KeepAlive = 1;",
        "var listener = new HttpListener(); listener.MaxConnections = false;",
        "var server = new HttpListener(); server.IsListening = true;",
        "var server = new HttpListener(); var owned = server.handle;",
        "var server = new HttpListener(); var handle = server.GetContext().Response.connection;",
        "var server = new HttpListener(); var handle = server.GetContext().Response.owner;",
        "var server = new HttpListener(); var job = System.Threading.Tasks.Task.Run(() => server.GetContext());",
        "var listener = new HttpListener(); listener.GetContextAsync(42);",
        "var response = new HttpListener().GetContext().Response; response.CloseAsync(42);",
        "var server = new HttpListener(); var job = System.Threading.Tasks.Task.Run(() => server.GetContextAsync());",
        "var handle = Intrinsic.Listen(8080);",
    ] {
        fs::write(
            dir.path().join("App.csxx"),
            format!("using System.Net; {body}"),
        )
        .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "App.csxx"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && err.contains("error CSXX"),
            "{body}: {result:?}"
        );
    }
}
#[test]
fn asynchronous_accept_cancel_timeout_stop_and_restart() {
    loopback(include_str!("native/listener_async.csxx"), "recovered\n");
}

#[test]
fn pending_accepts_reserve_slots_and_responses_can_finish_in_reverse() {
    loopback(
        r#"using System;
using System.Net;
using System.Net.Http;
using System.Threading.Tasks;

using var server = new HttpListener();
server.TimeoutMilliseconds = 15000;
server.Start(0);
var operations = new Task<HttpListenerContext>[16];
for (int i = 0; i < 16; i++) operations[i] = server.GetContextAsync();
try { await server.GetContextAsync(); return 1; }
catch (HttpListenerException error) { if (!error.Message.Contains("pending HTTP response")) return 2; }
try { server.GetContext(); return 3; } catch (HttpListenerException error) {}
var client = new HttpClient();
var requests = new Task<HttpResponseMessage>[16];
for (int i = 0; i < 16; i++)
    requests[i] = client.GetAsync($"http://127.0.0.1:{server.Port}/item/{i}");
var all = await Task.WhenAll(operations);
var writes = new Task[16];
for (int i = 15; i >= 0; i--) {
    var context = all[i];
    context.Response.StatusCode = 201;
    writes[i] = context.Response.CloseAsync(context.Request.RawUrl);
}
await Task.WhenAll(writes);
var results = await Task.WhenAll(requests);
for (int i = 0; i < 16; i++)
    if (results[i].Body != "/item/" + i || results[i].StatusCode != 201) return 4;
Console.WriteLine("replied");
return 0;"#,
        "replied\n",
    );
}

#[test]
fn abandoned_accept_does_not_delay_normal_exit() {
    loopback(
        r#"using System;
using System.Net;

var server = new HttpListener();
server.TimeoutMilliseconds = 30000;
server.Start(0);
server.GetContextAsync();
Console.WriteLine("detached");"#,
        "detached\n",
    );
}
