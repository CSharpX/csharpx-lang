//! Verify overload shapes before code generation, then exercise each
//! materialization and identity guarantee in the generated native program.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Group.csxx"), source).unwrap();
    for (flag, profile) in [(None, "Debug"), (Some("--release"), "Release")] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["build", "Group.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let app = dir.path().join(format!("bin/{profile}/Group{EXE_SUFFIX}"));
        for workers in ["1", "4"] {
            let mut child = Command::new(&app)
                .current_dir(dir.path())
                .env("CSXX_WORKERS", workers)
                .env("CSXX_GC_STRESS", "1")
                .env_remove("CSXX_GC_STATS")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("stalled {profile} task group with {workers} workers");
                }
                thread::sleep(Duration::from_millis(10));
            }
            let result = child.wait_with_output().unwrap();
            assert!(
                result.status.success(),
                "{profile} workers={workers} {result:?}"
            );
            assert!(result.stderr.is_empty(), "{result:?}");
            assert_eq!(
                result.stdout,
                expected.as_bytes(),
                "{profile} workers={workers}"
            );
        }
    }
}

#[test]
fn overlapping_groups_and_abandoned_promises() {
    run(include_str!("native/groups.csxx"), "groups OK\n");
}

#[test]
fn scalar_widths_and_references_survive_worker_heap_transfer() {
    run(
        r#"using System;
using System.Threading.Tasks;

var bits = await Task.WhenAll(Task.Run(() => true), Task.Run(() => false));
var small = await Task.WhenAll(Task.Run(() => -1234), Task.Run(() => 5));
var large = await Task.WhenAll(Task.Run(() => -12345678901L));
var single = await Task.WhenAll(Task.Run(() => -45.5f));
var precise = await Task.WhenAll(Task.Run(() => -110.5));
var narrow = await Task.WhenAll(Task.Run(() => Small.Low));
var wide = await Task.WhenAll(Task.Run(() => Wide.Low));

// The workers return objects containing groups that can still be pending.
// Each group must keep the original handle alive across later collections.
var batches = await Task.WhenAll(Batch.Make(1), Batch.Make(2));
var rows = await Task.WhenAll(batches[0].Rows, batches[1].Rows);
var winners = await Task.WhenAll(batches[0].Winner, batches[1].Winner);
await Task.Delay(1);
if (!bits[0] || bits[1] || small[0] != -1234 || small[1] != 5) return 1;
if (large[0] != -12345678901L || single[0] != -45.5f || precise[0] != -110.5) return 2;
if (narrow[0] != Small.Low || wide[0] != Wide.Low) return 3;
if (rows[0][1] != "row 1" || rows[1][0] != "row 2") return 4;
if (winners[0] != await batches[0].Winner || await winners[1] != "row 2") return 5;
Console.WriteLine("layout OK");
return 0;

enum Small { Low = -123 }
enum Wide : long { Low = -5000000000L }
class Batch
{
    public Task<string[]> Rows;
    public Task<Task<string>> Winner;
    static async Task<string> Row(int value) {
        await Task.Delay(2);
        return "row " + value;
    }
    public static async Task<Batch> Make(int value) {
        var batch = new Batch();
        var row = Row(value);
        batch.Rows = Task.WhenAll(row, row);
        batch.Winner = Task.WhenAny(row, row);
        await Task.Delay(0);
        return batch;
    }
}"#,
        "layout OK\n",
    );
}

#[test]
fn async_line_batches_give_collection_arguments_an_array_target() {
    run(
        r#"using System;
using System.IO;
using System.Linq;
using System.Threading.Tasks;

await Task.WhenAll([
    File.WriteAllLinesAsync("rows.txt", ["one", null, "three"]),
    File.WriteAllLinesAsync("empty.txt", [])]);
await File.AppendAllLinesAsync("rows.txt", [default, "five"]);
string[] paths = ["rows.txt", "empty.txt"];
var contents = await Task.WhenAll(paths.Select(path => File.ReadAllLinesAsync(path)));
Console.WriteLine(contents[0].Length);
Console.WriteLine(string.Join(",", contents[0]));
Console.WriteLine(contents[1].Length);"#,
        "5\none,,three,,five\n0\n",
    );
}

