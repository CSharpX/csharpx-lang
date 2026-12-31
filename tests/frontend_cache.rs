use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn csxx(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.current_dir(root)
        .env("CSXX_CACHE_DIR", root.join("cache"))
        .env_remove("CSXX_NO_CACHE")
        .env_remove("CSXX_LINQ_FUSION")
        .env_remove("CSXX_SPLIT_VIEWS")
        .env("CSXX_BUILD_TRACE", "1")
        .args(args);
    cmd
}

fn success(cmd: &mut Command) -> Output {
    let result = cmd.output().unwrap();
    assert!(result.status.success(), "{cmd:?}: {result:?}");
    result
}

fn event(result: &Output, stage: &str, status: &str) -> Value {
    String::from_utf8_lossy(&result.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("csxx-trace "))
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|record| record["stage"] == stage && record["status"] == status)
        .unwrap_or_else(|| panic!("Missing {stage} {status}: {result:?}"))
}

fn project() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk" />"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        "using System;\nConsole.WriteLine(Lib.Get());\n",
    )
    .unwrap();
    fs::write(
        root.join("Lib.csxx"),
        "class Lib { public static int Get() => 4; }\n",
    )
    .unwrap();
    temp
}

#[test]
fn edits_reuse_bodies_only_with_compatible_global_symbols() {
    let temp = project();
    let root = temp.path();
    let ir = || success(&mut csxx(root, &["emit-ir"]));
    let first = ir();
    event(&first, "ir", "measured");
    let warm = ir();
    event(&warm, "frontend", "hit");
    assert_eq!(warm.stdout, first.stdout);
    event(&success(&mut csxx(root, &["check"])), "frontend", "hit");

    let lib = root.join("Lib.csxx");
    fs::write(&lib, "class Lib { public static int Get() => 5; }\n").unwrap();
    let edit = ir();
    assert_ne!(edit.stdout, first.stdout);
    assert_eq!(event(&edit, "bodies", "partial")["reused"], 1);
    let parsed = event(&edit, "parse", "miss");
    assert!(parsed["file"].as_str().unwrap().ends_with("Lib.csxx"));
    event(&edit, "parse", "hit");
    assert_eq!(
        edit.stdout,
        success(&mut csxx(root, &["emit-ir", "--no-cache"])).stdout
    );

    // Shifting call indices while keeping the call site unchanged must rebind it.
    fs::write(
        &lib,
        "class Lib { static int First() => 0; public static int Get() => 5; }\n",
    )
    .unwrap();
    let shifted = ir();
    event(&shifted, "bodies", "miss");
    assert_eq!(
        shifted.stdout,
        success(&mut csxx(root, &["--no-cache", "emit-ir"])).stdout
    );
    fs::write(&lib, "class Lib { private static int Get() => 5; }\n").unwrap();
    for _ in 0..2 {
        let failed = csxx(root, &["check"])
            .env_remove("CSXX_BUILD_TRACE")
            .output()
            .unwrap();
        let clean = csxx(root, &["check"])
            .env_remove("CSXX_BUILD_TRACE")
            .env("CSXX_NO_CACHE", "1")
            .output()
            .unwrap();
        assert!(!failed.status.success());
        assert_eq!(failed.stderr, clean.stderr);
        assert!(String::from_utf8_lossy(&clean.stderr).contains("Program.csxx:"));
    }
}

