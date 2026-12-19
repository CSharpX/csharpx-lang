//! Install the routing library as a source package and use it with one worker.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn cli(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_WORKERS", "1")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

fn packaged_app(root: &Path, program: &str) {
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/CSharpX.Routing");
    let run = |args: &[&str]| cli(root, args);
    run(&[
        "pack",
        lib.to_str().unwrap(),
        "--version",
        env!("CARGO_PKG_VERSION"),
        "--output",
        ".",
    ]);
    run(&["new", "App"]);
    run(&[
        "add",
        concat!("CSharpX.Routing.", env!("CARGO_PKG_VERSION"), ".csxxpkg"),
        "--project",
        "App",
    ]);
    fs::write(root.join("App/Program.csxx"), program).unwrap();
}

#[test]
fn packaged_routes_dispatch_and_isolate_handler_faults() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    packaged_app(root, include_str!("native/routing.csxx"));
    let run = |args: &[&str]| cli(root, args);
    assert_eq!(run(&["run", "App"]), "dispatch\nisolated\n");
    assert_eq!(run(&["run", "App", "--release"]), "dispatch\nisolated\n");
}

#[test]
fn owner_waits_on_reply_promises_without_blocking_or_crossing_slots() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    packaged_app(root, include_str!("native/routing_reply.csxx"));
    assert_eq!(cli(root, &["run", "App"]), "owner replies\n");
    assert_eq!(cli(root, &["run", "App", "--release"]), "owner replies\n");
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn middleware_and_bearer_are_per_request_and_logs_are_redacted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    packaged_app(root, include_str!("native/middleware.csxx"));
    cli(root, &["build", "App", "--release"]);
    let binary = root.join(format!("App/bin/Release/App{EXE_SUFFIX}"));
    let mut server = Server(
        Command::new(binary)
            .current_dir(root)
            .env("CSXX_WORKERS", "1")
            .env("CSXX_GC_STRESS", "1")
            .env_remove("CSXX_GC_STATS")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let timeout = Duration::from_secs(15);
    let output = server.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Some(Ok(line)) = BufReader::new(output).lines().next() {
            let _ = tx.send(line);
        }
    });
    let port = rx.recv_timeout(timeout).unwrap();
    let address = ("127.0.0.1", port.trim().parse::<u16>().unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    let mut logs = Vec::new();
    let auth =
        "Authorization: bEaReR  0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n";
    let cases = [
        ("POST", "/write/9?token=private", auth, 201, "9"),
        ("GET", "/ok", "", 401, r#"{"error":"unauthorized"}"#),
        ("GET", "/ok?deny", auth, 403, "{}"),
        ("GET", "/sync", auth, 500, r#"{"error":"handler failed"}"#),
        ("GET", "/async", auth, 500, r#"{"error":"handler failed"}"#),
        ("GET", "/ok", auth, 200, "{}"),
        (
            "GET",
            "/private",
            auth,
            404,
            r#"{"error":"route not found"}"#,
        ),
    ];
    for (i, (method, path, header, status, expected)) in cases.into_iter().enumerate() {
        let body = if method == "POST" {
            "private\r\n{}"
        } else {
            ""
        };
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{header}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut head).unwrap() > 0);
        }
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
        assert_eq!(
            head.contains("\r\nWWW-Authenticate: Bearer\r\n"),
            status == 401
        );
        let mut data = vec![0; expected.len()];
        reader.read_exact(&mut data).unwrap();
        assert_eq!(data, expected.as_bytes());
        logs.push(serde_json::json!({
            "event": "http.response", "id": i + 1, "method": method, "status": status
        }));
    }
    let deadline = Instant::now() + timeout;
    while server.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "server did not drain");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(server.0.wait().unwrap().success());
    let actual: Vec<serde_json::Value> = BufReader::new(server.0.stderr.take().unwrap())
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    assert_eq!(actual, logs);
}
