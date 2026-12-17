//! Smoke-test the isolated file control without imposing hardware timing limits.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

#[test]
fn flush_probe_preserves_the_schedule_and_never_replaces_an_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["Program.csxx", "FlushProbe.csxxproj"] {
        fs::copy(
            format!("benchmarks/store-arrivals/FlushProbe/{name}"),
            root.join(name),
        )
        .unwrap();
    }
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["build", ".", "--release"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let binary = root.join(format!("bin/Release/FlushProbe{EXE_SUFFIX}"));
    let run = |mode: &str, name: &str, rate: &str| {
        Command::new(&binary)
            .current_dir(root)
            .args([mode, name, "1", rate])
            .output()
            .unwrap()
    };
    for (mode, rate) in [("unknown", "10"), ("buffered", "26"), ("durable", "0")] {
        assert_eq!(run(mode, "bad.bin", rate).status.code(), Some(2));
        assert!(!root.join("bad.bin").exists());
    }
    for mode in ["buffered", "durable"] {
        let file = format!("{mode} control.bin");
        let out = run(mode, &file, "11");
        assert!(out.status.success(), "{out:?}");
        let csv = String::from_utf8(out.stdout).unwrap();
        let mut lines = csv.lines();
        assert_eq!(
            lines.next().unwrap(),
            "mode,hz,seconds,slot,scheduled_ns,issued_ns,post_write_ns,end_ns"
        );
        let mut start = 0;
        let mut previous = 0;
        for i in 0..11u64 {
            let parts: Vec<_> = lines.next().unwrap().split(',').collect();
            assert_eq!(parts.len(), 8);
            assert_eq!(&parts[..3], [mode, "11", "1"]);
            let number = |k: usize| parts[k].parse::<u64>().unwrap();
            let (due, issue, written, end) = (number(4), number(5), number(6), number(7));
            assert_eq!(number(3), i);
            if i == 0 {
                start = due;
            }
            assert_eq!(due, start + i * 1_000_000_000 / 11);
            assert!(issue >= previous.max(due) && issue <= written && written <= end);
            previous = end;
        }
        assert!(lines.next().is_none());
        let bytes = fs::read(root.join(&file)).unwrap();
        assert_eq!(bytes.len(), 11 * 4096);
        let retry = run(mode, &file, "10");
        assert_eq!(retry.status.code(), Some(1));
        assert!(retry.stdout.is_empty());
        assert_eq!(fs::read(root.join(&file)).unwrap(), bytes);
    }
    assert_eq!(
        fs::read(root.join("buffered control.bin")).unwrap(),
        fs::read(root.join("durable control.bin")).unwrap()
    );
}
