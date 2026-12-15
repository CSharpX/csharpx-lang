//! Exercise the native HTTP client against a native listener in one process.
use std::{fs, process::Command};

#[test]
fn round_trip_and_disposal_in_both_profiles() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Loop.csxx"), r#"using System;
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
try { server.GetContext(); return 7; }
catch (HttpListenerException e) { Console.WriteLine("active"); }
context.Response.Close("ready");
Console.WriteLine((await first).Body);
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
"#).unwrap();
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
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "invalid\nstarted\noccupied\ntimeout\nGET /health?v=2\nactive\nready\necho\nstopped\n"
        );
    }
}

#[test]
fn listener_ownership_is_private() {
    let dir = tempfile::tempdir().unwrap();
    for body in [
        "var handle = new ListenerHandle();",
        "var server = new HttpListener(); server.Port = 9000;",
        "var server = new HttpListener(); server.IsListening = true;",
        "var server = new HttpListener(); var owned = server.handle;",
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
