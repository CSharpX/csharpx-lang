use super::super::solver::{self, Answer};
use super::*;
use crate::{generics, llvm, parser, sema::Mode};
use std::path::Path;

const INT: Sort = Sort::Bits(32, true);

fn emit(body: &str) -> String {
    emit_for("int", body)
}

fn emit_for(ty: &str, body: &str) -> String {
    let source = format!(
        "static class Test {{
                static {ty} Probe({ty} x, {ty} y) {{ {body} }}
            }}"
    );
    let file = parser::parse(Path::new("Probe.csxx"), &source).unwrap();
    let program = generics::check(vec![file], Mode::Validation).unwrap();
    assert!(program.entry.is_none());
    llvm::emit_functions(&program)
}

// Evaluate the small constant i32 fixtures without requiring Z3 for
// ordinary compiler unit tests. The real verifier quantifies the inputs.
fn eval(g: &Graph, t: Term) -> u32 {
    use super::super::logic::Op;
    let value = |&v: &Term| eval(g, v);
    match &g.nodes[t.0].op {
        Op::Lit(n) => *n as u32,
        Op::App(op, terms) => match (*op, terms.as_slice()) {
            ("ite", [c, a, b]) => value(if value(c) != 0 { a } else { b }),
            ("and", args) => args.iter().all(|x| value(x) != 0) as u32,
            ("or", args) => args.iter().any(|x| value(x) != 0) as u32,
            ("not", [x]) => (value(x) == 0) as u32,
            ("=", [x, y]) => (value(x) == value(y)) as u32,
            ("bvslt", [x, y]) => ((value(x) as i32) < value(y) as i32) as u32,
            ("bvult", [x, y]) => (value(x) < value(y)) as u32,
            ("bvand", [x, y]) => value(x) & value(y),
            ("bvor", [x, y]) => value(x) | value(y),
            ("bvshl", [x, y]) => value(x).wrapping_shl(value(y)),
            ("bvadd", [x, y]) => value(x).wrapping_add(value(y)),
            ("bvsub", [x, y]) => value(x).wrapping_sub(value(y)),
            ("bvsdiv", [x, y]) => ((value(x) as i32) / (value(y) as i32)) as u32,
            _ => panic!("unexpected test operation {op}"),
        },
        _ => panic!("expected a closed i32 term"),
    }
}

fn run(ir: &str, x: i32, y: i32) -> Option<i32> {
    let mut graph = Graph::default();
    let args = [x, y].map(|n| graph.lit(INT, n as u32 as u64));
    let (safe, result) = execute(&mut graph, ir, 0, &args, INT).unwrap();
    (eval(&graph, safe) == 1).then(|| eval(&graph, result) as i32)
}

#[test]
fn generated_ir_tracks_signed_branches_slot_merges_and_short_circuit() {
    let ir = emit("int z = y; if (x < y && x < 0) z = x; return z + 1;");
    for x in [i32::MIN, -1, 0, 1, i32::MAX] {
        for y in [i32::MIN, -1, 0, 1, i32::MAX] {
            let z = if x < y && x < 0 { x } else { y };
            assert_eq!(run(&ir, x, y), Some(z.wrapping_add(1)));
        }
    }
    let wrong_compare = ir.replacen("icmp slt", "icmp ult", 1);
    assert_ne!(run(&ir, -3, 5), run(&wrong_compare, -3, 5));
    let wrong_arithmetic = ir.replace("add i32", "sub i32");
    assert_ne!(run(&ir, 0, 5), run(&wrong_arithmetic, 0, 5));
}

fn z3_available() -> bool {
    if let Err(err) = solver::version(5000) {
        if std::env::var_os("CSXX_REQUIRE_PROOF_TOOLS").is_none()
            && err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            eprintln!("skipping differential proof because Z3 is absent from PATH");
            return false;
        }
        panic!("cannot run Z3: {err:#}");
    }
    true
}

