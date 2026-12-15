//! Native HTTP requests to a loopback-only server. The test controls every
//! response, including failures for which a public service is unsuitable.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const CLIENT: &str = r#"using System;
using System.Net.Http;
using System.Text;

var client = new HttpClient();
client.TimeoutMilliseconds = 5000;
string root = "http://" + args[0];
var request = new HttpRequestMessage(HttpMethod.Post, root + "/in%20box?a=A%2BB&n=1#local");
request.Content = new StringContent("{\"note\":\"caf\u00e9\U0001F680\"}", Encoding.UTF8, "application/json");
for (int i = 0; i < 2; i++) {
    var created = client.Send(request);
    if (created.EnsureSuccessStatusCode() != created) return 1;
    Console.WriteLine(created.StatusCode + ":" + created.IsSuccessStatusCode + ":" + created.Body);
}
var echo = client.Post(root + "/echo", new StringContent("a\0b\n\u00e9"));
Console.WriteLine(echo.EnsureSuccessStatusCode().Body);
var moved = client.Send(new HttpRequestMessage(HttpMethod.Get, root + "/redirect"));
Console.WriteLine(moved.StatusCode + ":" + moved.IsSuccessStatusCode + ":" + moved.Body);
var error = client.Get(root + "/missing");
Console.WriteLine(error.StatusCode + ":" + error.IsSuccessStatusCode + ":" + error.Body);
try {
    error.EnsureSuccessStatusCode();
    return 2;
} catch (HttpRequestException ex) {
    Console.WriteLine("status:" + (ex.Message.Length > 0));
}

Probe.Reject(client, "scheme", "ftp://" + args[0] + "/bad");
Probe.Reject(client, "userinfo", "http://guest@" + args[0] + "/bad");
Probe.Reject(client, "nul", root + "/bad\0path");
Probe.Reject(client, "type", root + "/bad");
Probe.Reject(client, "content", root + "/bad");
Probe.Reject(client, "zero", root + "/bad");
client.TimeoutMilliseconds = 5000;
Probe.Reject(client, "utf8", root + "/invalid");
Probe.Reject(client, "transport", root + "/drop");
client.TimeoutMilliseconds = 300;
Probe.Reject(client, "timeout", root + "/stall");
client.TimeoutMilliseconds = 5000;
var empty = client.Get(root + "/empty");
Console.WriteLine(empty.StatusCode + ":" + empty.IsSuccessStatusCode + ":" + empty.Body.Length);
return 0;

static class Probe {
    public static void Reject(HttpClient client, string label, string url) {
        try {
            if (label == "type") {
                var body = new StringContent("body", Encoding.UTF8, "text/plain\r\nX-Test: invalid");
                client.Post(url, body);
            } else if (label == "content") {
                client.Post(url, null);
            } else {
                if (label == "zero") client.TimeoutMilliseconds = 0;
                client.Get(url);
            }
            Console.WriteLine("Unexpected success: " + label);
        } catch (HttpRequestException ex) {
            Console.WriteLine(label + ":" + (ex.Message.Length > 0));
        }
    }
}
"#;

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    content_type: String,
    body: Vec<u8>,
}

fn read_request(socket: &mut TcpStream) -> io::Result<Request> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut input = BufReader::new(socket.take(32 * 1024));
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if input.read_line(&mut head)? == 0 {
            return Err(io::Error::other("incomplete request headers"));
        }
    }
    let mut lines = head.lines();
    let mut first = lines.next().unwrap().split_whitespace();
    let method = first.next().unwrap_or_default().to_owned();
    let path = first.next().unwrap_or_default().to_owned();
    let mut content_type = String::new();
    let mut length = 0;
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        if name.eq_ignore_ascii_case("Content-Length") {
            length = value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n <= 8192)
                .ok_or_else(|| io::Error::other("unexpected Content-Length"))?;
        } else if name.eq_ignore_ascii_case("Content-Type") {
            content_type = value.trim().to_ascii_lowercase().replace(' ', "");
        } else if name.eq_ignore_ascii_case("Expect")
            && value.trim().eq_ignore_ascii_case("100-continue")
        {
            input
                .get_mut()
                .get_mut()
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Request {
        method,
        path,
        content_type,
        body,
    })
}

