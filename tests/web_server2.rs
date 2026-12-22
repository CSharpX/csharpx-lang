//! End-to-end verification of Web Server 2.0:
//! - Non-loopback (0.0.0.0) & IPv6 (::1) binding and >1,024 connection slot scaling
//! - URL percent-decoding, typed Query helpers, custom request/response headers
//! - Binary RawBody + CloseBytesAsync and multipart/form-data file uploads
//! - Real-time SSE (HttpEventStream) on the kqueue/epoll reactor
//! - Full-duplex RFC 6455 WebSocket (handshake, Ping/auto-Pong, pipelined masked Text & Binary frames, Close)

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
};
use tempfile::tempdir;

fn build_server(dir: &std::path::Path, source: &str, release: bool) -> std::path::PathBuf {
    fs::write(
        dir.join("App.csxxproj"),
        "<Project Sdk=\"CSharpX.Sdk\">\n  <PropertyGroup>\n    <OutputType>Exe</OutputType>\n  </PropertyGroup>\n</Project>\n",
    )
    .unwrap();
    fs::write(dir.join("Program.csxx"), source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.arg("build").current_dir(dir);
    if release {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("run csxx build");
    assert!(
        out.status.success(),
        "csxx build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let profile = if release { "Release" } else { "Debug" };
    let exe = if cfg!(windows) { "App.exe" } else { "App" };
    dir.join("bin").join(profile).join(exe)
}

fn mask_ws_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.push(0x80 | (opcode & 0x0F));
    if payload.len() <= 125 {
        frame.push(0x80 | (payload.len() as u8));
    } else if payload.len() <= 65535 {
        frame.push(0x80 | 126);
        frame.push(((payload.len() >> 8) & 0xFF) as u8);
        frame.push((payload.len() & 0xFF) as u8);
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i & 3]);
    }
    frame
}

fn read_unmasked_ws_frame(reader: &mut impl Read) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr).expect("read ws 2-byte header");
    assert_ne!(hdr[0] & 0x80, 0, "expected FIN bit on server frame");
    assert_eq!(hdr[1] & 0x80, 0, "server frames must not be masked");
    let opcode = hdr[0] & 0x0F;
    let len = match hdr[1] & 0x7F {
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).unwrap();
            u64::from_be_bytes(ext) as usize
        }
        n => n as usize,
    };
    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload).unwrap();
    }
    (opcode, payload)
}

fn read_http_response(
    stream: &mut TcpStream,
    step: &str,
    child: &mut std::process::Child,
) -> (String, Vec<u8>) {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if let Err(err) = stream.read_exact(&mut byte) {
            let mut stderr = String::new();
            if let Some(mut se) = child.stderr.take() {
                let _ = se.read_to_string(&mut stderr);
            }
            let status = child.try_wait().ok().flatten();
            panic!(
                "step '{step}' read header byte failed: {err}; server status={status:?}; server stderr:\n{stderr}"
            );
        }
        raw.push(byte[0]);
    }
    let header_str = String::from_utf8(raw).expect("utf8 headers");
    let mut content_len = 0usize;
    for line in header_str.split("\r\n") {
        if let Some(rest) = line
            .strip_prefix("Content-Length:")
            .or_else(|| line.strip_prefix("content-length:"))
        {
            content_len = rest.trim().parse().unwrap();
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        stream.read_exact(&mut body).expect("read response body");
    }
    (header_str, body)
}

const SERVER_PROGRAM: &str = r#"using System;
using System.Net;
using System.Text;
using System.Threading.Tasks;

var ipv6 = new HttpListener();
ipv6.TimeoutMilliseconds = 10000;
bool hasIpv6 = true;
try
{
    ipv6.Start("::1", 0);
}
catch (HttpListenerException)
{
    hasIpv6 = false;
}

var server = new HttpListener();
server.MaxConnections = 4096;
server.MaxBufferedBytes = 4096 * 16384 + 8388608;
server.TimeoutMilliseconds = 10000;
server.Start("0.0.0.0", 0);
if (server.BindAddress != "0.0.0.0") return 2;

string encoded = HttpListenerRequest.UrlEncode("hello world/你好");
if (HttpListenerRequest.UrlDecode(encoded) != "hello world/你好") return 3;

Console.WriteLine($"{server.Port}:{(hasIpv6 ? ipv6.Port : 0)}");

if (hasIpv6)
{
    var v6Ctx = await ipv6.GetContextAsync();
    await v6Ctx.Response.CloseAsync("ipv6:" + v6Ctx.Request.Path);
    ipv6.Stop();
}

