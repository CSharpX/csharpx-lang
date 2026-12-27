//! Runtime fast paths must preserve the same native text and GC behavior.
use std::{
    env::{self, consts::EXE_SUFFIX},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn compile(dir: &Path, source: &str, release: bool) -> PathBuf {
    fs::write(dir.join("Read.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir)
        .args(["build", "Read.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    dir.join(if release { "bin/Release" } else { "bin/Debug" })
        .join(format!("Read{EXE_SUFFIX}"))
}

fn run(dir: &Path, app: &Path, input: &[u8]) -> Output {
    let file = dir.join("input");
    fs::write(&file, input).unwrap();
    Command::new(app)
        .stdin(fs::File::open(file).unwrap())
        .env_remove("CSXX_GC_STATS")
        .env("CSXX_GC_STRESS", "1")
        .output()
        .unwrap()
}

#[test]
fn line_boundaries_utf8_and_split_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = String::new();
    let mut expected = String::new();
    for width in [0, 7, 8, 9, 511, 512, 513, 65535] {
        let line = format!("{}🚀\0tail", "a".repeat(width));
        data.push_str(&format!("{line}\r\n"));
        expected.push_str(&format!("{}:{line}\n", line.encode_utf16().count()));
    }
    for count in [15, 16, 17, 42] {
        let line = "a|".repeat(count);
        data.push_str(&format!("{line}\r"));
        expected.push_str(&format!("{}:{}\n", line.len(), "a,".repeat(count)));
    }
    data.push_str("last|field");
    expected.push_str("10:last,field\n");
    for release in [false, true] {
        let app = compile(
            dir.path(),
            r#"using System;
while (true) {
    string line = Console.ReadLine();
    if (line == null) break;
    Console.WriteLine(line.Length + ":" + string.Join(",", line.Split("|")));
}"#,
            release,
        );
        let result = run(dir.path(), &app, data.as_bytes());
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, expected.as_bytes());

        let mut malformed = vec![b'x'; 511];
        malformed.extend_from_slice(b"\xf0\x9f\x99\n");
        let result = run(dir.path(), &app, &malformed);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("incomplete UTF-8 sequence"));
    }
}

#[test]
fn lone_carriage_return_completes_a_read_on_an_open_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let app = compile(
        dir.path(),
        r#"using System; Console.WriteLine("ready"); Console.WriteLine(Console.ReadLine());"#,
        true,
    );
    let mut child = Command::new(app)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // A fresh native executable can take seconds to start on a busy host.
    // Bound startup separately, then keep the pipe open for the entire CR test.
    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut marker = [0; 6];
        if stdout.read_exact(&mut marker).is_ok() && &marker == b"ready\n" {
            let _ = tx.send(stdout);
        }
    });
    let Ok(stdout) = rx.recv_timeout(Duration::from_secs(30)) else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("ReadLine test program failed to signal readiness");
    };
    reader.join().unwrap();
    child.stdout = Some(stdout);
    let mut writer = child.stdin.take().unwrap();
    writer.write_all(b"first\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            drop(writer);
            child.wait().unwrap();
            panic!("ReadLine blocked waiting for another byte after CR");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"first\n");
}

#[test]
fn oversized_integer_prefixes_and_embedded_nuls() {
    let dir = tempfile::tempdir().unwrap();
    let app = compile(
        dir.path(),
        r#"using System;
while (true) {
    string line = Console.ReadLine();
    if (line == null) break;
    Console.WriteLine(int.TryParse(line, out int a) + ":" + a);
    Console.WriteLine(long.TryParse(line, out long b) + ":" + b);
}"#,
        true,
    );
    let mut data = String::new();
    let mut expected = String::new();
    let zeros = "0".repeat(512);
    for value in [
        "2147483647",
        "2147483648",
        "-2147483648",
        "-2147483649",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "-9223372036854775809",
        "18446744073709551616",
        "184467440737095516160",
        "5\0",
        "4\0 1",
        "+",
        "-",
        "\t +1\u{b}\u{c}",
        "\u{a0}42",
        "11 1",
        "",
        &format!("{zeros}1234"),
        &format!("+1{zeros}000"),
    ] {
        data.push_str(value);
        data.push('\n');
        let digits = value.trim_matches(|c: char| c == ' ' || ('\t'..='\r').contains(&c));
        for parsed in [digits.parse::<i32>().map(i64::from), digits.parse::<i64>()] {
            match parsed {
                Ok(number) => expected.push_str(&format!("True:{number}\n")),
                Err(_) => expected.push_str("False:0\n"),
            }
        }
    }
    let result = run(dir.path(), &app, data.as_bytes());
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, expected.as_bytes());
}

