//! Public contracts, proof gates and the native example. Only external
//! solver checks need proof tools on PATH.
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::ErrorKind,
    path::Path,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

const EXAMPLE: &str = include_str!("../examples/VerifiedArithmetic/Program.csxx");
const OUTPUT: &[u8] = b"Requested 11, accepted 8, counted 8.\n";
const CONDITIONAL: &str = r#"return Gate.Accept(-1);
static class Gate {
    [Ensures(nameof(Post))]
    public static int Accept(int x) => x < 0 ? 0 : x;
    static bool Post(int x, int result) => result == (x < 0 ? 0 : x);
}
"#;

fn available(tool: &str) -> bool {
    let flag = if tool == "z3" {
        "-version"
    } else {
        "--version"
    };
    match Command::new(tool).arg(flag).output() {
        Err(e)
            if e.kind() == ErrorKind::NotFound
                && env::var("CSXX_REQUIRE_PROOF_TOOLS").as_deref() != Ok("1") =>
        {
            eprintln!("skipping external proof check because {tool} is absent from PATH");
            false
        }
        result => {
            let version = result.unwrap_or_else(|e| panic!("cannot run {tool}: {e}"));
            assert!(version.status.success(), "{tool} {flag}: {version:?}");
            true
        }
    }
}

fn fixture(source: &str) -> TempDir {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    dir
}

fn example() -> TempDir {
    let dir = fixture(EXAMPLE);
    fs::write(
        dir.path().join("VerifiedArithmetic.csxxproj"),
        include_str!("../examples/VerifiedArithmetic/VerifiedArithmetic.csxxproj"),
    )
    .unwrap();
    dir
}

