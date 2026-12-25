//! End-to-end verification of >8 MiB HTTP payloads, incoming chunked transfer
//! decoding, and zero-buffering chunked/file/stream HTTP response streaming.

use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    process::Command,
};

#[test]
fn large_bodies_chunked_uploads_and_zero_buffering_response_streaming() {
    let dir = tempfile::tempdir().unwrap();
    let big_file = dir.path().join("asset_18mb.bin");
    let file_len = 18 * 1024 * 1024 + 321;
    let mut file_bytes = vec![0u8; file_len];
    for (i, b) in file_bytes.iter_mut().enumerate() {
        *b = ((i * 131 + 17) & 0xFF) as u8;
    }
    fs::write(&big_file, &file_bytes).unwrap();

    let server_src = r#"using System;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Text;
using System.Threading.Tasks;

string assetPath = args[0];

// 1. Default 8 MiB response streaming works for 20 MiB without raising MaxResponseBodyBytes!
using var streamServer = new HttpListener();
streamServer.TimeoutMilliseconds = 30000;
streamServer.Start(0);

var streamClient = new HttpClient();
streamClient.TimeoutMilliseconds = 30000;
streamClient.MaxResponseContentBufferSize = 32 * 1024 * 1024;
string streamBase = $"http://127.0.0.1:{streamServer.Port}";

// 1a. StartChunkedAsync streaming 20 MiB in 64 KiB chunks while MaxResponseBodyBytes == 8 MiB
var chunkDownload = streamClient.GetBytesAsync(streamBase + "/stream-chunked");
var ctx1 = await streamServer.GetContextAsync();
ctx1.Response.ContentType = "application/octet-stream";
ctx1.Response.AddHeader("X-Stream-Mode", "chunked-20m");
var outChunked = await ctx1.Response.StartChunkedAsync();
byte[] chunkBuf = new byte[65536];
for (int i = 0; i < chunkBuf.Length; i++) chunkBuf[i] = (byte)((i * 7 + 3) & 255);
int totalChunks = 320; // 320 * 64 KiB = 20 MiB
for (int c = 0; c < totalChunks; c++)
{
    chunkBuf[0] = (byte)(c & 255);
    await outChunked.WriteBytesAsync(chunkBuf);
}
await outChunked.CompleteAsync();
byte[] receivedChunked = await chunkDownload;
if (receivedChunked.Length != totalChunks * 65536) return 10;
for (int c = 0; c < totalChunks; c++)
{
    if (receivedChunked[c * 65536] != (byte)(c & 255)) return 11;
    if (receivedChunked[c * 65536 + 65535] != chunkBuf[65535]) return 12;
}

// 1b. SendFileAsync streaming 18+ MiB file from disk with O(1) 64 KiB buffer
var fileDownload = streamClient.GetBytesAsync(streamBase + "/stream-file");
var ctx2 = await streamServer.GetContextAsync();
await ctx2.Response.SendFileAsync(assetPath);
byte[] receivedFile = await fileDownload;
if (receivedFile.Length != 18 * 1024 * 1024 + 321) return 20;
if (receivedFile[0] != 17 || receivedFile[1] != 148) return 21;
int lastIdx = receivedFile.Length - 1;
if (receivedFile[lastIdx] != (byte)((lastIdx * 131 + 17) & 255)) return 22;

// 1c. SendStreamAsync from MemoryStream (chunked mode, contentLength = -1)
byte[] memPayload = new byte[200000];
for (int i = 0; i < memPayload.Length; i++) memPayload[i] = (byte)((i * 29 + 5) & 255);
var memDownload = streamClient.GetBytesAsync(streamBase + "/stream-mem");
var ctx3 = await streamServer.GetContextAsync();
using (var ms = new MemoryStream(memPayload))
{
    await ctx3.Response.SendStreamAsync(ms);
}
byte[] receivedMem = await memDownload;
if (receivedMem.Length != memPayload.Length || receivedMem[199999] != memPayload[199999]) return 25;
streamServer.Stop();

// 2. Buffered >8 MiB request & response bodies (12 MiB binary upload + 12 MiB response)
using var largeServer = new HttpListener();
largeServer.TimeoutMilliseconds = 30000;
largeServer.AllowBinaryBody = true;
largeServer.MaxRequestBodyBytes = 24 * 1024 * 1024;
largeServer.MaxResponseBodyBytes = 24 * 1024 * 1024;
largeServer.Start(0);

string largeBase = $"http://127.0.0.1:{largeServer.Port}";
int twelveMb = 12 * 1024 * 1024 + 19;
byte[] uploadData = new byte[twelveMb];
for (int i = 0; i < uploadData.Length; i++) uploadData[i] = (byte)((i * 43 + 9) & 255);

var client = new HttpClient();
client.TimeoutMilliseconds = 30000;
client.MaxResponseContentBufferSize = 24 * 1024 * 1024;
client.AllowBinaryResponse = true;

var uploadTask = client.PostBytesAsync(
    largeBase + "/upload-12m",
    new ByteArrayContent(uploadData, "application/octet-stream"));
var upCtx = await largeServer.GetContextAsync();
if (upCtx.Request.RawBody.Length != twelveMb) return 30;
if (upCtx.Request.RawBody[0] != 9 || upCtx.Request.RawBody[twelveMb - 1] != uploadData[twelveMb - 1])
    return 31;
await upCtx.Response.CloseBytesAsync(upCtx.Request.RawBody);

var uploadResp = await uploadTask;
if (uploadResp.StatusCode != 200 || uploadResp.RawBody.Length != twelveMb) return 32;
if (uploadResp.RawBody[twelveMb - 1] != uploadData[twelveMb - 1]) return 33;

// 3. Print port for external raw TCP Transfer-Encoding: chunked 10 MiB upload test
Console.WriteLine(largeServer.Port);
var chunkReqCtx = await largeServer.GetContextAsync();
if (chunkReqCtx.Request.RawBody.Length != 10 * 1024 * 1024 + 7) return 40;
await chunkReqCtx.Response.CloseAsync("chunked-len=" + chunkReqCtx.Request.RawBody.Length);

// Also verify synchronous GetContext() chunked request decoding
var syncChunkCtx = largeServer.GetContext();
if (syncChunkCtx.Request.Body != "hello chunked world!") return 41;
syncChunkCtx.Response.Close("sync-ok:" + syncChunkCtx.Request.Body);

Console.WriteLine("ALL_OK");
return 0;
"#;

    fs::write(dir.path().join("LargeHttp.csxx"), server_src).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "LargeHttp.csxx", "--release", "--print-path"])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = String::from_utf8(build.stdout).unwrap().trim().to_owned();

    let mut child = Command::new(&exe)
        .current_dir(dir.path())
        .arg(&big_file)
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut port_line = String::new();
    std::io::BufRead::read_line(&mut stdout, &mut port_line).unwrap();
    let port: u16 = port_line.trim().parse().unwrap_or_else(|e| {
        let mut err = String::new();
        if let Some(mut se) = child.stderr.take() {
            let _ = se.read_to_string(&mut err);
        }
        let status = child.wait().ok();
        panic!("failed to parse port '{port_line}': {e}; status={status:?}; stderr={err}");
    });

    // 3a. Send a 10 MiB + 7 byte request using Transfer-Encoding: chunked with chunk extension & trailer!
    {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.write_all(
            b"POST /chunked-upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        )
        .unwrap();
        let total = 10 * 1024 * 1024 + 7;
        let mut sent = 0usize;
        let piece = vec![0xABu8; 65536];
        while sent < total {
            let n = (total - sent).min(piece.len());
            if sent == 0 {
                write!(sock, "{n:X};ext=alpha\r\n").unwrap();
            } else {
                write!(sock, "{n:x}\r\n").unwrap();
            }
            sock.write_all(&piece[..n]).unwrap();
            sock.write_all(b"\r\n").unwrap();
            sent += n;
        }
        sock.write_all(b"0\r\nX-Checksum: ok\r\n\r\n").unwrap();
        let mut resp = String::new();
        sock.read_to_string(&mut resp).unwrap();
        assert!(
            resp.contains("chunked-len=10485767"),
            "unexpected chunked upload response: {resp}"
        );
    }

    // 3b. Send a synchronous chunked request across tiny chunks
    {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.write_all(
            b"POST /sync-chunked HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: text/plain\r\nTransfer-Encoding: Chunked\r\n\r\n6\r\nhello \r\n8\r\nchunked \r\n6\r\nworld!\r\n0\r\n\r\n",
        )
        .unwrap();
        let mut resp = String::new();
        sock.read_to_string(&mut resp).unwrap();
        assert!(
            resp.contains("sync-ok:hello chunked world!"),
            "unexpected sync chunked response: {resp}"
        );
    }

    let mut rest = String::new();
    stdout.read_to_string(&mut rest).unwrap();
    let status = child.wait().unwrap();
    assert!(
        status.success(),
        "LargeHttp exited with {status:?}; rest={rest}"
    );
    assert_eq!(rest.trim(), "ALL_OK");
}