#[test]
fn overloads_inference_nested_winners_and_eager_sequence_snapshots() {
    run(
        r#"using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;

// The same typed handle can be observed through both overload families.
var first = Task.Run(() => 18);
var second = Task.Run(() => 24);
Task<int[]> ordered = Helpers.All(first, second);
var numbers = await ordered;
Console.WriteLine(numbers.Select(n => n + 1).Sum());
Console.WriteLine(ordered.Result == numbers);
Task<Task<int>> selected = Helpers.Any(second, first);
Task<int> winner = await selected;
Console.WriteLine(winner == second);
Console.WriteLine(await await Task.WhenAny<int>(first));
var nested = await Task.WhenAll(selected, selected);
Console.WriteLine(nested[0] == second && nested[1] == second);

Task untyped = first;
Task[] mixed = { first, Task.Delay(1), second };
await Task.WhenAll(mixed);
Task all = Task.WhenAll(first, Task.Run(() => "hello"));
all.Wait();
Console.WriteLine(await Task.WhenAny(untyped, second) == first);
Console.WriteLine(Helpers.Kind(first));
Console.WriteLine(Helpers.Kind(untyped));
Console.WriteLine((await Task.WhenAll<int>()).Length);
Console.WriteLine(Task.WhenAll().IsCompleted);
Console.WriteLine((await Task.WhenAll<int>([])).Length);
Console.WriteLine((await Task.WhenAll([second, first])).Select(v => v / 2).Sum());
Console.WriteLine(await await Task.WhenAny([second, first]));
await Task.WhenAll([first, Task.Delay(1)]);

// Enumerate once, at the invocation, even when the result is consumed twice.
var list = new List<Task<int>> { first, second };
Task<int[]> snapshot = Task.WhenAll(list);
var chosen = Task.WhenAny(list);
list.Clear();
Console.WriteLine((await snapshot).Sum());
Console.WriteLine(await chosen == first);
IEnumerable<Task<int>> lazy = Enumerable.Range(1, 3).Select(n => Helpers.Start(n));
var group = Task.WhenAll(lazy);
Console.WriteLine("captured");
Console.WriteLine((await group).Sum());
Console.WriteLine(group.Result.Length);

var parent = Task.Run(async () => {
    var x = Task.Run(() => 19);
    var values = await Task.WhenAll(x, Task.Run(() => 23));
    return values.Sum();
});
Console.WriteLine(await parent);
static class Helpers
{
    public static Task<T[]> All<T>(Task<T> a, Task<T> b) => Task.WhenAll<T>(a, b);
    public static Task<Task<T>> Any<T>(Task<T> a, Task<T> b) => Task.WhenAny(a, b);
    public static Task<int> Start(int n) {
        Console.WriteLine(n);
        return Task.Run(() => n * n);
    }
    public static string Kind(Task x) => "base";
    public static string Kind(Task<int> x) => "int";
}"#,
        "44\nTrue\nTrue\n18\nTrue\nTrue\nint\nbase\n0\nTrue\n0\n21\n24\n42\nTrue\n1\n2\n3\ncaptured\n14\n3\n42\n",
    );
}

#[test]
fn normal_and_expanded_argument_errors_are_synchronous() {
    run(
        r#"using System;
using System.Collections.Generic;
using System.Threading.Tasks;

Task<int>[] none = null;
List<Task> missingList = null;
IEnumerable<Task<string>> missingSequence = null;
int count = 0;
try { Task.WhenAll(none); } catch (ArgumentNullException ex) { count++; }
try { Task.WhenAny(missingList); } catch (ArgumentNullException ex) { count++; }
try { Task.WhenAll(missingSequence); } catch (ArgumentNullException ex) { count++; }
try { Task.WhenAny<int>(); } catch (ArgumentException ex) { count++; }
try { Task.WhenAll(Task.Run(() => 1), null); } catch (ArgumentException ex) { count++; }
Task nullHandle = null;
try { Task.WhenAny(nullHandle); } catch (ArgumentException ex) { count++; }
try { Task.WhenAll([null]); } catch (ArgumentNullException ex) { return 1; } catch (ArgumentException ex) { count++; }
Console.WriteLine(count);
return 0;"#,
        "7\n",
    );
}

#[test]
fn type_arguments_array_writes_and_worker_boundaries_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    for (body, code) in [
        ("Task.WhenAll(42);", "CSXX2024"),
        ("Task.WhenAny(new string[1]);", "CSXX2024"),
        ("Task.WhenAny(Task.Delay(1), new Task[1]);", "CSXX2024"),
        ("Task.WhenAll<int, string>();", "CSXX2024"),
        ("Task.WhenAll<int>(Task.Delay(1));", "CSXX2024"),
        ("Task.WhenAny<long>(new Task<int>[1]);", "CSXX2024"),
        ("Task.WhenAll([Task.Delay(1), 3]);", "CSXX2024"),
        ("Task.WhenAny([new Task<int>[1]]);", "CSXX2024"),
        ("Task.WhenAll(new[] {});", "CSXX1003"),
        (
            r#"System.IO.File.WriteAllLinesAsync("x", ["a", 1]);"#,
            "CSXX2003",
        ),
        (
            r#"System.IO.File.WriteAllTextAsync("x", ["a"]);"#,
            "CSXX1002",
        ),
        (
            r#"System.IO.File.WriteAllLinesAsync("x", [..new string[2]]);"#,
            "CSXX1002",
        ),
        ("Task[] xs = new Task<int>[1];", "CSXX2003"),
        ("Task<long> wider = Task.Run(() => 1);", "CSXX2003"),
        (
            "Task<int> narrow = await Task.WhenAny(Task.Delay(1));",
            "CSXX2003",
        ),
        (
            "var a = Task.WhenAll(Task.Delay(1), Task.Run(() => 1)).Result;",
            "CSXX2024",
        ),
        (
            "var a = Task.WhenAll(Task.Run(() => 1), Task.Run(() => 1L)).Result;",
            "CSXX2024",
        ),
        (
            "class C { static async Task<Task> Run() => await Task.WhenAny(Task.Delay(1)); }",
            "CSXX2024",
        ),
        (
            "var t = Task.Delay(1); Task.Run(() => Task.WhenAll(t));",
            "CSXX2027",
        ),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System.Threading.Tasks;\n{body}"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && err.contains(code) && !err.contains("panicked"),
            "{body}: {err}"
        );
    }
}
