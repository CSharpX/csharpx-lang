//! Runtime fast paths must preserve the same native text and GC behavior.
use std::{
    env::{self, consts::EXE_SUFFIX},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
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
        "using System; Console.WriteLine(Console.ReadLine());",
        true,
    );
    let mut child = Command::new(app)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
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
