//! The experimental request-log parser must not retain a borrowed input block.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn build(root: &Path, profile: &str, program: &str) -> PathBuf {
    fs::write(root.join("Program.csxx"), program).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["build", "Program.csxx"])
        .args((profile == "Release").then_some("--release"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    root.join(format!("bin/{profile}/Program{EXE_SUFFIX}"))
}

fn run(app: &Path, data: &[u8], block: usize, copy: bool, stress: bool) -> Output {
    let path = app.parent().unwrap().join("request log.tsv");
    fs::write(&path, data).unwrap();
    Command::new(app)
        .arg(path)
        .arg(block.to_string())
        .args(copy.then_some("--copy-route"))
        .env("CSXX_GC_STRESS", if stress { "1" } else { "0" })
        .output()
        .unwrap()
}

fn reusable_blocks_preserve_routes_numbers_and_utf8(program: &str) {
    let temp = tempfile::tempdir().unwrap();
    // "/Ab" and "/BA" collide under the experiment's hash (65*33+98 == 66*33+65).
    // "/k350748" and "/k88870" both have seed-zero XXH32 764472466.
    // Block size one also cuts every CRLF and every multi-byte character.
    let input = concat!(
        "/Ab\t200\t2147483647\t2147483647\r\n",
        "/BA\t400\t17\t0003\n",
        "/Abc\t399\t0\t0\n",
        "/k350748\t200\t7\t14\n",
        "/k88870\t503\t10\t30\n",
        "/k350748\t404\t1\t9\n",
        "/🚀\t500\t1\t5\r\n",
        "/Ab\t499\t1\t1\n",
        "/🚀\t200\t2\t3\n",
        "/BA\t503\t5\t10",
    );
    let expected = [
        "/Ab\t2\t1\t0\t2147483648\t2147483648\t2147483647\n",
        "/Abc\t1\t0\t0\t0\t0\t0\n",
        "/BA\t2\t1\t1\t22\t13\t10\n",
        "/k350748\t2\t1\t0\t8\t23\t14\n",
        "/k88870\t1\t0\t1\t10\t30\t30\n",
        "/🚀\t2\t0\t1\t3\t8\t5\n",
    ];
    for profile in ["Debug", "Release"] {
        let app = build(temp.path(), profile, program);
        for copy in [false, true] {
            for (size, stress) in [(1, true), (7, false), (31, true), (16384, false)] {
                let output = run(&app, input.as_bytes(), size, copy, stress);
                assert!(output.status.success(), "{output:?}");
                assert!(output.stderr.is_empty(), "{output:?}");
                let rows = String::from_utf8(output.stdout).unwrap();
                let mut actual: Vec<_> = rows.split_inclusive('\n').collect();
                actual.sort_unstable();
                assert_eq!(actual, expected, "{profile} {copy} {size}");
            }
            let output = run(&app, b"", 1, copy, true);
            assert!(
                output.status.success() && output.stdout.is_empty(),
                "{output:?}"
            );
        }
    }
}

fn malformed_records_do_not_print_partial_aggregates(program: &str) {
    let temp = tempfile::tempdir().unwrap();
    let app = build(temp.path(), "Release", program);
    let cases: &[(&[u8], &str)] = &[
        (b"\n", "invalid route"),
        (b"\t200\t1\t2\n", "empty route"),
        (b"/a\0b\t200\t1\t2\n", "invalid route"),
        (b"/\xc0\xaf\t200\t1\t2\n", "invalid UTF-8"),
        (b"/\xf0\x9f\t200\t1\t2\n", "invalid UTF-8"),
        (b"/a\t\t1\t2\n", "expected digits in field 2"),
        (b"/a\t200\t\t2\n", "expected digits in field 3"),
        (b"/a\t200\t1\t", "expected digits in field 4"),
        (b"/a\t200\t-1\t2\n", "expected digits in field 3"),
        (b"/a\t+200\t1\t2\n", "expected digits in field 2"),
        (b"/a\t 200\t1\t2\n", "expected digits in field 2"),
        (b"/a\t200\t1\t2 \n", "invalid field 4"),
        (b"/a\t200\t1\0\t2\n", "invalid field 3"),
        (b"/a\t2147483648\t1\t2\n", "field 2 overflow"),
        (b"/a\t200\t2147483648\t2\n", "field 3 overflow"),
        (b"/a\t200\t1\t999999999999999999999", "field 4 overflow"),
        (b"/a\t200\t1", "invalid field 3"),
        (b"/a\t200\t1\t2\t3\n", "invalid field 4"),
        (b"/a\t200\t1\t2\r", "incomplete CRLF"),
    ];
    for &(bad, error) in cases {
        let input = [b"/ok\t200\t1\t2\r\n".as_slice(), bad].concat();
        for (copy, size) in [(false, 1), (true, 16384)] {
            let output = run(&app, &input, size, copy, true);
            assert_eq!(output.status.code(), Some(2), "{bad:?} {output:?}");
            assert!(output.stdout.is_empty(), "{bad:?} {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).starts_with(&format!("Line 2: {error}")),
                "{bad:?} {output:?}"
            );
        }
    }
    // A later reader can fail first. The earliest invalid record must win.
    let input = (1..=800)
        .map(|i| match i {
            127 => "/bad\tX\t1\t2\n".to_string(),
            650 => "/bad\t200\t-1\t2\n".to_string(),
            _ => format!("/ok/{i}\t200\t1\t2\n"),
        })
        .collect::<String>();
    let output = run(&app, input.as_bytes(), 17, false, true);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"Line 127: expected digits in field 2\n");
    let too_long = run(&app, &vec![b'x'; 1 << 20], 4096, false, false);
    assert_eq!(too_long.status.code(), Some(2));
    assert_eq!(too_long.stderr, b"Line 1: record too long\n");
    for size in [0, 1_048_577] {
        let output = run(&app, b"", size, false, false);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.starts_with(b"Usage: "));
    }
}