#[test]
fn floating_parse_rejects_c_only_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let input = b"NaN\n -nAn\n+nAN \nInfinity\n-INFINITY\n +inFinITy\t\n\
                  iNf\n+Inf\n-inF\nNaN()\n-NaN(123)\n+nan(test)\n0x1p+4\n125e-1\n";
    let expected = format!(
        "{}Infinity\nInfinity\n-Infinity\n-Infinity\nInfinity\nInfinity\n{}12.5\n12.5\n",
        "NaN\n".repeat(6),
        "format\n".repeat(14)
    );
    for release in [false, true] {
        let app = compile(
            dir.path(),
            r#"using System;
while (true) {
    string line = Console.ReadLine();
    if (line == null) break;
    try { Console.WriteLine(double.Parse(line)); }
    catch (FormatException e) { Console.WriteLine("format"); }
    try { Console.WriteLine(float.Parse(line)); }
    catch (FormatException e) { Console.WriteLine("format"); }
}"#,
            release,
        );
        let result = run(dir.path(), &app, input);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, expected.as_bytes());
        assert!(result.stderr.is_empty());
    }
}

#[test]
fn small_allocations_are_bounded_zeroed_and_rooted() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join(format!("heap{EXE_SUFFIX}"));
    let build = Command::new(env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into()))
        .args(["-std=c11", "-O2", "tests/native/small_heap.c"])
        .args(cfg!(target_os = "linux").then_some("-lm"))
        .args(cfg!(all(windows, target_env = "gnu")).then_some("-lshell32"))
        .arg("-o")
        .arg(&app)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    for stress in ["0", "1"] {
        let output = Command::new(&app)
            .env("CSXX_GC_STRESS", stress)
            .output()
            .unwrap();
        assert!(output.status.success(), "stress={stress}: {output:?}");
    }
}

#[test]
fn redirected_lines_preserve_crlf_and_scalars_across_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let app = compile(
        dir.path(),
        r#"using System;
while (true) {
    string line = Console.ReadLine();
    if (line == null) break;
    Console.WriteLine(line.Length + ":" + string.Join("/", line.Split("\0")));
}"#,
        true,
    );
    const BLOCK: usize = 16384;
    // Split CRLF, a UTF-8 scalar, and a repeated delimiter across refill boundaries.
    for (n, suffix) in [
        (1, "\r\n\r\nend\r"),
        (2, "🚀\0tail\n\nend"),
        (3, "\0\0x\rend\r\n"),
    ] {
        let data = format!("{}{suffix}", "x".repeat(n * BLOCK - 1));
        let normalized = data.replace("\r\n", "\n").replace('\r', "\n");
        let expected: String = normalized
            .split_terminator('\n')
            .map(|line| {
                format!(
                    "{}:{}\n",
                    line.encode_utf16().count(),
                    line.replace('\0', "/")
                )
            })
            .collect();
        let result = run(dir.path(), &app, data.as_bytes());
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, expected.as_bytes());
    }
    let mut input = vec![b'x'; BLOCK - 1];
    input.extend_from_slice(b"\xf0\x9f\n");
    let bad = run(dir.path(), &app, &input);
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("incomplete UTF-8 sequence"));

    for &end in b"\n\rz" {
        let mut bytes = vec![b'x'; BLOCK - 1];
        bytes.push(end);
        let result = run(dir.path(), &app, &bytes);
        assert!(result.status.success(), "{result:?}");
        let len = if end == b'z' { BLOCK } else { BLOCK - 1 };
        assert_eq!(
            result.stdout,
            format!("{len}:{}\n", String::from_utf8_lossy(&bytes[..len])).as_bytes()
        );
    }
}

#[test]
fn linked_c_can_read_between_console_calls() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Reader.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
    <ItemGroup><NativeCompile Include="reader.c" /></ItemGroup>
</Project>"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("reader.c"),
        "#include <stdio.h>\nint Next(void) { return getchar(); }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("Read.csxx"),
        r#"using System;
using System.Runtime.InteropServices;
Console.WriteLine(Console.ReadLine());
Console.WriteLine(Native.Next());
Console.WriteLine(Console.ReadLine());
static class Native {
    [DllImport("__Internal")]
    public static extern int Next();
}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "Reader.csxxproj", "--release"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let binary = dir.path().join(format!("bin/Release/Reader{EXE_SUFFIX}"));
    let out = run(dir.path(), &binary, b"first\nZlast\n");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"first\n90\nlast\n");
}

#[test]
fn concurrent_readers_share_one_cursor_across_refills() {
    let dir = tempfile::tempdir().unwrap();
    let app = compile(
        dir.path(),
        r#"using System;
using System.Threading.Tasks;

var tasks = new Task<long>[4];
for (int i = 0; i < tasks.Length; i++) tasks[i] = Task.Run(Read.Sum);
long result = 0;
foreach (var job in tasks) result += await job;
Console.WriteLine(result);

static class Read {
    public static long Sum() {
        long total = 0;
        while (true) {
            string line = Console.ReadLine();
            if (line == null) break;
            total += 1000000000L + int.Parse(line);
        }
        return total;
    }
}"#,
        true,
    );
    let mut data = String::new();
    let mut expected = 0_i64;
    for n in 1..=6400 {
        let ending = ["\n", "\r", "\r\n"][n % 3];
        data.push_str(&format!("{n}{ending}"));
        expected += 1_000_000_000 + n as i64;
    }
    let input = dir.path().join("rows");
    fs::write(&input, data).unwrap();
    let out = Command::new(app)
        .stdin(fs::File::open(input).unwrap())
        .env("CSXX_WORKERS", "4")
        .env("CSXX_GC_STRESS", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, format!("{expected}\n").as_bytes());
}