#[test]
fn record_layout_deconstruction_and_required_members_invalidate_unchanged_callers() {
    let temp = project();
    let root = temp.path();
    let model = root.join("Model.csxx");
    let lib = root.join("Lib.csxx");
    // Keep the positions of the other declarations fixed. Only the contract
    // changes, even when the file length and constructor parameter types match.
    let original = "public record Entry(int  First, int  Count);
public class Settings { public          int Offset { get; init; } }
public class Policy : Settings {}";
    let caller = "class Lib {
    public static int Get() {
        var copy = new Entry(7, 2) with { Count = 9 };
        (int a, int b) = copy;
        var policy = new Policy();
        return 100 * a + b + policy.Offset;
    }
}";
    fs::write(&lib, caller).unwrap();
    fs::write(&model, original).unwrap();
    let parity = |command: &str| {
        let cached = success(&mut csxx(root, &[command]));
        let clean = success(&mut csxx(root, &[command, "--no-cache"]));
        assert_eq!(cached.stdout, clean.stdout, "{command}");
        cached
    };
    let reject = |diagnostic: &str| {
        for command in ["check", "emit-ir"] {
            let run = |args: &[&str]| {
                csxx(root, args)
                    .env_remove("CSXX_BUILD_TRACE")
                    .output()
                    .unwrap()
            };
            let cached = run(&[command]);
            let clean = run(&[command, "--no-cache"]);
            assert_eq!(cached.status.code(), Some(1), "{cached:?}");
            assert_eq!(cached.status.code(), clean.status.code());
            assert_eq!(cached.stderr, clean.stderr);
            let message = String::from_utf8_lossy(&cached.stderr);
            assert!(
                message.contains("Lib.csxx:") && message.contains(diagnostic),
                "{message}"
            );
        }
    };
    let first = parity("emit-ir");
    event(&parity("emit-ir"), "frontend", "hit");
    let initial_symbols = parity("symbols");
    event(&parity("symbols"), "symbols", "hit");

    // A body edit can reuse the generated methods, including Deconstruct.
    fs::write(&lib, caller.replace("Count = 9", "Count = 4")).unwrap();
    let edited = parity("emit-ir");
    let bodies = event(&edited, "bodies", "partial");
    assert_eq!(
        bodies["reused"].as_u64().unwrap() + 1,
        bodies["total"].as_u64().unwrap()
    );
    assert_ne!(edited.stdout, first.stdout);
    fs::write(&lib, caller).unwrap();
    event(&parity("check"), "frontend", "hit");

    fs::write(&model, original.replace("Count", "Total")).unwrap();
    reject("has no field or property 'Count'");
    fs::write(&model, original.replace("int  First", "long First")).unwrap();
    reject("cannot convert 'long' to 'int'");
    let reordered = original.replace("First, int  Count", "Count, int  First");
    fs::write(&model, &reordered).unwrap();
    let recovered = parity("emit-ir");
    event(&recovered, "parse", "hit");
    event(&recovered, "bodies", "miss");
    assert_ne!(recovered.stdout, first.stdout);

    let required = reordered.replace("public          int", "public required int");
    assert_eq!(required.len(), original.len());
    fs::write(&model, required).unwrap();
    reject("required member 'Settings.Offset'");
    let rows: Vec<Value> = serde_json::from_slice(&parity("symbols").stdout).unwrap();
    assert!(
        rows.iter()
            .any(|s| s["name"] == "Offset" && s["required"] == true)
    );
    assert!(
        rows.iter()
            .any(|s| s["name"] == "Deconstruct" && s["params"][0]["name"] == "Count")
    );
    fs::write(
        &lib,
        caller.replace("new Policy()", "new Policy { Offset = 1 }"),
    )
    .unwrap();
    parity("emit-ir");
    event(&parity("check"), "frontend", "hit");

    // Restoring a successful snapshot must recover its exact IR and symbols.
    fs::write(&model, original).unwrap();
    fs::write(&lib, caller).unwrap();
    let restored = parity("emit-ir");
    event(&restored, "frontend", "hit");
    assert_eq!(restored.stdout, first.stdout);
    assert_eq!(parity("symbols").stdout, initial_symbols.stdout);
}

#[test]
fn generic_declarations_and_witness_checks_remain_dependencies() {
    let temp = project();
    let root = temp.path();
    let lib = root.join("Lib.csxx");
    let src = "class Lib { public static int Get() => Id(8); public static T Id<T>(T x) => x; }";
    fs::write(&lib, src).unwrap();
    let first = success(&mut csxx(root, &["emit-ir"]));
    event(&first, "generics", "measured");
    fs::write(&lib, src.replace("Id(8)", "Id(9)")).unwrap();
    let changed = success(&mut csxx(root, &["emit-ir"]));
    event(&changed, "bodies", "partial");
    assert_eq!(
        changed.stdout,
        success(&mut csxx(root, &["emit-ir", "--no-cache"])).stdout
    );
    // The int instantiation still works. Validation of unconstrained T must fail.
    fs::write(&lib, src.replace("=> x;", "=> 8;")).unwrap();
    for flag in [false, true] {
        let result = csxx(root, &["check"])
            .env("CSXX_NO_CACHE", if flag { "1" } else { "0" })
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Lib.csxx:"));
    }
}

