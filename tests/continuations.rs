//! A single native worker must be sufficient for a pending child, a timer,
//! a chain of dependent continuations, and independent ready work.
use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const PROGRAM: &str = include_str!("native/continuations.csxx");

#[test]
fn suspended_workers_preserve_heaps_results_and_unwind_state() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Loop.csxx"), PROGRAM).unwrap();
    for (flag, profile) in [(None, "Debug"), (Some("--release"), "Release")] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "Loop.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        assert!(
            !String::from_utf8_lossy(&build.stderr).contains("invalid debug info"),
            "{build:?}"
        );
        let ir = fs::read_to_string(root.join(format!("obj/{profile}/Loop.ll"))).unwrap();
        assert!(ir.contains("call i8 @llvm.coro.suspend("));
        assert!(ir.contains("call void @llvm.coro.resume("));
        // Both Delay overloads are used here. Check the timer ABI directly
        // so a return to 5 ms polling fails without a flaky wall-clock bound.
        let timers: Vec<_> = ir
            .lines()
            .filter(|line| line.contains("call i32 @csxx_park(") && line.contains(", i32 1)"))
            .collect();
        assert_eq!(timers.len(), 2, "{timers:?}");
        assert_eq!(timers.iter().filter(|t| t.contains("ptr null")).count(), 1);
        for workers in ["1", "4"] {
            for stress in ["0", "1"] {
                let cwd = root.join(format!("{profile}-{workers}-{stress}"));
                fs::create_dir(&cwd).unwrap();
                let exe = root.join(format!(
                    "bin/{profile}/Loop{}",
                    std::env::consts::EXE_SUFFIX
                ));
                let mut child = Command::new(exe)
                    .current_dir(cwd)
                    .env("CSXX_WORKERS", workers)
                    .env("CSXX_GC_STRESS", stress)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(20);
                while child.try_wait().unwrap().is_none() {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!(
                            "continuation stalled in {profile}, workers={workers}, stress={stress}"
                        );
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                let result = child.wait_with_output().unwrap();
                assert!(
                    result.status.success(),
                    "{profile} workers={workers} stress={stress} {result:?}"
                );
                assert_eq!(result.stdout, b"canceled\npreserved\ncomplete\n");
            }
        }
    }
}