#[test]
fn z3_distinguishes_a_signed_minimum_from_mistranslations() {
    if !z3_available() {
        return;
    }
    let ir = emit("return x < y ? x : y;");
    let check = |code: &str| {
        let mut g = Graph::default();
        let x = g.input(INT, "x".into());
        let y = g.input(INT, "y".into());
        let (safe, actual) = execute(&mut g, code, 0, &[x, y], INT).unwrap();
        let le = g.app(Sort::Bool, "bvsle", &[x, y]);
        let expected = g.ite(le, x, y);
        let same = g.eq(actual, expected);
        let goal = g.and(safe, same);
        let (script, _) = g.script(goal, false);
        solver::solve(&script, &[], 5000).unwrap()
    };
    assert!(matches!(check(&ir), Answer::Unsat));
    for damaged in [
        ir.replace("icmp slt", "icmp ult"),
        ir.replace("icmp slt", "icmp sgt"),
        ir.replace("ret i32 %v9", "ret i32 %arg0"),
    ] {
        assert!(matches!(check(&damaged), Answer::Sat(_)));
    }
}

#[test]
fn z3_checks_overflow_flags_and_the_branch_that_consumes_them() {
    if !z3_available() {
        return;
    }
    let ir = emit("return checked(x + 1);");
    let check = |code: &str| {
        let mut g = Graph::default();
        let x = g.input(INT, "x".into());
        let one = g.lit(INT, 1);
        let max = g.lit(INT, i32::MAX as u64);
        let (safe, result) = execute(&mut g, code, 0, &[x, one], INT).unwrap();
        let overflow = g.eq(x, max);
        let expected_safe = g.not(overflow);
        let same_flag = g.eq(safe, expected_safe);
        let expected_result = g.app(INT, "bvadd", &[x, one]);
        let same_result = g.eq(result, expected_result);
        let valid_result = g.or(overflow, same_result);
        let goal = g.and(same_flag, valid_result);
        let (script, _) = g.script(goal, false);
        solver::solve(&script, &[], 5000).unwrap()
    };
    assert!(matches!(check(&ir), Answer::Unsat));
    for damaged in [
        ir.replace("llvm.sadd", "llvm.uadd"),
        ir.replace("llvm.sadd", "llvm.ssub"),
        ir.replace("br i1 %v3,", "br i1 false,"),
    ] {
        assert!(matches!(check(&damaged), Answer::Sat(_)));
    }
}

#[test]
fn z3_checks_wide_signed_and_unsigned_overflow_boundaries() {
    if !z3_available() {
        return;
    }
    let mut g = Graph::default();
    let mut goal = g.lit(Sort::Bool, 1);
    let min = i64::MIN as u64;
    for (ty, op, x, y, expected) in [
        ("ulong", "*", u64::MAX, 2, None),
        ("ulong", "*", min, 1, Some(min)),
        ("ulong", "-", 0, 1, None),
        ("ulong", "+", u64::MAX, 1, None),
        ("long", "*", min, u64::MAX, None),
        ("long", "*", u64::MAX, 5, Some((-5i64) as u64)),
        ("long", "-", min, 1, None),
        ("long", "-", min, u64::MAX, Some(min + 1)),
    ] {
        let code = emit_for(ty, &format!("return checked(x {op} y);"));
        let sort = Sort::Bits(64, ty == "long");
        let args = [x, y].map(|v| g.lit(sort, v));
        let (safe, value) = execute(&mut g, &code, 0, &args, sort).unwrap();
        let correct = if let Some(n) = expected {
            let want = g.lit(sort, n);
            let same = g.eq(value, want);
            g.and(safe, same)
        } else {
            g.not(safe)
        };
        goal = g.and(goal, correct);
    }
    let (script, _) = g.script(goal, false);
    assert!(matches!(
        solver::solve(&script, &[], 5000).unwrap(),
        Answer::Unsat
    ));
}