fn csxx(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.current_dir(dir).args(args);
    cmd
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn pass(dir: &Path, args: &[&str]) -> Output {
    let out = csxx(dir, args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    out
}

fn reject(out: Output, code: &str) {
    assert_eq!(out.status.code(), Some(1), "{code}: {out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(code),
        "{code}: {out:?}"
    );
}

fn prove_failure(source: &str, code: &str) {
    let dir = fixture(source);
    let out = csxx(dir.path(), &["prove", "Program.csxx"])
        .output()
        .unwrap();
    reject(out, code);
}

#[test]
fn contracts_do_not_add_native_runtime_dependencies() {
    let dir = example();
    let out = pass(dir.path(), &["run", "--release"]);
    assert_eq!(out.stdout, OUTPUT);
}

#[test]
fn missing_predicate_is_a_frontend_error() {
    let dir = fixture(&CONDITIONAL.replace("nameof(Post)", "nameof(NotDeclared)"));
    let out = csxx(dir.path(), &["check", "Program.csxx"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("NotDeclared"));
    reject(out, "CSXX2031");
}

#[test]
fn a_missing_solver_cannot_discharge_a_contract() {
    let dir = fixture(CONDITIONAL);
    let out = csxx(dir.path(), &["prove", "Program.csxx"])
        .env("PATH", dir.path())
        .output()
        .unwrap();
    reject(out, "CSXX4004");
}

#[test]
fn a_project_with_no_contracts_cannot_report_proof_success() {
    prove_failure("return 0;", "CSXX4001");
}

#[test]
fn prove_the_example_and_gate_the_native_build() {
    if !available("z3") {
        return;
    }
    let dir = example();
    let out = pass(dir.path(), &["prove", ".", "--json", "--emit", "proofs"]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["verified"], true);
    assert_eq!(report["lean"], false);
    assert_eq!(report["llvm"], false);
    assert_eq!(report["sources"][0]["sha256"], digest(EXAMPLE.as_bytes()));
    assert_eq!(report["methods"].as_array().unwrap().len(), 2);
    let text = report["methods"].to_string();
    assert!(text.contains("Clamp") && text.contains("Count"), "{text}");
    let proofs = dir.path().join("proofs");
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(proofs.join("report.json")).unwrap()).unwrap();
    assert_eq!(report, saved);
    let obligations = report["obligations"].as_array().unwrap();
    let lean = fs::read_to_string(proofs.join("Proof.lean")).unwrap();
    assert_eq!(report["lean_sha256"], digest(lean.as_bytes()));
    assert_eq!(lean.matches("#print axioms").count(), obligations.len());
    let mut saw_witness = false;
    let mut saw_refutation = false;
    for (index, item) in obligations.iter().enumerate() {
        let file = format!("{index:04}.smt2");
        assert_eq!(item["query"], file);
        assert_eq!(
            item["sha256"],
            digest(&fs::read(proofs.join(&file)).unwrap())
        );
        assert_eq!(item["theorem"], format!("csxx_{index}"));
        assert!(lean.contains(&format!("#print axioms csxx_{index}\n")));
        let result = Command::new("z3")
            .args(["-T:30", "-smt2"])
            .arg(proofs.join(file))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let answer = String::from_utf8(result.stdout).unwrap();
        assert_eq!(item["expected"], answer.trim());
        match answer.trim() {
            "sat" => saw_witness = true,
            "unsat" => saw_refutation = true,
            _ => panic!("invalid replay {index}: {answer:?}"),
        }
    }
    assert!(saw_witness && saw_refutation);
    assert!(!dir.path().join("bin").exists());
    pass(dir.path(), &["build", ".", "--prove"]);
    let exe = dir
        .path()
        .join("bin/Debug/VerifiedArithmetic")
        .with_extension(env::consts::EXE_EXTENSION);
    let run = Command::new(exe).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, OUTPUT);
}

#[test]
fn replay_the_example_with_lean() {
    if !available("z3") || !available("lean") {
        return;
    }
    let dir = example();
    let out = pass(
        dir.path(),
        &[
            "prove",
            ".",
            "--lean",
            "--deny-overflow",
            "--json",
            "--timeout-ms",
            "60000",
        ],
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["lean"], true);
    assert_eq!(report["deny_overflow"], true);
}

#[test]
fn library_without_entry_has_replayable_llvm_and_lean_goals() {
    if !available("z3") || !available("lean") {
        return;
    }
    let conditional = fixture(CONDITIONAL.split_once('\n').unwrap().1);
    let both = pass(
        conditional.path(),
        &[
            "prove",
            "Program.csxx",
            "--llvm",
            "--lean",
            "--json",
            "--emit",
            "library-proof",
            "--timeout-ms",
            "60000",
        ],
    );
    let report: serde_json::Value = serde_json::from_slice(&both.stdout).unwrap();
    assert_eq!(report["lean"], true);
    assert_eq!(report["llvm"], true);
    let proofs = conditional.path().join("library-proof");
    let llvm = fs::read_to_string(proofs.join("functions.ll")).unwrap();
    assert_eq!(report["llvm_functions_sha256"], digest(llvm.as_bytes()));
    assert!(llvm.contains("phi i32") && !llvm.contains("@main("));
    let replay = Command::new("lean")
        .current_dir(&proofs)
        .args(["-DwarningAsError=true", "Proof.lean"])
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
}

#[test]
fn evidence_is_never_mixed_with_an_existing_directory() {
    if !available("z3") {
        return;
    }
    let dir = fixture(CONDITIONAL);
    let proofs = dir.path().join("old-proof");
    fs::create_dir(&proofs).unwrap();
    let saved = proofs.join("Proof.lean");
    fs::write(&saved, "original").unwrap();
    let out = csxx(
        dir.path(),
        &["prove", "Program.csxx", "--emit", "old-proof"],
    )
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(fs::read_to_string(saved).unwrap(), "original");
    assert_eq!(fs::read_dir(proofs).unwrap().count(), 1);
}

#[test]
fn llvm_translation_checks_transitive_calls_and_short_circuit_safety() {
    if !available("z3") {
        return;
    }
    let dir = fixture(CONDITIONAL);
    let args = ["prove", "Program.csxx", "--llvm"];
    pass(dir.path(), &args);
    let nested = CONDITIONAL.replace(
        "=> x < 0 ? 0 : x;",
        "=> Clean(x);
    static int Clean(int x) => x < 0 ? 0 : Identity(x);
    static int Identity(int x) => x;",
    );
    let file = dir.path().join("Program.csxx");
    fs::write(&file, &nested).unwrap();
    pass(dir.path(), &["prove", "Program.csxx"]);
    pass(dir.path(), &args);

    let unsafe_call = nested.replace("=> x;", "=> x == 0 ? 1 / x : x;");
    fs::write(&file, &unsafe_call).unwrap();
    let failure = csxx(dir.path(), &args).output().unwrap();
    let message = String::from_utf8_lossy(&failure.stderr);
    assert!(
        message.contains("nonzero divisor") && message.contains("x=0"),
        "{message}"
    );
    reject(failure, "CSXX4003");

    // The same helper is safe when the right operand is evaluated only for x > 0.
    let guarded = unsafe_call.replace(
        "x < 0 ? 0 : Identity(x)",
        "x > 0 && Identity(x) == x ? x : 0",
    );
    fs::write(file, guarded).unwrap();
    pass(dir.path(), &args);
}

#[test]
fn a_cached_ordinary_build_cannot_bypass_a_failing_contract() {
    if !available("z3") {
        return;
    }
    let dir = fixture(&CONDITIONAL.replace("result ==", "result !="));
    pass(dir.path(), &["build", "Program.csxx"]);
    let out = csxx(dir.path(), &["build", "Program.csxx", "--prove"])
        .output()
        .unwrap();
    reject(out, "CSXX4003");
}

fn arithmetic(expr: &str, post: &str) -> String {
    format!(
        "return Gate.F(1);
static class Gate {{
    [Ensures(nameof(Post))]
    public static int F(int x) => {expr};
    static bool Post(int x, int result) => {post};
}}"
    )
}

#[test]
fn integer_safety_depends_on_the_reachable_path_and_overflow_policy() {
    if !available("z3") {
        return;
    }
    let safe = fixture(&arithmetic(
        "x == 0 ? 0 : 42 / x",
        "(x != 0 || result == 0) && (x == 0 || result == 42 / x)",
    ));
    pass(safe.path(), &["prove", "Program.csxx"]);
    for expr in ["42 / x", "x / -1", "checked(x + 1)"] {
        prove_failure(&arithmetic(expr, "true"), "CSXX4003");
    }
    let wrapping = fixture(&arithmetic("x + 1", "result != x"));
    pass(wrapping.path(), &["prove", "Program.csxx"]);
    let strict = csxx(
        wrapping.path(),
        &["prove", "Program.csxx", "--deny-overflow", "--json"],
    )
    .output()
    .unwrap();
    assert_eq!(strict.status.code(), Some(1), "{strict:?}");
    let report: serde_json::Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(report["verified"], false);
    let error = report["error"].as_str().unwrap();
    assert!(
        error.contains("CSXX4003") && error.contains("2147483647"),
        "{error}"
    );
}

#[test]
fn checked_narrowing_obeys_the_precondition_and_widening_preserves_sign() {
    if !available("z3") {
        return;
    }
    let source = r#"return;
static class Convert {
    [Requires(nameof(InRange))]
    [Ensures(nameof(Exact))]
    public static byte Narrow(uint x) => checked((byte)x);
    static bool InRange(uint x) => x <= 255u;
    static bool Exact(uint x, byte result) => (uint)result == x;

    [Ensures(nameof(SameSign))]
    public static long Widen(int x) => x;
    static bool SameSign(int x, long result) => (result < 0) == (x < 0);
}
"#;
    let dir = fixture(source);
    pass(dir.path(), &["prove", "Program.csxx"]);
    prove_failure(&source.replace("255u", "256u"), "CSXX4003");
}

#[test]
fn proofs_reject_false_claims_recursion_and_empty_input_domains() {
    if !available("z3") {
        return;
    }
    prove_failure(&arithmetic("x", "result > x"), "CSXX4003");
    prove_failure(&arithmetic("F(x)", "result == x"), "CSXX4001");
    let impossible = CONDITIONAL.replace(
        "[Ensures",
        "static bool A(int x) => x < 0;
    static bool B(int x) => x >= 0;
    [Requires(nameof(A))]
    [Requires(nameof(B))]
    [Ensures",
    );
    prove_failure(&impossible, "CSXX4002");
}

#[test]
fn caller_must_establish_the_callee_precondition_on_each_call_path() {
    if !available("z3") {
        return;
    }
    let source = r#"return;
static class Input {
    [Requires(nameof(Valid))]
    [Ensures(nameof(Exact))]
    public static int Accept(int x) => x;
    static bool Valid(int x) => x >= 0;
    static bool Exact(int x, int result) => result == x;

    [Ensures(nameof(Exact))]
    public static int Forward(int x) => x < 0 ? x : Accept(x);
}
"#;
    let dir = fixture(source);
    pass(dir.path(), &["prove", "Program.csxx"]);
    prove_failure(&source.replace("x < 0 ? x : ", ""), "CSXX4003");
}

#[test]
fn loop_proof_checks_entry_preservation_and_strict_progress() {
    if !available("z3") {
        return;
    }
    for (before, after) in [
        ("completed >= 0", "completed > 0"),
        ("completed >= 0", "completed == 0"),
        ("bound - completed", "bound"),
        ("completed <= bound", "bound >= 0"),
    ] {
        let broken = EXAMPLE.replace(before, after);
        assert_ne!(broken, EXAMPLE);
        prove_failure(&broken, "CSXX4003");
    }
    prove_failure(
        &EXAMPLE.replace("[Decreases(nameof(Remaining))]", ""),
        "CSXX4001",
    );
}

#[test]
fn strict_entry_gate_checks_the_same_native_module_and_rejects_partial_coverage() {
    if !available("z3") || !available("lean") {
        return;
    }
    let source = r#"static class App {
    [Ensures(nameof(Ok))]
    static int Main() => checked(42 - 42);
    static bool Ok(int code) => code == 0;
}"#;
    let dir = fixture(source);
    let args = [
        "build",
        "Program.csxx",
        "--prove",
        "--release",
        "--lean",
        "--llvm",
        "--entry",
        "--deny-overflow",
        "--emit",
        "proof",
        "--json",
        "--timeout-ms",
        "60000",
    ];
    let out = pass(dir.path(), &args);
    let build: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        Command::new(build["executable"].as_str().unwrap())
            .status()
            .unwrap()
            .success()
    );
    let evidence = dir.path().join("proof");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(evidence.join("report.json")).unwrap()).unwrap();
    for flag in ["entry", "lean", "llvm", "deny_overflow", "verified"] {
        assert_eq!(report[flag], true);
    }
    let ir = fs::read_to_string(evidence.join("functions.ll")).unwrap();
    assert!(ir.contains("define i32 @main("));
    assert_eq!(report["llvm_functions_sha256"], digest(ir.as_bytes()));
    let dir = fixture(CONDITIONAL);
    reject(csxx(dir.path(), &args).output().unwrap(), "CSXX4001");
    assert!(!dir.path().join("proof").exists());
    assert!(!dir.path().join("bin").exists());
    let with_assumption = source.replace(
        "[Ensures",
        "static bool Assumption()=>true; [Requires(nameof(Assumption))] [Ensures",
    );
    let dir = fixture(&with_assumption);
    reject(
        csxx(dir.path(), &["prove", "Program.csxx", "--entry"])
            .output()
            .unwrap(),
        "CSXX4001",
    );
}