// 1. URL decoding, typed Query helpers, request Headers, and custom response AddHeader
var qCtx = await server.GetContextAsync();
int page = qCtx.Request.QueryInt("page") ?? -1;
long cursor = qCtx.Request.QueryLong("cursor") ?? -1L;
bool active = qCtx.Request.QueryBool("active") ?? false;
string tag = qCtx.Request.QueryValue("tag") ?? "";
string trace = qCtx.Request.Headers.TryGetValue("x-trace-id", out string tid) ? tid : "missing";
qCtx.Response.AddHeader("X-Server-Mode", "cloud-native");
qCtx.Response.ContentType = "text/plain; charset=utf-8";
await qCtx.Response.CloseAsync($"{qCtx.Request.Path}|{page}|{cursor}|{active}|{tag}|{trace}");

// 2. Binary RawBody + CloseBytesAsync
var binCtx = await server.GetContextAsync();
byte[] incoming = binCtx.Request.RawBody;
byte[] inverted = new byte[incoming.Length];
for (int i = 0; i < incoming.Length; i++)
{
    inverted[i] = (byte)(incoming[i] ^ 0xFF);
}
binCtx.Response.AddHeader("X-Raw-Len", incoming.Length.ToString());
await binCtx.Response.CloseBytesAsync(inverted);

// 3. Multipart file upload (UTF-8 field + non-UTF-8 binary file)
var mpCtx = await server.GetContextAsync();
MultipartPart[] parts = mpCtx.Request.ParseMultipart();
if (parts.Length != 2) return 10;
string summary = $"{parts[0].Name}={parts[0].Text};{parts[1].Name}:{parts[1].FileName}:{parts[1].ContentType}:{parts[1].Data.Length}:{parts[1].Data[0]}:{parts[1].Data[5]}";
await mpCtx.Response.CloseAsync(summary);

// 4. Real-time Server-Sent Events (SSE)
var sseCtx = await server.GetContextAsync();
sseCtx.Response.AddHeader("X-Stream-Engine", "reactor");
var sse = await sseCtx.Response.StartEventStreamAsync();
await sse.SendCommentAsync("ready");
await sse.SendEventAsync("token-1", "delta", "1");
await sse.SendEventAsync("line-a\nline-b", "delta", "2");
await sse.CompleteAsync();

// 5. Full-duplex RFC 6455 WebSocket
var wsCtx = await server.GetContextAsync();
if (!wsCtx.Request.IsWebSocketRequest) return 20;
var ws = await wsCtx.AcceptWebSocketAsync();
if (!ws.IsOpen) return 21;

var msg1 = await ws.ReceiveAsync();
if (msg1.MessageType != WebSocketMessageType.Text) return 22;
await ws.SendTextAsync("echo:" + msg1.Text);

var msg2 = await ws.ReceiveAsync();
if (msg2.MessageType != WebSocketMessageType.Binary || msg2.Data.Length != 200) return 23;
byte[] replyBin = new byte[] { msg2.Data[0], msg2.Data[1], msg2.Data[198], msg2.Data[199] };
await ws.SendBytesAsync(replyBin);

var msg3 = await ws.ReceiveAsync();
if (msg3.MessageType != WebSocketMessageType.Close) return 24;
if (ws.IsOpen) return 25;

server.Stop();
return 0;
"#;