#[test]
fn rejects_malformed_overflow_aggregates_and_extracts() {
    let ir = emit("return checked(x + 1);");
    let mut g = Graph::default();
    let x = g.lit(INT, 0);
    execute(&mut g, &ir, 0, &[x, x], INT).unwrap();
    for (from, to) in [
        ("llvm.sadd", "llvm.sdiv"),
        ("i32(i32", "i64(i32"),
        ("i32(i32", "i32(i64"),
        (", i32 1)", ", i64 1)"),
        ("call { i32,", "call { i64,"),
        ("extractvalue { i32,", "extractvalue { i64,"),
        ("i1 } %v2, 1", "i32 } %v2, 1"),
        ("i1 } %v2, 1", "i1 } %v1, 1"),
        ("%v2, 1", "%v2, 0"),
        ("%v2, 0", "%v2, 1"),
        ("%v2, 0", "%v2, 2"),
        ("%v2, 0", "%v2, 0, 0"),
        ("ret i32 %v6", "ret i32 %v2"),
    ] {
        let damaged = ir.replacen(from, to, 1);
        assert_ne!(ir, damaged, "{from}");
        assert!(execute(&mut g, &damaged, 0, &[x, x], INT).is_err(), "{to}");
    }
}

#[test]
fn poison_is_path_sensitive_and_division_checks_survive_deleted_guards() {
    let ir = emit("return x < 0 ? x : x << y;");
    let removed = ir.replace("and i32", "add i32").replace(", 31\n", ", 0\n");
    assert_eq!(run(&ir, 1, 32), Some(1));
    assert_eq!(run(&removed, 1, 32), None);
    assert_eq!(run(&removed, -1, 32), Some(-1));
    let division = emit("return x / y;");
    assert_eq!(run(&division, 9, -2), Some(-4));
    let no_checks = "define internal i32 @csxx.0(i32 %arg0, i32 %arg1) {
entry.0:
  %v1 = sdiv i32 %arg0, %arg1
  ret i32 %v1
}";
    for code in [division.as_str(), no_checks] {
        assert_eq!(run(code, 7, 0), None);
        assert_eq!(run(code, i32::MIN, -1), None);
    }
}

#[test]
fn rejects_invalid_ir_poison_flags_and_unknown_effects() {
    let ir = emit("return x + y;");
    let mut graph = Graph::default();
    let x = graph.lit(INT, 0);
    let inspect = |g: &mut Graph, text: &str| execute(g, text, 0, &[x, x], INT);
    inspect(&mut graph, &ir).unwrap();
    for (from, to) in [
        ("add i32", "add nsw i32"),
        ("add i32", "add nuw i32"),
        ("add i32", "ashr exact i32"),
        ("add i32", "sdiv exact i32"),
        ("load i32", "load volatile i32"),
        ("i32 %arg0,", "i64 %arg0,"),
        ("store i32 %arg0, ptr %slot0", "store i32 %arg0, ptr %slot1"),
        (
            "store i32 %arg1, ptr %slot1",
            "store i32 %arg1, ptr @global",
        ),
        ("ret i32 %v3", "ret i32 undef"),
        ("ret i32 %v3", "ret i32 poison"),
        ("ret i32 %v3", "ret i32 %slot0"),
        ("ret i32 %v3", "ret i32 %v4"),
        ("ret i32 %v3", "ret i64 %v3"),
        ("ret i32 %v3", "br label %entry.0"),
        ("ret i32 %v3", "br label %missing.0"),
        ("ret i32 %v3", "call void @other()\n  ret i32 %v3"),
        ("ret i32 %v3", "ret i32 %v3\n  ret i32 %v3"),
        ("%v3 =", "%v2 ="),
    ] {
        let damaged = ir.replacen(from, to, 1);
        assert_ne!(ir, damaged, "{from}");
        assert!(inspect(&mut graph, &damaged).is_err(), "{to}");
    }
    assert!(inspect(&mut graph, &ir.repeat(2)).is_err());
}

#[test]
fn phi_cannot_use_another_arms_temporary() {
    let ir = emit("return x < y ? x : y;");
    let mut graph = Graph::default();
    let x = graph.lit(INT, 0);
    execute(&mut graph, &ir, 0, &[x, x], INT).unwrap();
    let edited = ir.replace("phi i32 [ %v7,", "phi i32 [ %v8,");
    assert_ne!(ir, edited);
    assert!(execute(&mut graph, &edited, 0, &[x, x], INT).is_err());
}
