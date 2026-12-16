//! A client reads only the headers of a maximum-size response. An unrelated
//! request must finish before the slow client drains a single byte of its body.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const SERVER: &str = r#"using System;
using System.Net;
using System.Threading;

string payload = "x";
for (int i = 0; i < 23; i++) payload += payload;
using var server = new HttpListener();
server.Start(0);
server.TimeoutMilliseconds = 20000;
Console.WriteLine(server.Port);
var stop = new CancellationTokenSource();
var first = await server.GetContextAsync();
var sending = first.Response.CloseAsync(payload, stop.Token);

var second = await server.GetContextAsync();
second.Response.StatusCode = 405;
second.Response.AddHeader("Allow", "POST");
await second.Response.CloseAsync("use POST");

stop.Cancel();
bool canceled = false;
try { await sending; }
catch (OperationCanceledException error) { canceled = true; }

// Reuse the listener after observing the terminal write and exercise the
// synchronous header path too. Hosts can differ in TCP buffering capacity.
var third = await server.GetContextAsync();
third.Response.StatusCode = 405;
third.Response.AddHeader("Allow", "GET");
third.Response.Close(canceled ? "canceled" : "buffered");
return 0;
"#;

const TIMEOUT: Duration = Duration::from_secs(10);

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn send(addr: SocketAddr, method: &str) -> TcpStream {
    let mut socket = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        socket,
        "{method} / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    socket
}

fn check_method(addr: SocketAddr, method: &str, allow: &str) -> String {
    let mut response = String::new();
    send(addr, method).read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 405 "));
    assert!(
        headers
            .lines()
            .any(|line| line == format!("Allow: {allow}"))
    );
    body.to_owned()
}

fn exercise(source: &str, run: impl FnOnce(SocketAddr)) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Pressure.csxx"), source).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "Pressure.csxx", "--release"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let executable = dir.path().join(format!("bin/Release/Pressure{EXE_SUFFIX}"));
    let mut child = Server(
        Command::new(executable)
            .current_dir(dir.path())
            .env("CSXX_WORKERS", "1")
            .env("CSXX_GC_STRESS", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let output = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let port = BufReader::new(output).lines().next().unwrap().unwrap();
        let _ = tx.send(port);
    });
    let port = rx.recv_timeout(TIMEOUT).unwrap().parse().unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    run(addr);
    let deadline = Instant::now() + TIMEOUT;
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "listener did not exit");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(child.0.wait().unwrap().success());
}

#[test]
fn stalled_response_does_not_block_other_clients_or_prevent_shutdown() {
    exercise(SERVER, |addr| {
        let mut held = send(addr, "GET");
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            assert!(headers.len() < 4096);
            let mut byte = [0];
            held.read_exact(&mut byte).unwrap();
            headers.push(byte[0]);
        }
        let headers = String::from_utf8(headers).unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 "));
        assert!(headers.contains("Content-Length: 8388608\r\n"));

        assert_eq!(check_method(addr, "GET", "POST"), "use POST");
        let outcome = check_method(addr, "POST", "GET");
        if outcome == "buffered" {
            // The OS accepted every byte before cancellation arrived.
            let mut body = Vec::new();
            held.read_to_end(&mut body).unwrap();
            assert_eq!(body.len(), 1 << 23);
            assert!(body.iter().all(|&b| b == b'x'));
        } else {
            assert_eq!(outcome, "canceled");
        }
    });
}

#[test]
fn exit_cancels_an_unobserved_write_with_no_explicit_stop() {
    let mut held = None;
    exercise(
        r#"using System;
using System.Net;

var listener = new HttpListener();
listener.TimeoutMilliseconds = 60000;
listener.KeepAlive = true;
listener.Start(0);
Console.WriteLine(listener.Port);
string payload = "x";
for (int i = 0; i < 23; i++) payload += payload;
var first = await listener.GetContextAsync();
first.Response.CloseAsync(payload);
return 0;
"#,
        |addr| held = Some(send(addr, "GET")),
    );
    drop(held);
}

