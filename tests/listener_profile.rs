//! Check the native listener's optional profile against real loopback traffic.
use serde_json::Value;
use std::{
    collections::HashSet,
    env::consts::EXE_SUFFIX,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(15);
const GET: &[u8] = b"GET /private-route HTTP/1.1\r\nHost: private-host\r\n\r\n";

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect(addr: SocketAddr) -> TcpStream {
    let socket = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    socket
}

fn response(socket: &mut TcpStream, body: &str, connection: &str) -> usize {
    let expected = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n{body}",
        body.len()
    );
    let mut bytes = vec![0; expected.len()];
    socket.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, expected.as_bytes());
    bytes.len()
}

fn exercise(source: &str, run: impl FnOnce(SocketAddr)) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("listener.json");
    fs::write(dir.path().join("Trace.csxx"), source).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "Trace.csxx", "--release"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let app = dir.path().join(format!("bin/Release/Trace{EXE_SUFFIX}"));
    let mut server = Server(
        Command::new(app)
            .current_dir(dir.path())
            .env("CSXX_GC_PROFILE", &profile)
            .env("CSXX_GC_PROFILE_MODE", "events")
            .env("CSXX_WORKERS", "1")
            .env("CSXX_GC_STRESS", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let output = server.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        if let Some(Ok(line)) = BufReader::new(output).lines().next() {
            let _ = tx.send(line);
        }
    });
    let port = rx.recv_timeout(TIMEOUT).unwrap().parse().unwrap();
    run(SocketAddr::from(([127, 0, 0, 1], port)));
    let deadline = Instant::now() + TIMEOUT;
    while server.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "listener did not shut down");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(server.0.wait().unwrap().success());
    let raw = fs::read_to_string(profile).unwrap();
    assert!(!raw.contains("private-"));
    let json: Value = serde_json::from_str(&raw).unwrap();
    let events = json["events"].as_array().unwrap();
    let mut requests: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "listener")
        .cloned()
        .collect();
    requests.sort_by_key(|e| e["heap_id"].as_u64().unwrap());
    let mut heaps: HashSet<_> = events
        .iter()
        .filter(|e| e["type"] == "heap")
        .map(|e| e["heap_id"].as_u64().unwrap())
        .collect();
    // Check uniqueness and heap links without assuming the order of writes.
    for row in &requests {
        assert!(heaps.remove(&row["heap_id"].as_u64().unwrap()));
        if let Some(reply) = row["reply_heap_id"].as_u64() {
            assert!(heaps.remove(&reply));
        }
        let mut last = 0;
        for phase in [
            "submitted_ns",
            "accepted_ns",
            "read_completed_ns",
            "decode_started_ns",
            "decoded_ns",
            "delivered_ns",
            "reply_submitted_ns",
            "write_started_ns",
            "finished_ns",
        ] {
            if !row.get(phase).unwrap().is_null() {
                let at = row[phase].as_u64().unwrap();
                assert!(at > 0 && at >= last, "{phase} in {row}");
                last = at;
            }
        }
        assert!(row["submitted_ns"].is_u64() && row["finished_ns"].is_u64());
        assert!(row["peak_buffered"].as_u64().unwrap() <= row["body_budget"].as_u64().unwrap());
    }
    requests
}

#[test]
fn linked_request_records_track_first_delivery_reuse_and_wire_bytes() {
    let source = r#"using System;
using System.Net;
using System.Threading.Tasks;

using var listener = new HttpListener();
listener.MaxConnections = 2;
listener.KeepAlive = true;
listener.MaxRequestsPerConnection = 2;
listener.TimeoutMilliseconds = 10000;
listener.Start(0);
var first = listener.GetContextAsync();
Console.WriteLine(listener.Port);
while (!first.IsCompleted) await Task.Delay(1);
await Task.Delay(3);
var request = await first;
await Task.Delay(3);
await request.Response.CloseAsync("private-reply π");
if (first.Result != request) return 1;
var left = listener.GetContextAsync();
var right = listener.GetContextAsync();
var pair = await Task.WhenAll(left, right);
for (int i = 0; i < 2; i++) {
    pair[i].Response.KeepAlive = false;
    pair[i].Response.Close("private-end");
}
if (left.Result != pair[0] || right.Result != pair[1]) return 2;
return 0;
"#;
    let mut first_bytes = 0;
    let mut next_bytes = 0;
    let rows = exercise(source, |addr| {
        let mut socket = connect(addr);
        socket.write_all(GET).unwrap();
        first_bytes = response(&mut socket, "private-reply π", "keep-alive");
        socket.write_all(GET).unwrap();
        let mut other = connect(addr);
        other.write_all(GET).unwrap();
        next_bytes = response(&mut socket, "private-end", "close");
        assert_eq!(response(&mut other, "private-end", "close"), next_bytes);
    });
    assert_eq!(rows.len(), 3);
    let first = &rows[0];
    assert_eq!(first["delivery"], "wait");
    assert_eq!(first["request_number"], 1);
    assert_eq!(first["parked"], true);
    assert_eq!(first["response_bytes"], first_bytes);
    assert!(first["reply_heap_id"].is_u64());
    assert_eq!(rows[2]["active_slots"], 2);
    assert_eq!(rows.iter().filter(|r| r["request_number"] == 2).count(), 1);
    for row in &rows {
        assert_eq!(row["outcome"], "ok");
        assert_eq!(row["status"], 200);
        assert_eq!(row["capacity"], 2);
        for (key, value) in row.as_object().unwrap() {
            if key.ends_with("_ns") {
                assert!(value.is_u64(), "{key} in {row}");
            }
        }
    }
    for row in &rows[1..] {
        assert_eq!(row["delivery"], "when_all");
        assert_eq!(row["parked"], false);
        assert!(row["reply_heap_id"].is_null());
        assert_eq!(row["response_bytes"], next_bytes);
    }
}