#[test]
fn checked_manual_parser() {
    let source = include_str!("../benchmarks/workload-block/Program.csxx");
    reusable_blocks_preserve_routes_numbers_and_utf8(source);
    malformed_records_do_not_print_partial_aggregates(source);
}

#[test]
fn checked_span_parser() {
    let source = include_str!("../benchmarks/workload-span/Program.csxx");
    reusable_blocks_preserve_routes_numbers_and_utf8(source);
    malformed_records_do_not_print_partial_aggregates(source);
}

#[test]
fn vector_and_partitioned_parsers() {
    // Compile exactly the benchmark classes in an isolated directory.
    // Combining the files lets all variants reuse the single-file harness.
    for program in [
        include_str!("../benchmarks/workload-vector/Single/Program.csxx"),
        include_str!("../benchmarks/workload-vector/Parallel/Program.csxx"),
        include_str!("../benchmarks/workload-vector/Balanced/Program.csxx"),
        include_str!("../benchmarks/workload-vector/Local/Program.csxx"),
    ] {
        let library = include_str!("../benchmarks/workload-vector/Library/RequestLog.csxx");
        let (_, types) = library
            .split_once("public sealed class RequestLog")
            .unwrap();
        let combined = format!(
            "using System.Buffers.Binary;\nusing System.IO.Hashing;\nusing System.Text;\nusing System.Collections.Generic;\n{}\npublic sealed class RequestLog{}",
            program.replace("using System.Collections.Generic;", ""),
            types
        );
        reusable_blocks_preserve_routes_numbers_and_utf8(&combined);
        malformed_records_do_not_print_partial_aggregates(&combined);
        if program.contains("CacheShortKeys()") {
            let temp = tempfile::tempdir().unwrap();
            let app = build(temp.path(), "Release", &combined);
            // The first three keys hit the same slot and have identical
            // head and tail words. Both length and full equality matter.
            let keys = [
                "aaaaaaaa",
                "aaaaaaaaa",
                "aaaaaaaaaaaaaaaa",
                "aaaaaaaaZaaaaaaaa",
                "/äbcdefg",
                "/abcdefg",
                "/abcdefh",
            ];
            let mut data = String::new();
            for _ in 0..1024 {
                for key in keys {
                    data.push_str(&format!("{key}\t503\t2\t4\n"));
                }
            }
            let mut expected = keys.map(|k| format!("{k}\t1024\t0\t1024\t2048\t4096\t4"));
            expected.sort();
            for copy in [false, true] {
                let result = run(&app, data.as_bytes(), 113, copy, false);
                assert!(result.status.success(), "{result:?}");
                let rows = String::from_utf8(result.stdout).unwrap();
                let mut actual = rows.lines().collect::<Vec<_>>();
                actual.sort_unstable();
                assert_eq!(actual, expected);
            }
        }
    }
}