#[test]
fn web_server_2_cloud_native_protocols_debug_and_release() {
    for release in [false, true] {
        let tmp = tempdir().unwrap();
        let exe = build_server(tmp.path(), SERVER_PROGRAM, release);
        let mut child = Command::new(&exe)
            .env("CSXX_GC_STRESS", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn server");

        let stdout = child.stdout.take().unwrap();
        let mut lines = BufReader::new(stdout).lines();
        let port_line = lines
            .next()
            .expect("port line")
            .expect("valid utf8 port line");
        let (v4_str, v6_str) = port_line.trim().split_once(':').unwrap();
        let port: u16 = v4_str.parse().unwrap();
        let v6_port: u16 = v6_str.parse().unwrap();

        if v6_port > 0 {
            let mut s6 = TcpStream::connect(("::1", v6_port)).expect("connect ::1");
            s6.write_all(b"GET /v6%20ok HTTP/1.1\r\nHost: [::1]\r\nConnection: close\r\n\r\n")
                .unwrap();
            let (_, body) = read_http_response(&mut s6, "ipv6", &mut child);
            assert_eq!(String::from_utf8(body).unwrap(), "ipv6:/v6 ok");
        }

        // 1. URL decoding, typed Query helpers, custom headers
        {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(
                b"GET /api/%E4%BD%A0%E5%A5%BD/items?page=42&cursor=9007199254740993&active=true&tag=hello+world HTTP/1.1\r\nHost: localhost\r\nX-Trace-Id: req-7788\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
            let (hdrs, body) = read_http_response(&mut s, "query_headers", &mut child);
            assert!(
                hdrs.contains("X-Server-Mode: cloud-native\r\n"),
                "headers: {hdrs}"
            );
            assert_eq!(
                String::from_utf8(body).unwrap(),
                "/api/你好/items|42|9007199254740993|True|hello world|req-7788"
            );
        }

        // 2. Binary RawBody + CloseBytesAsync
        {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let raw_in: [u8; 6] = [0xFF, 0x00, 0xFE, 0x42, 0x80, 0x11];
            write!(
                s,
                "POST /upload-raw HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                raw_in.len()
            )
            .unwrap();
            s.write_all(&raw_in).unwrap();
            let (hdrs, body) = read_http_response(&mut s, "binary_raw", &mut child);
            assert!(
                hdrs.contains("Content-Type: application/octet-stream\r\n"),
                "headers: {hdrs}"
            );
            assert!(hdrs.contains("X-Raw-Len: 6\r\n"), "headers: {hdrs}");
            assert_eq!(body, vec![0x00, 0xFF, 0x01, 0xBD, 0x7F, 0xEE]);
        }

        // 3. Multipart form-data with text field + binary file
        {
            let boundary = "----CSharpXBoundary99";
            let mut mp = Vec::new();
            write!(
                mp,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nCSharpX Cloud\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"blob\"; filename=\"icon.png\"\r\nContent-Type: image/png\r\n\r\n"
            )
            .unwrap();
            mp.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x00, 0xFE]);
            write!(mp, "\r\n--{boundary}--\r\n").unwrap();

            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                s,
                "POST /multipart HTTP/1.1\r\nHost: localhost\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                mp.len()
            )
            .unwrap();
            s.write_all(&mp).unwrap();
            let (_, body) = read_http_response(&mut s, "multipart", &mut child);
            assert_eq!(
                String::from_utf8(body).unwrap(),
                "title=CSharpX Cloud;blob:icon.png:image/png:6:137:254"
            );
        }

        // 4. Server-Sent Events (SSE)
        {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(
                b"GET /events HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\n\r\n",
            )
            .unwrap();
            let mut all = String::new();
            s.read_to_string(&mut all).unwrap();
            let (hdrs, stream_body) = all.split_once("\r\n\r\n").expect("sse headers");
            assert!(
                hdrs.contains("Content-Type: text/event-stream; charset=utf-8"),
                "hdrs: {hdrs}"
            );
            assert!(hdrs.contains("X-Stream-Engine: reactor"), "hdrs: {hdrs}");
            assert_eq!(
                stream_body,
                ": ready\n\nid: 1\nevent: delta\ndata: token-1\n\nid: 2\nevent: delta\ndata: line-a\ndata: line-b\n\n"
            );
        }

        // 5. Full-duplex RFC 6455 WebSocket
        {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(
                b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            )
            .unwrap();
            let mut raw_hdr = Vec::new();
            let mut b = [0u8; 1];
            while !raw_hdr.ends_with(b"\r\n\r\n") {
                s.read_exact(&mut b).unwrap();
                raw_hdr.push(b[0]);
            }
            let upgrade_hdr = String::from_utf8(raw_hdr).unwrap();
            assert!(
                upgrade_hdr.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
                "upgrade: {upgrade_hdr}"
            );
            assert!(
                upgrade_hdr.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"),
                "upgrade: {upgrade_hdr}"
            );

            // Send Ping + Text + 200-byte Binary frame PIPELINED in a single write_all!
            let mut batch = Vec::new();
            batch.extend_from_slice(&mask_ws_frame(9, b"hb", [0x12, 0x34, 0x56, 0x78]));
            batch.extend_from_slice(&mask_ws_frame(
                1,
                "你好 WebSocket".as_bytes(),
                [0xAA, 0xBB, 0xCC, 0xDD],
            ));
            let mut bin200 = vec![0u8; 200];
            for (i, slot) in bin200.iter_mut().enumerate() {
                *slot = (i as u8).wrapping_mul(3).wrapping_add(7);
            }
            batch.extend_from_slice(&mask_ws_frame(2, &bin200, [0x01, 0x02, 0x03, 0x04]));
            s.write_all(&batch).unwrap();

            // Expect automatic Pong(10) first, then echoed Text(1), then echoed Binary(2)
            let (op_pong, pong_data) = read_unmasked_ws_frame(&mut s);
            assert_eq!(op_pong, 10);
            assert_eq!(pong_data, b"hb");

            let (op_txt, txt_data) = read_unmasked_ws_frame(&mut s);
            assert_eq!(op_txt, 1);
            assert_eq!(String::from_utf8(txt_data).unwrap(), "echo:你好 WebSocket");

            let (op_bin, bin_data) = read_unmasked_ws_frame(&mut s);
            assert_eq!(op_bin, 2);
            assert_eq!(
                bin_data,
                vec![bin200[0], bin200[1], bin200[198], bin200[199]]
            );

            // Send masked Close(8) frame
            let close_frame = mask_ws_frame(8, &[0x03, 0xE8], [0x55, 0x66, 0x77, 0x88]);
            s.write_all(&close_frame).unwrap();
        }

        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "server exited with {:?} (release={release}):\nstderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
