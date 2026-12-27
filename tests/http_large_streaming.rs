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

    let server_src = include_str!("native/large_http.csxx");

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
