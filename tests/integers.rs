//! Check the numeric subset on every native host without a .NET dependency.
use std::{fs, process::Command};

fn fixture(name: &str, source: &str) {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
    let expected = cases["match"][name]["stdout"].as_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .env_remove("CSXX_GC_STATS")
            .args(["run", "Program.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{name} {profile:?}: {result:?}"
        );
        // Redirected native stdout is binary on Windows and uses LF on all hosts.
        assert_eq!(result.stdout, expected.as_bytes(), "{name} {profile:?}");
    }
}

macro_rules! native_case {
    ($name:ident) => {
        #[test]
        fn $name() {
            fixture(
                stringify!($name),
                include_str!(concat!("compatibility/match/", stringify!($name), ".csxx")),
            );
        }
    };
}

native_case!(checked_updates);
native_case!(checked_lexical);
native_case!(checked_lambdas);
native_case!(checked_conversions);
native_case!(checked_constants);
native_case!(unsigned_tasks);
native_case!(unsigned_aliases);
native_case!(numeric_mixed_overloads);
native_case!(numeric_ulong_format);

#[test]
fn invalid_integral_expressions_fail_before_codegen() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (name, error) in cases["reject"].as_object().unwrap() {
        if !name.starts_with("numeric_") && !name.starts_with("checked_") {
            continue;
        }
        let fixture = format!("tests/compatibility/reject/{name}.csxx");
        let source = fs::read_to_string(fixture).unwrap();
        // These negative fixtures keep the rejected expression on the final line.
        let line = source.trim_end().lines().count();
        fs::write(dir.path().join("Program.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        let code = error["csxx"].as_str().unwrap();
        let message = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1), "{name}: {message}");
        assert!(
            message.contains(&format!("error {code}:")),
            "{name}: {message}"
        );
        assert!(
            message.contains(&format!("Program.csxx:{line}:")),
            "{name}: {message}"
        );
    }
    assert!(!dir.path().join("bin").exists());
    assert!(!dir.path().join("obj").exists());
}
