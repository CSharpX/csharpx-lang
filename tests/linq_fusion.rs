//! Test the actual optimization boundary, not just equivalent printed output.
use std::{fs, process::Command};

const MARKER: &str = "; csxx.linq.array.sum";
const WORKER: &str = r#"using System;
using System.Linq;
using System.Threading.Tasks;

int[] values = [1, 2, 3, 4];
int calls = 0;
Console.WriteLine(values.Where(n => {
    calls++;
    if (calls == 1) {
        values[1] = 9;
        values = new int[] { 100 };
    }
    return n > 0;
}).Select(n => {
    // Force safepoints after replacing the caller's only reference.
    string text = "";
    for (int j = 0; j < 5; j++) text += "0";
    return int.Parse(text + n);
}).Sum());
Console.WriteLine(values[0]);

int[] shared = [1, 9, 3, 4];
Console.WriteLine(await Task.Run(() => Compute.Total(shared)));
Console.WriteLine(await Task.Run(() => Compute.Total(new int[0])));
static class Compute
{
    public static int Total(int[] input)
        => input.Where(x => x > 0).Select(x => x * 2).Sum();
}
"#;

fn compile(code: &str, command: &str, fusion: bool, release: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), code).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .env("CSXX_LINQ_FUSION", if fusion { "1" } else { "0" })
        .env("CSXX_WORKERS", if release { "4" } else { "1" })
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_STATS", "0")
        .args([command, "App.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

#[test]
fn worker_proxies_and_captured_array_reassignment_keep_the_owner_alive() {
    let ir = compile(WORKER, "emit-ir", true, false);
    assert_eq!(ir.matches(MARKER).count(), 2);
    for helper in ir.split(MARKER).skip(1) {
        let body = helper.split_once("\n}").unwrap().0;
        assert_eq!(body.matches("call i32 @csxx_length(").count(), 1);
        assert_eq!(body.matches("call ptr @csxx_at(").count(), 1);
        let (setup, body) = body.split_once("loop.body").unwrap();
        assert!(setup.contains("call ptr @csxx_at("));
        assert!(body.contains("getelementptr i32, ptr"));
        assert!(body.contains("load atomic i32"));
        assert!(body.contains("@llvm.sadd.with.overflow.i32"));
    }
    assert!(!compile(WORKER, "emit-ir", false, false).contains(MARKER));
    for enabled in [true, false] {
        for release in [true, false] {
            assert_eq!(compile(WORKER, "run", enabled, release), "17\n100\n34\n0\n");
        }
    }
}

#[test]
fn preserve_queries_that_require_a_cursor_or_delegate_evaluation() {
    let program = r#"using System;
using System.Collections.Generic;
using System.Linq;
int[] a = [1, 2, 3];
var list = new List<int> { 1, 2 };
Func<int, int> callback = n => n + 1;
var saved = a.Where(x => x > 0).Select(n => n);
Console.WriteLine(saved.Sum());
Console.WriteLine(saved.Sum());
Console.WriteLine(list.Where(x => x != 0).Select(n => n).Sum());
Console.WriteLine(a.Where((x, i) => i > 0).Select(n => n).Sum());
Console.WriteLine(a.Where(x => true).Select((n, i) => i).Sum());
Console.WriteLine(a.SkipWhile(x => x > 0).Select(x => x).Sum());
Console.WriteLine(a.TakeWhile(x => x > 1).Select(x => x).Sum());
Console.WriteLine(a.Where(x => true).Select(callback).Sum());
Console.WriteLine(a.Where(x => true).Select(n => (double)n).Sum());
"#;
    assert!(!compile(program, "emit-ir", true, false).contains(MARKER));
    assert_eq!(
        compile(program, "run", true, true),
        "6\n6\n3\n5\n3\n0\n0\n9\n6\n"
    );
}

#[test]
fn resolved_instance_method_groups_and_long_accumulation() {
    let program = r#"using System;
using System.Linq;
long[] a = [2147483648L, -1L, 4L];
var rules = new Rules();
Console.WriteLine(a.Where(rules.Keep).Select(rules.Map).Sum());
Console.WriteLine(rules.Calls);
class Rules
{
    public int Calls;
    public bool Keep(long n) { Calls++; return n > 0; }
    public bool Keep(int n) => false;
    public long Map(long n) { Calls++; return n + 1; }
    public int Map(int n) => 0;
}
"#;
    let ir = compile(program, "emit-ir", true, false);
    let (_, helper) = ir.split_once(MARKER).unwrap();
    assert!(helper.contains("@llvm.sadd.with.overflow.i64"));
    assert!(helper.contains("getelementptr i64, ptr"));
    for enabled in [false, true] {
        assert_eq!(compile(program, "run", enabled, true), "2147483654\n5\n");
    }
}