#[test]
fn store_writer_publish_rejects_stale_success_for_an_ambiguous_commit() {
    if !available("z3") {
        return;
    }
    let notes = include_str!("../examples/StoreApi/Notes.csxx");
    let receipt = notes
        .split_once("internal static class Receipt")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let source = format!("internal static class Receipt{receipt}\n}}");
    let dir = fixture(&source);
    let args = ["prove", "Program.csxx", "--llvm"];
    pass(dir.path(), &args);
    fs::write(
        dir.path().join("Program.csxx"),
        source.replace("committed ? result : -2L", "result"),
    )
    .unwrap();
    let out = csxx(dir.path(), &args).output().unwrap();
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("committed=false"),
        "{out:?}"
    );
    reject(out, "CSXX4003");
}

const DISPATCH: &str = include_str!("../examples/VerifiedDispatch/Program.csxx");

fn closed_build(dir: &Path, flag: &str) -> (std::path::PathBuf, serde_json::Value) {
    let args = [
        "build",
        "Program.csxx",
        "--prove",
        "--release",
        flag,
        "--deny-overflow",
        "--emit",
        "proof",
        "--json",
        "--timeout-ms",
        "60000",
    ];
    let output = pass(dir, &args);
    let built: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let proof = dir.join("proof");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(proof.join("report.json")).unwrap()).unwrap();
    for key in [
        "verified",
        "whole",
        "lean",
        "llvm",
        "entry",
        "deny_overflow",
    ] {
        assert_eq!(report[key], true);
    }
    for (file, field) in [
        ("Whole.lean", "whole_lean_sha256"),
        ("Proof.lean", "lean_sha256"),
        ("functions.ll", "llvm_functions_sha256"),
    ] {
        assert_eq!(report[field], digest(&fs::read(proof.join(file)).unwrap()));
    }
    for name in ["RATTLE-NOTICE", "RATTLE-LICENSE"] {
        assert!(proof.join(name).is_file());
    }
    let covered = report["coverage"].as_array().unwrap();
    let claims = report["obligations"].as_array().unwrap();
    for method in covered {
        assert_eq!(method["covered"], true);
        let witness = format!(
            "reachable method {} (id {})",
            method["name"].as_str().unwrap(),
            method["id"]
        );
        assert!(
            claims
                .iter()
                .any(|x| x["claim"] == witness && x["expected"] == "sat")
        );
    }
    (built["executable"].as_str().unwrap().into(), report)
}