#[test]
fn concurrent_reuse_keeps_inline_and_large_transfers_private() {
    let source = r#"using System;
using System.Net;
using System.Threading.Tasks;

using var server = new HttpListener();
server.MaxConnections = 32;
server.MaxBufferedBytes = 32 * 16384 + 32 * 1024;
server.KeepAlive = true;
server.MaxRequestsPerConnection = 3;
server.TimeoutMilliseconds = 15000;
server.KeepAliveTimeoutMilliseconds = 15000;
server.Start(0);
Console.WriteLine(server.Port);
for (int round = 0; round < 3; round++) {
    var reads = new Task<HttpListenerContext>[32];
    for (int i = 0; i < reads.Length; i++) reads[i] = server.GetContextAsync();
    var contexts = await Task.WhenAll(reads);
    var writes = new Task[32];
    for (int i = 0; i < contexts.Length; i++) {
        var ctx = contexts[i];
        if (!ctx.Request.Body.Contains(ctx.Request.RawUrl)) return 1;
        writes[i] = ctx.Response.CloseAsync(ctx.Request.Body);
    }
    await Task.WhenAll(writes);
}
try { await server.GetContextAsync(); return 2; }
catch (HttpListenerException error) {
    if (!error.Message.Contains("16 KiB")) return 3;
}
var recovered = await server.GetContextAsync();
recovered.Response.KeepAlive = false;
await recovered.Response.CloseAsync(recovered.Request.RawUrl);
return 0;
"#;
    let mut rows = exercise(source, |addr| {
        let mut peers: Vec<_> = (0..32).map(|_| connect(addr)).collect();
        for round in 1..=3 {
            let size = if round == 2 { 1024 } else { 16 };
            let path = |i| format!("/private-{round}-{i:02}");
            let body = |i| format!("{:x<width$}", path(i), width = size);
            let mut tails = Vec::new();
            for (i, peer) in peers.iter_mut().enumerate() {
                let n = if round == 2 {
                    [256, 257, 16384, 128][i % 4]
                } else {
                    128
                };
                let mut packet = format!(
                    "POST {} HTTP/1.1\r\nHost: local\r\nContent-Length: {size}\r\nExpect: 100-continue\r\nX-Pad: ",
                    path(i)
                );
                packet.push_str(&"p".repeat(n - packet.len() - 4));
                packet.push_str("\r\n\r\n");
                let tail = packet.split_off(100);
                peer.write_all(packet.as_bytes()).unwrap();
                tails.push(tail);
            }
            // Hold all the body credits before completing any upload.
            // Returning bodies in reverse order also exercises the handoff
            // from the reactor to a single completion worker under GC stress.
            for (peer, tail) in peers.iter_mut().zip(tails) {
                peer.write_all(tail.as_bytes()).unwrap();
            }
            for peer in &mut peers {
                let mut interim = [0; 25];
                peer.read_exact(&mut interim).unwrap();
                assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
            }
            for (i, peer) in peers.iter_mut().enumerate().rev() {
                peer.write_all(body(i).as_bytes()).unwrap();
            }
            for (i, peer) in peers.iter_mut().enumerate() {
                let policy = if round == 3 { "close" } else { "keep-alive" };
                response(peer, &body(i), policy);
            }
        }
        // The exact limit succeeded above. No delimiter at the limit
        // must release both the large buffer and the listener slot.
        let mut invalid = connect(addr);
        invalid.write_all(&[b'x'; 16384]).unwrap();
        assert_eq!(invalid.read(&mut [0]).unwrap(), 0);
        let mut recovered = connect(addr);
        recovered.write_all(GET).unwrap();
        response(&mut recovered, "/private-route", "close");
    });
    assert_eq!(rows.len(), 98);
    let failed = rows.remove(96);
    assert_eq!(failed["outcome"], "read_error");
    assert_eq!(failed["read_buffer_bytes"], 16384);
    let mut large_reads = Vec::new();
    for row in &rows {
        assert_eq!(row["outcome"], "ok");
        if row["request_number"] == 2 {
            assert_eq!(row["peak_buffered"], 32 * 1024);
            assert_eq!(row["write_buffer_bytes"], row["response_bytes"]);
            large_reads.push(row["read_buffer_bytes"].as_u64().unwrap());
        } else {
            assert_eq!(row["read_buffer_bytes"], 0);
            assert_eq!(row["write_buffer_bytes"], 0);
        }
    }
    large_reads.sort_unstable();
    assert_eq!(
        large_reads,
        [vec![1024; 16], vec![16384; 8], vec![17408; 8]].concat()
    );
}