#[test]
fn checks_symbols_and_broken_siblings_follow_project_membership() {
    let temp = project();
    let root = temp.path();
    let symbols = || success(&mut csxx(root, &["symbols"]));
    let first = symbols();
    event(&symbols(), "symbols", "hit");
    let extra = root.join("Extra.csxx");
    fs::write(&extra, "public class Extra {}").unwrap();
    assert_ne!(symbols().stdout, first.stdout);
    success(&mut csxx(root, &["check"]));
    fs::write(&extra, "public class Extra {").unwrap();
    assert_eq!(symbols().stdout, first.stdout);
    assert!(!csxx(root, &["check"]).output().unwrap().status.success());
    fs::remove_file(&extra).unwrap();
    success(&mut csxx(root, &["check"]));
    fs::rename(root.join("Lib.csxx"), root.join("Other.csxx")).unwrap();
    assert_ne!(symbols().stdout, first.stdout);
    assert_eq!(
        symbols().stdout,
        success(&mut csxx(root, &["symbols", "--no-cache"])).stdout
    );
}

#[test]
fn corrupt_swapped_and_unwritable_entries_degrade_to_misses() {
    let temp = project();
    let root = temp.path();
    let before = success(&mut csxx(root, &["emit-ir"]));
    let cache = root.join("cache");
    for stage in ["frontend", "bodies", "checked"] {
        let file = fs::read_dir(cache.join(stage))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(file, b"truncated").unwrap();
    }
    let syntax: Vec<_> = fs::read_dir(cache.join("syntax"))
        .unwrap()
        .map(|p| p.unwrap().path())
        .collect();
    assert_eq!(syntax.len(), 2);
    fs::copy(&syntax[0], &syntax[1]).unwrap();
    let check = success(&mut csxx(root, &["check"]));
    for stage in ["checked", "bodies", "syntax"] {
        event(&check, stage, "corrupt");
    }
    let repair = success(&mut csxx(root, &["emit-ir"]));
    event(&repair, "frontend", "corrupt");
    assert_eq!(before.stdout, repair.stdout);
    event(&success(&mut csxx(root, &["emit-ir"])), "frontend", "hit");
    let fallback = success(csxx(root, &["emit-ir"]).env("CSXX_CACHE_DIR", root.join("Lib.csxx")));
    assert_eq!(before.stdout, fallback.stdout);
    event(&fallback, "frontend", "write_failed");
}

#[test]
fn disabled_cache_and_compiler_options_are_isolated() {
    let temp = project();
    let root = temp.path();
    let clean = success(&mut csxx(root, &["check", "--no-cache"]));
    event(&clean, "frontend", "disabled");
    success(csxx(root, &["emit-ir"]).env("CSXX_NO_CACHE", "1"));
    assert!(!root.join("cache").exists());
    let first = success(&mut csxx(root, &["emit-ir"]));
    for flag in ["CSXX_LINQ_FUSION", "CSXX_SPLIT_VIEWS"] {
        let output = success(csxx(root, &["emit-ir"]).env(flag, "0"));
        event(&output, "frontend", "miss");
        event(&output, "bodies", "hit");
        assert_eq!(first.stdout, output.stdout);
    }
    event(&success(&mut csxx(root, &["emit-ir"])), "frontend", "hit");
}

#[test]
fn concurrent_writers_never_publish_partial_snapshots() {
    let temp = project();
    let root = temp.path();
    let clean = success(&mut csxx(root, &["emit-ir", "--no-cache"]));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let result = success(&mut csxx(root, &["emit-ir"]));
                assert_eq!(result.stdout, clean.stdout);
            });
        }
    });
    let warm = success(&mut csxx(root, &["emit-ir"]));
    event(&warm, "frontend", "hit");
    assert_eq!(warm.stdout, clean.stdout);
}

#[test]
fn packed_trees_keep_diagnostic_order_and_recover_after_interrupted_writes() {
    let temp = project();
    let root = temp.path();
    for i in 0..126 {
        fs::write(
            root.join(format!("X{i:03}.csxx")),
            format!("class X{i} {{}}"),
        )
        .unwrap();
    }
    let first = success(&mut csxx(root, &["check"]));
    event(&first, "pack", "measured");
    for i in [100, 2] {
        fs::write(root.join(format!("X{i:03}.csxx")), "class Incomplete {").unwrap();
    }
    let error = csxx(root, &["check"]).output().unwrap();
    assert!(!error.status.success());
    event(&error, "parse", "hit");
    assert!(String::from_utf8_lossy(&error.stderr).contains("X002.csxx:"));
    let partial = success(&mut csxx(root, &["symbols"]));
    assert_eq!(
        partial.stdout,
        success(&mut csxx(root, &["symbols", "--no-cache"])).stdout
    );
    let pack = fs::read_dir(root.join("cache/trees"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(pack, b"incomplete").unwrap();
    for i in [2, 100] {
        fs::remove_file(root.join(format!("X{i:03}.csxx"))).unwrap();
    }
    let recovered = success(&mut csxx(root, &["check"]));
    event(&recovered, "trees", "corrupt");
    event(&recovered, "pack", "measured");
}

#[test]
fn test_entry_points_do_not_certify_application_checks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Only.csxx"),
        "class Only { public static bool TestValid() => true; }",
    )
    .unwrap();
    for _ in 0..2 {
        success(&mut csxx(root, &["test", "Only.csxx"]));
        for command in ["check", "build"] {
            let error = csxx(root, &[command, "Only.csxx"]).output().unwrap();
            assert!(!error.status.success());
            assert!(String::from_utf8_lossy(&error.stderr).contains("CSXX2001"));
        }
    }
}