#[test]
fn whole_rejects_unaccounted_or_vacuous_helpers_and_unverified_inputs() {
    let args = ["prove", "Program.csxx", "--whole", "--emit", "proof"];
    for extra in [
        "static class Lib { public static T Id<T>(T value) => value; }",
        "class Lib { public int Value; }",
    ] {
        let dir = fixture(&format!("{DISPATCH}\n{extra}"));
        reject(csxx(dir.path(), &args).output().unwrap(), "CSXX4001");
    }
    let dir = fixture(DISPATCH);
    reject(
        csxx(dir.path(), &["build", "Program.csxx", "--prove", "--elf"])
            .output()
            .unwrap(),
        "CSXX4001",
    );
    reject(
        csxx(dir.path(), &["build", "Program.csxx", "--whole"])
            .output()
            .unwrap(),
        "require --prove",
    );
    if !available("z3") {
        return;
    }
    for expr in ["x", "x != x ? Hidden(x) : x"] {
        let source = format!(
            r#"static class Program {{
            [Ensures(nameof(Post))] static int Main() => Id(42);
            static bool Post(int result) => result == 42;
            static int Id(int x) => {expr};
            static int Hidden(int x) => x;
        }}"#
        );
        let dir = fixture(&source);
        let output = csxx(dir.path(), &args).output().unwrap();
        reject(output, "uncovered method Program.Hidden");
        assert!(!dir.path().join("proof").exists());
    }
}