fn check_reply(socket: &mut TcpStream, path: &str, connection: &str, reuse: bool) {
    write!(
        socket,
        "GET /{path} HTTP/1.1\r\nHost: local\r\n{connection}\r\n"
    )
    .unwrap();
    let mut reply = BufReader::new(socket);
    let mut headers = String::new();
    loop {
        assert!(headers.len() < 4096);
        assert!(reply.read_line(&mut headers).unwrap() > 0);
        if headers.ends_with("\r\n\r\n") {
            break;
        }
    }
    assert!(headers.starts_with("HTTP/1.1 200 "));
    let policy = if reuse { "keep-alive" } else { "close" };
    assert!(
        headers.contains(&format!("Connection: {policy}\r\n")),
        "{headers}"
    );
    let mut body = vec![0; path.len() + 1];
    reply.read_exact(&mut body).unwrap();
    assert_eq!(body, format!("/{path}").as_bytes());
    if !reuse {
        assert_eq!(reply.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn parked_sockets_yield_to_new_clients_and_expire_independently() {
    exercise(
        r#"using System;
using System.Net;

using var server = new HttpListener();
server.MaxConnections = 1;
server.KeepAlive = true;
server.KeepAliveTimeoutMilliseconds = 2000;
server.MaxRequestsPerConnection = 3;
server.TimeoutMilliseconds = 20000;
server.Start(0);
Console.WriteLine(server.Port);
for (int n = 0; n < 9; n++) {
    var ctx = await server.GetContextAsync();
    // A user cannot override the peer's close token or the server's limit.
    ctx.Response.KeepAlive = ctx.Request.RawUrl != "/decline";
    await ctx.Response.CloseAsync(ctx.Request.RawUrl);
}
return 0;
"#,
        |addr| {
            let open = || {
                let s = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
                s.set_read_timeout(Some(TIMEOUT)).unwrap();
                s.set_write_timeout(Some(TIMEOUT)).unwrap();
                s
            };
            let mut first = open();
            check_reply(&mut first, "first", "", true);
            // The only handler stays free while this socket is parked. A
            // full idle pool advertises close before sending the response.
            check_reply(&mut open(), "second", "", false);
            check_reply(&mut first, "again", "Connection: Keep-Alive\r\n", true);
            check_reply(&mut first, "limit", "", false);
            check_reply(
                &mut open(),
                "peer",
                "Connection: Keep-Alive, \tClOsE\r\n",
                false,
            );
            check_reply(
                &mut open(),
                "repeat",
                "Connection: Close\r\nConnection: keep-alive\r\n",
                false,
            );
            check_reply(&mut open(), "decline", "", false);
            let mut idle = open();
            check_reply(&mut idle, "expire", "", true);
            assert_eq!(idle.read(&mut [0]).unwrap(), 0);
            check_reply(&mut open(), "after", "Connection: close\r\n", false);
        },
    );
}

#[test]
fn many_slow_uploads_leave_capacity_for_a_ready_client() {
    exercise(
        r#"using System;
using System.Net;
using System.Threading.Tasks;

using var server = new HttpListener();
server.MaxConnections = 1024;
try { server.MaxConnections = 1025; server.Start(0); return 2; }
catch (HttpListenerException error) {}
server.MaxConnections = 128;
server.KeepAlive = true;
server.TimeoutMilliseconds = 30000;
server.Start(0);
var accepts = new Task<HttpListenerContext>[128];
for (int i = 0; i < accepts.Length; i++) accepts[i] = server.GetContextAsync();
Console.WriteLine(server.Port);
var next = await Task.WhenAny(accepts);
var ctx = await next;
if (ctx.Request.RawUrl != "/ready") return 3;
await ctx.Response.CloseAsync(ctx.Request.RawUrl);
server.Stop();
int closed = 0;
foreach (var operation in accepts) {
    try { await operation; }
    catch (HttpListenerException error) { closed++; }
}
return closed == 127 ? 0 : 4;
"#,
        |addr| {
            let mut blocked = Vec::new();
            for _ in 0..96 {
                let mut socket = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
                socket.set_read_timeout(Some(TIMEOUT)).unwrap();
                socket.set_write_timeout(Some(TIMEOUT)).unwrap();
                write!(socket, "PUT /slow HTTP/1.1\r\nHost: local\r\nContent-Length: 10\r\nExpect: 100-continue\r\n\r\n").unwrap();
                let mut interim = [0; 25];
                socket.read_exact(&mut interim).unwrap();
                assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
                blocked.push(socket);
            }
            let mut fast = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
            fast.set_read_timeout(Some(TIMEOUT)).unwrap();
            check_reply(&mut fast, "ready", "Connection: close\r\n", false);
        },
    );
}

// Sending no body before Continue lets the client distinguish rejection
// during admission from a decoder error or a later failed response.
fn upload(addr: SocketAddr, length: usize) -> TcpStream {
    let mut socket = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(socket,
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\nExpect: 100-continue\r\n\r\n"
    ).unwrap();
    socket
}

fn expect_continue(socket: &mut TcpStream) {
    let mut interim = [0; 25];
    socket.read_exact(&mut interim).unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
}

fn expect_closed(socket: &mut TcpStream) {
    match socket.read(&mut [0]) {
        Ok(0) => (),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("expected close without any response, got {other:?}"),
    }
}

#[test]
fn body_budget_is_shared_before_continue_and_recovered_after_cancellation() {
    exercise(
        r#"using System;
using System.Net;
using System.Threading;

using var server = new HttpListener();
server.MaxConnections = 2;
server.MaxBufferedBytes = 32767;
try { server.Start(0); return 1; } catch (HttpListenerException e) {}
server.MaxBufferedBytes = 32768 + 4;
server.ListenBacklog = -1;
try { server.Start(0); return 2; } catch (HttpListenerException e) {}
server.ListenBacklog = 65536;
try { server.Start(0); return 3; } catch (HttpListenerException e) {}
server.ListenBacklog = 8;
server.TimeoutMilliseconds = 20000;
server.Start(0);
server.MaxBufferedBytes = 1000000;
var stop = new CancellationTokenSource();
var held = server.GetContextAsync(stop.Token);
var next = server.GetContextAsync();
Console.WriteLine(server.Port);
try { await next; return 4; }
catch (HttpListenerException e) { if (!e.Message.Contains("MaxBufferedBytes")) return 5; }

// The other slot can still reply without a body, even at the limit.
var health = await server.GetContextAsync();
health.Response.StatusCode = 204;
await health.Response.CloseAsync("");
var tooLarge = await server.GetContextAsync();
try { await tooLarge.Response.CloseAsync("a"); return 6; }
catch (HttpListenerException e) { if (!e.Message.Contains("MaxBufferedBytes")) return 7; }
stop.Cancel();
try { await held; return 8; } catch (OperationCanceledException e) {}

// A failed decode must release its entire body reservation and slot.
try { await server.GetContextAsync(); return 9; }
catch (HttpListenerException e) { if (!e.Message.Contains("UTF-8")) return 10; }

// Charge bytes, including multibyte UTF-8. Return the read credits
// before starting the reply even when the entire budget was occupied.
var recovered = await server.GetContextAsync();
await recovered.Response.CloseAsync(recovered.Request.Body);
return 0;
"#,
        |addr| {
            let mut held = upload(addr, 4);
            expect_continue(&mut held);
            expect_closed(&mut upload(addr, 1));
            let mut health = String::new();
            send(addr, "GET").read_to_string(&mut health).unwrap();
            assert!(health.starts_with("HTTP/1.1 204 "));
            expect_closed(&mut send(addr, "GET"));
            expect_closed(&mut held);
            let mut invalid = upload(addr, 4);
            expect_continue(&mut invalid);
            invalid.write_all(&[0xff; 4]).unwrap();
            expect_closed(&mut invalid);
            let mut fresh = upload(addr, 4);
            expect_continue(&mut fresh);
            fresh.write_all("éé".as_bytes()).unwrap();
            let mut result = String::new();
            fresh.read_to_string(&mut result).unwrap();
            assert_eq!(result.split_once("\r\n\r\n").unwrap().1, "éé");
        },
    );
}

#[test]
fn synchronous_budget_survives_faults_and_header_coalescing() {
    exercise(
        r#"using System;
using System.Net;

using var server = new HttpListener();
server.MaxConnections = 1;
server.MaxBufferedBytes = 16384 + 3;
server.TimeoutMilliseconds = 20000;
server.Start(0);
Console.WriteLine(server.Port);
try { server.GetContext(); return 1; }
catch (HttpListenerException e) { if (!e.Message.Contains("MaxBufferedBytes")) return 2; }
var ctx = server.GetContext();
try { ctx.Response.Close("éé"); return 3; }
catch (HttpListenerException e) { if (!e.Message.Contains("MaxBufferedBytes")) return 4; }
try { server.GetContext(); return 5; } catch (HttpListenerException e) {}
var last = server.GetContext();
last.Response.Close(last.Request.Body);
return 0;
"#,
        |addr| {
            let post = |body: &[u8]| {
                let mut socket = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
                socket.set_read_timeout(Some(TIMEOUT)).unwrap();
                let head = format!(
                    "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                socket.write_all(&[head.as_bytes(), body].concat()).unwrap();
                socket
            };
            expect_closed(&mut post(b"four"));
            expect_closed(&mut send(addr, "GET"));
            expect_closed(&mut post(&[0xff, 0xff, 0xff]));
            let mut response = String::new();
            post(b"abc").read_to_string(&mut response).unwrap();
            assert_eq!(response.split_once("\r\n\r\n").unwrap().1, "abc");
        },
    );
}