#[test]
fn faults_and_cancellations_count_once_without_fabricated_work() {
    let source = r#"using System;
using System.Net;
using System.Threading;

using var server = new HttpListener();
server.MaxConnections = 1;
server.MaxBufferedBytes = 16384 + 4;
server.Start(0);
var stop = new CancellationTokenSource();
stop.Cancel();
try { await server.GetContextAsync(stop.Token); return 1; }
catch (OperationCanceledException) {}
server.TimeoutMilliseconds = 10;
try { await server.GetContextAsync(); return 2; }
catch (HttpListenerException) {}
server.TimeoutMilliseconds = 10000;
var reading = server.GetContextAsync();
try { await server.GetContextAsync(); return 3; }
catch (HttpListenerException) {}
Console.WriteLine(server.Port);
try { await reading; return 4; }
catch (HttpListenerException) {}
try { await server.GetContextAsync(); return 5; }
catch (HttpListenerException) {}
var denied = await server.GetContextAsync();
try { await denied.Response.CloseAsync("private-reply"); return 6; }
catch (HttpListenerException) {}
var sync = await server.GetContextAsync();
try { sync.Response.Close("private-reply"); return 7; }
catch (HttpListenerException) {}
var canceled = await server.GetContextAsync();
try { await canceled.Response.CloseAsync("skip", stop.Token); return 8; }
catch (OperationCanceledException) {}
var invalid = await server.GetContextAsync();
invalid.Response.StatusCode = 204;
try { await invalid.Response.CloseAsync("bad"); return 9; }
catch (HttpListenerException) {}
var recovered = await server.GetContextAsync();
await recovered.Response.CloseAsync("done");
var pending = server.GetContextAsync();
server.Stop();
try { await pending; return 10; }
catch (HttpListenerException) {}
return 0;
"#;
    let mut bytes = 0;
    let rows = exercise(source, |addr| {
        for packet in [
            &b"POST / HTTP/1.1\r\nHost: private-host\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n"[..],
            &b"POST / HTTP/1.1\r\nHost: private-host\r\nContent-Length: 1\r\n\r\n\xff"[..],
            GET,
            GET,
            GET,
            GET,
        ] {
            let mut socket = connect(addr);
            socket.write_all(packet).unwrap();
            assert_eq!(socket.read(&mut [0; 1]).unwrap(), 0);
        }
        let mut socket = connect(addr);
        socket.write_all(GET).unwrap();
        bytes = response(&mut socket, "done", "close");
    });
    let outcomes = [
        "canceled",
        "timeout",
        "budget",
        "capacity",
        "decode_error",
        "budget",
        "budget",
        "canceled",
        "write_error",
        "ok",
        "stopped",
    ];
    assert_eq!(rows.len(), outcomes.len());
    for (i, (row, outcome)) in rows.iter().zip(outcomes).enumerate() {
        assert_eq!(row["outcome"], outcome, "{i} in {row}");
        assert_eq!(row["body_budget"], 4);
        assert_eq!(row["active_slots"], 1);
        assert_eq!(row["response_bytes"], if i == 9 { bytes } else { 0 });
        assert_eq!(row["write_started_ns"].is_u64(), i == 9);
        assert_eq!(row["delivered_ns"].is_u64(), (5..=9).contains(&i));
        assert_eq!(row["decoded_ns"].is_u64(), (5..=9).contains(&i));
    }
    assert_eq!(rows[3]["slot"], -1);
    assert!(rows[0]["accepted_ns"].is_null());
    assert!(rows[1]["accepted_ns"].is_null());
    assert_eq!(rows[9]["peak_buffered"], 4);
}

#[test]
fn collecting_unobserved_tasks_does_not_count_as_delivery() {
    let rows = exercise(
        r#"using System;
using System.Net;
using System.Threading;
using System.Threading.Tasks;

// Leave the listener and the completed tasks for the collector. IsCompleted
// and automatic adoption during a sweep must not consume either result.
var server = new HttpListener();
server.Start(0);
var stop = new CancellationTokenSource();
var canceled = server.GetContextAsync(stop.Token);
stop.Cancel();
while (!canceled.IsCompleted) await Task.Delay(1);
var unused = server.GetContextAsync();
Console.WriteLine(server.Port);
while (!unused.IsCompleted) await Task.Delay(1);
return 0;
"#,
        |addr| {
            let mut socket = connect(addr);
            socket.write_all(GET).unwrap();
            assert_eq!(socket.read(&mut [0; 1]).unwrap(), 0);
        },
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["outcome"], "canceled");
    assert_eq!(rows[1]["outcome"], "abandoned");
    assert!(rows[1]["decoded_ns"].is_u64());
    for row in rows {
        assert_eq!(row["delivery"], "none");
        assert!(row["delivered_ns"].is_null());
        assert!(row["reply_submitted_ns"].is_null());
        assert_eq!(row["response_bytes"], 0);
    }
}