#[test]
fn whole_checks_a_host_build_and_an_admissible_path_from_any_root() {
    if !available("z3") || !available("lean") {
        return;
    }
    // The call to Tie is dead for Main's constants, feasible for Select.
    let src = DISPATCH
        .replace("first <= second))", "Tie(first, second)))")
        .replace(
            "static bool Fits",
            "static bool Tie(int a, int b) => a <= b;\n    static bool Fits",
        );
    let dir = fixture(&src);
    let (exe, report) = closed_build(dir.path(), "--whole");
    assert_eq!(report["coverage"].as_array().unwrap().len(), 7);
    assert_eq!(report["entry_result_bits"], 42);
    assert_eq!(report["elf"], false);
    assert!(report["elf_sha256"].is_null());
    assert!(!dir.path().join("proof/program.elf").exists());
    assert_eq!(Command::new(exe).status().unwrap().code(), Some(42));
}

#[test]
fn elf_certificate_binds_the_image_the_interpreter_and_the_full_result() {
    if !available("z3") || !available("lean") {
        return;
    }
    let dir = fixture(DISPATCH);
    let (exe, report) = closed_build(dir.path(), "--elf");
    let proof = dir.path().join("proof");
    let image = fs::read(&exe).unwrap();
    assert!(image.starts_with(b"\x7fELF"));
    assert_eq!(image, fs::read(proof.join("program.elf")).unwrap());
    assert_eq!(report["elf_sha256"], digest(&image));
    assert_eq!(report["entry_result_bits"], 42);
    assert_eq!(report["coverage"].as_array().unwrap().len(), 6);
    assert_eq!(report["machine_model"], "linux-x86_64-exit-group-v1");
    if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(42));
    }

    // Mutate one literal at a time without changing the theorem statements.
    // 298 has the same low eight bits as 42 and would pass a shell-only test.
    let cert = fs::read_to_string(proof.join("Whole.lean")).unwrap();
    assert!(cert.contains(&format!("def image : List X86.Byte := {image:?}")));
    for (before, after) in [
        ("[127, 69, 76, 70,", "[126, 69, 76, 70,"),
        ("191, 42, 0, 0, 0", "191, 42, 1, 0, 0"),
        ("184, 231, 0, 0, 0", "184, 230, 0, 0, 0"),
        ("(.lit .i32 40)", "(.lit .i32 41)"),
    ] {
        let broken = cert.replacen(before, after, 1);
        assert_ne!(broken, cert);
        fs::write(dir.path().join("Broken.lean"), broken).unwrap();
        let check = Command::new("lean")
            .current_dir(dir.path())
            .args(["-DwarningAsError=true", "Broken.lean"])
            .output()
            .unwrap();
        assert!(!check.status.success(), "accepted mutation of {before}");
        assert!(
            String::from_utf8_lossy(&check.stdout).contains("error"),
            "{check:?}"
        );
    }

    fs::write(
        dir.path().join("Program.csxx"),
        DISPATCH.replace("status == 42", "status == 43"),
    )
    .unwrap();
    reject(
        csxx(
            dir.path(),
            &[
                "build",
                "Program.csxx",
                "--release",
                "--prove",
                "--elf",
                "--emit",
                "failed",
            ],
        )
        .output()
        .unwrap(),
        "CSXX4003",
    );
    assert!(!dir.path().join("failed").exists());
    assert_eq!(image, fs::read(exe).unwrap());
}

#[test]
fn elf_exit_checks_zero_and_negative_values_even_with_a_weak_postcondition() {
    if !available("z3") || !available("lean") {
        return;
    }
    for (value, expected) in [(0, 0u32), (-1, u32::MAX)] {
        let dir = fixture(&format!(
            r#"static class Program {{
            [Ensures(nameof(Ok))] static int Main() {{
                int n = {value};
                n += 1;
                return n == 0 || 4 / n > 0 ? n - 1 : 10;
            }}
            static bool Ok(int x) => x <= 0;
        }}"#
        ));
        let (exe, report) = closed_build(dir.path(), "--elf");
        assert_eq!(report["entry_result_bits"], expected);
        if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
            assert_eq!(
                Command::new(exe).status().unwrap().code(),
                Some((expected & 255) as i32)
            );
        }
    }
}