fn respond(
    mut socket: TcpStream,
    request: &Request,
    stalled: &mut Vec<TcpStream>,
) -> io::Result<()> {
    let (status, headers, body): (_, _, &[u8]) = match request.path.as_str() {
        "/in%20box?a=A%2BB&n=1" => ("201 Created", "", "saved \u{1f680}".as_bytes()),
        "/echo" | "/parallel" => ("200 OK", "", &request.body),
        "/redirect" => (
            "307 Temporary Redirect",
            "Location: /followed\r\n",
            b"moved",
        ),
        "/missing" => ("404 Not Found", "", b"missing"),
        "/invalid" => ("200 OK", "", b"invalid \xf0\x9f"),
        "/drop" => return Ok(()),
        "/stall" => {
            // Keep the connection open until the client times out.
            stalled.push(socket);
            return Ok(());
        }
        "/empty" => {
            return socket.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        }
        _ => return Err(io::Error::other(format!("unexpected request: {request:?}"))),
    };
    write!(
        socket,
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    socket.write_all(body)
}

// Poll the native process and listener together. A failed build, early client
// exit or missing request cannot leave a server thread blocked in accept().
fn monitor(child: &mut Child, server: Option<TcpListener>) -> io::Result<Vec<Request>> {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut requests = Vec::new();
    let mut stalled = Vec::new();
    let mut held = None;
    while child.try_wait()?.is_none() {
        if Instant::now() > deadline {
            return Err(io::Error::other("HTTP test exceeded its deadline"));
        }
        if let Some(listener) = &server {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    let request = read_request(&mut socket)?;
                    // Neither parallel POST gets a response until both bodies
                    // have arrived. A sequential implementation would time out.
                    if request.path == "/parallel" {
                        if let Some((peer, previous)) = held.take() {
                            respond(peer, &previous, &mut stalled)?;
                            requests.push(previous);
                        } else {
                            held = Some((socket, request));
                            continue;
                        }
                    }
                    respond(socket, &request, &mut stalled)?;
                    requests.push(request);
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(requests)
}

fn run(command: &mut Command, server: Option<TcpListener>) -> (Output, Vec<Request>) {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let result = monitor(&mut child, server);
    if result.is_err() {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    let requests = result.unwrap_or_else(|e| panic!("{e}: {output:?}"));
    assert!(output.status.success(), "{command:?}: {output:?}");
    (output, requests)
}

fn run_client(dir: &Path, profile: &str) -> (Output, Vec<Request>) {
    run(
        Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir)
            .args(["build", "Client.csxx"])
            .args((profile == "Release").then_some("--release")),
        None,
    );
    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    server.set_nonblocking(true).unwrap();
    let binary = dir.join(format!("bin/{profile}/Client{EXE_SUFFIX}"));
    run(
        Command::new(binary)
            .current_dir(dir)
            .arg(server.local_addr().unwrap().to_string())
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_WORKERS", "1")
            .env("NO_PROXY", "*")
            .env("no_proxy", "*"),
        Some(server),
    )
}

#[test]
fn post_get_status_and_catchable_failures_over_loopback() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Client.csxx"), CLIENT).unwrap();
    for profile in ["Debug", "Release"] {
        let (output, requests) = run_client(dir.path(), profile);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            concat!(
                "201:True:saved \u{1f680}\n201:True:saved \u{1f680}\na\0b\n\u{e9}\n",
                "307:False:moved\n404:False:missing\nstatus:True\n",
                "scheme:True\nuserinfo:True\nnul:True\ntype:True\ncontent:True\nzero:True\n",
                "utf8:True\ntransport:True\ntimeout:True\n204:True:0\n"
            ),
            "{profile}: {requests:?}"
        );
        for request in &requests[..2] {
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/in%20box?a=A%2BB&n=1");
            assert_eq!(request.content_type, "application/json;charset=utf-8");
            assert_eq!(request.body, "{\"note\":\"caf\u{e9}\u{1f680}\"}".as_bytes());
        }
        assert_eq!(requests[2].method, "POST");
        assert_eq!(requests[2].path, "/echo");
        assert_eq!(requests[2].content_type, "text/plain;charset=utf-8");
        assert_eq!(requests[2].body, "a\0b\n\u{e9}".as_bytes());
        let mut paths = vec![];
        for request in &requests[3..] {
            assert_eq!(request.method, "GET");
            assert!(request.body.is_empty());
            paths.push(request.path.as_str());
        }
        // Some native transports replay an idempotent GET on early EOF.
        paths.dedup();
        assert_eq!(
            paths,
            [
                "/redirect",
                "/missing",
                "/invalid",
                "/drop",
                "/stall",
                "/empty"
            ]
        );
    }
}

#[test]
fn concurrent_json_posts_and_async_http_snapshot_the_request() {
    let source = r#"using System;
using System.Collections.Generic;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;

string root = "http://" + args[0];
var first = Worker.Post(root, "one\"");
var second = Worker.Post(root, "two\U0001F680");
var right = await second;
var left = await first;
for (int i = 0; i < 20; i++) { var garbage = new string[64]; }
Console.WriteLine(left.GetProperty("id").GetString());
Console.WriteLine(right.GetProperty("id").GetString());
Console.WriteLine((await second) == right);

var client = new HttpClient();
client.TimeoutMilliseconds = 5000;
var request = new HttpRequestMessage(HttpMethod.Post, root + "/echo");
request.Content = new StringContent("before");
var sending = client.SendAsync(request);
request.Content = new StringContent("after");
client.TimeoutMilliseconds = 0;
var response = await sending;
Console.WriteLine(response.EnsureSuccessStatusCode().Body);
try {
    client.GetAsync(root);
    return 1;
} catch (HttpRequestException ex) { Console.WriteLine("timeout"); }
client.TimeoutMilliseconds = 5000;
try {
    client.PostAsync(root, null);
    return 2;
} catch (HttpRequestException ex) { Console.WriteLine("content"); }
try {
    client.SendAsync(null);
    return 3;
} catch (HttpRequestException ex) { Console.WriteLine("request"); }
var missing = await client.GetAsync(root + "/missing");
Console.WriteLine(missing.StatusCode + ":" + missing.Body);
try {
    missing.EnsureSuccessStatusCode();
    return 4;
} catch (HttpRequestException ex) { Console.WriteLine("status"); }
var invalid = client.GetAsync(root + "/invalid");
HttpRequestException saved = null;
try {
    await invalid;
    return 5;
} catch (HttpRequestException ex) { saved = ex; }
for (int i = 0; i < 20; i++) { var garbage = new string[64]; }
try {
    await invalid;
    return 6;
} catch (HttpRequestException ex) { Console.WriteLine(saved == ex); }
return 0;

static class Worker {
    public static async Task<JsonElement> Post(string root, string id) {
        var data = new Dictionary<string, string>();
        data["id"] = id;
        var content = new StringContent(JsonSerializer.Serialize(data), Encoding.UTF8, "application/json");
        var client = new HttpClient();
        client.TimeoutMilliseconds = 5000;
        var response = await client.PostAsync(root + "/parallel", content);
        return JsonDocument.Parse(response.EnsureSuccessStatusCode().Body).RootElement;
    }
}
"#;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Client.csxx"), source).unwrap();
    for profile in ["Debug", "Release"] {
        let (output, requests) = run_client(dir.path(), profile);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "one\"\ntwo\u{1f680}\nTrue\nbefore\ntimeout\ncontent\nrequest\n404:missing\nstatus\nTrue\n",
            "{profile}: {requests:?}"
        );
        assert_eq!(requests.len(), 5, "{profile}: {requests:?}");
        let mut bodies = Vec::new();
        for request in &requests[..2] {
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/parallel");
            assert_eq!(request.content_type, "application/json;charset=utf-8");
            bodies.push(std::str::from_utf8(&request.body).unwrap());
        }
        bodies.sort_unstable();
        assert_eq!(bodies, [r#"{"id":"one\""}"#, "{\"id\":\"two\u{1f680}\"}"]);
        assert_eq!(requests[2].method, "POST");
        assert_eq!(requests[2].path, "/echo");
        assert_eq!(requests[2].body, b"before");
        assert_eq!(requests[3].method, "GET");
        assert_eq!(requests[3].path, "/missing");
        assert_eq!(requests[4].method, "GET");
        assert_eq!(requests[4].path, "/invalid");
    }
}

#[test]
fn http_signatures_and_response_fields_are_checked_before_linking() {
    let dir = tempfile::tempdir().unwrap();
    for (statement, code) in [
        (r#"new HttpRequestMessage("POST", "");"#, "CSXX2003"),
        (r#"new HttpClient().Post("", "text");"#, "CSXX2003"),
        ("new HttpClient().TimeoutMilliseconds = 2.5;", "CSXX2003"),
        (r#"new StringContent("text", "UTF-8");"#, "CSXX2003"),
        (r#"new HttpClient().Get("").StatusCode = 200;"#, "CSXX2017"),
        (r#"HttpMethod.Get.Method = "POST";"#, "CSXX2017"),
    ] {
        let source = format!("using System.Net.Http;\n{statement}");
        fs::write(dir.path().join("Bad.csxx"), &source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{source}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(code), "{source}: {error}");
    }
}