#[test]
fn stale_compiler_abi_orphans_and_excess_cache_bytes_are_evicted_automatically() {
    let temp = project();
    let root = temp.path();
    let cache_dir = root.join("cache");
    fs::create_dir_all(cache_dir.join("frontend")).unwrap();
    let orphan = cache_dir.join("frontend").join("0".repeat(64));
    fs::write(&orphan, vec![b'x'; 256]).unwrap();
    fs::write(cache_dir.join(".abi"), "0000000000000000-stale-abi").unwrap();

    // First build with the current compiler ABI sweeps the stale-ABI orphan automatically.
    success(&mut csxx(root, &["emit-ir"]));
    assert!(
        !orphan.exists(),
        "stale-ABI cache entry should be purged on ABI transition"
    );
    assert!(cache_dir.join(".abi").is_file());

    // Setting a tight byte cap evicts older entries so the cache stays bounded.
    for v in 1..=12 {
        fs::write(
            root.join("Lib.csxx"),
            format!("class Lib {{ public static int Get() => {v}; }}\n"),
        )
        .unwrap();
        let out = csxx(root, &["emit-ir"])
            .env("CSXX_CACHE_MAX_BYTES", "2048")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let total_bytes: u64 = ["bodies", "checked", "frontend", "syntax", "trees"]
        .iter()
        .filter_map(|stage| fs::read_dir(cache_dir.join(stage)).ok())
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum();
    assert!(
        total_bytes <= 2048,
        "expected cache size <= 2048 bytes after eviction, got {total_bytes}"
    );
}

#[test]
fn specialization_probes_defer_stable_bodies_until_the_complete_pass() {
    let temp = project();
    let root = temp.path();
    let lib = root.join("Lib.csxx");
    let src = r#"class Lib {
    public static int Get() => Project(Identity(8)) + Identity(3L).Small() + Stable();
    public static T Identity<T>(T x) => x;
    public static T Project<T>(T x) => Second(x);
    public static T Second<T>(T x) => Identity(x);
    public static int Stable() => 9;
    public static int Other() => 42;
}
static class Numbers {
    public static int Small(this long n) => (int)n;
}"#;
    fs::write(&lib, src).unwrap();
    let first = success(&mut csxx(root, &["emit-ir"]));
    let probe = event(&first, "specialization", "probe");
    assert!(probe["checked"].as_u64().unwrap() < probe["total"].as_u64().unwrap());
    assert!(probe["requests"].as_u64().unwrap() > 0);
    let unchanged = success(&mut csxx(root, &["emit-ir", "--no-cache"]));
    assert_eq!(first.stdout, unchanged.stdout);
    assert_eq!(success(&mut csxx(root, &["run"])).stdout, b"20\n");

    fs::write(&lib, src.replace("=> 9;", "=> 7;")).unwrap();
    let changed = success(&mut csxx(root, &["emit-ir"]));
    event(&changed, "bodies", "partial");
    assert_eq!(
        changed.stdout,
        success(&mut csxx(root, &["emit-ir", "--no-cache"])).stdout
    );
    assert_eq!(success(&mut csxx(root, &["run"])).stdout, b"18\n");

    // An ordinary error after a blocked declaration must be reported
    // once the missing specializations have been emitted.
    fs::write(&lib, src.replace("=> 9;", "=> MissingName;")).unwrap();
    let mut before = None;
    for flags in [&["check"][..], &["check", "--no-cache"]] {
        let output = csxx(root, flags)
            .env_remove("CSXX_BUILD_TRACE")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains("MissingName"));
        if let Some(earlier) = before {
            assert_eq!(output.stderr, earlier);
        }
        before = Some(output.stderr);
    }
}
