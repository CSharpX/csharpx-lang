//! Managed exceptions and by-reference storage must survive collections in
//! callees, catch handlers and finalizers at both optimization levels.
use std::{fs, process::Command};

fn run(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Unwind.csxx"), source).unwrap();
    for release in [false, true] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Unwind.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{error}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{error}");
        assert!(!error.contains("ignoring invalid debug info"), "{error}");
        let count = error
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections="))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(count >= 4, "{error}");
    }
}

const NESTED: &str = r#"using System;
try {
    Worker.Fail();
} catch (Failure e) {
    Worker.Collect();
    Console.WriteLine(e.Message);
} catch {
    Console.WriteLine("wrong catch");
}

var result = Worker.Make(41);
Console.WriteLine(result.Text);
Console.WriteLine(result.Values[0]);

class Failure : Exception {
    public Failure(string text) : base(text) {}
}
struct Result {
    public string Text;
    public int[] Values;
}
static class Worker {
    public static void Collect() {
        for (int j = 0; j < 4; j++) {
            var garbage = new int[128];
        }
    }
    public static void Fail() {
        try {
            try {
                throw new Failure("outer" + 42);
            } finally {
                Collect();
                try {
                    throw new Exception("inner" + 1);
                } catch (Exception nested) {
                    Collect();
                    Console.WriteLine(nested.Message);
                } finally {
                    Collect();
                }
            }
        } catch (Failure original) {
            original = new Failure("replacement");
            Collect();
            throw;
        } finally {
            Collect();
        }
    }
    public static Result Make(int n) {
        try {
            try {
                return new Result { Text = "saved" + n, Values = new int[] { n + 1 } };
            } finally {
                Collect();
                Console.Write("first ");
            }
        } finally {
            Collect();
            Console.Write("second ");
        }
    }
}
"#;

#[test]
fn nested_handlers_preserve_original_exceptions_and_return_values() {
    run(NESTED, "inner1\nouter42\nfirst second saved41\n42\n");
}

const REFERENCES: &str = r#"using System;
Worker.Create(out var payload);
Console.WriteLine(payload.Name);
Console.WriteLine(payload.Data[0]);
Worker.Forward(ref payload);
Console.WriteLine(payload.Name);
Worker.Output(out string text);
Console.WriteLine(text);
var owner = new Owner { Data = new string[] { "before" + 1 }, Name = "field" + 2 };
Worker.Borrow(ref owner.Data[0], Worker.DetachArray(owner));
var slot = new Owner[] { owner };
owner = null;
Worker.Borrow(ref slot[0].Name, Worker.DetachField(slot));

class Owner {
    public string[] Data;
    public string Name;
}
struct Payload {
    public string Name;
    public int[] Data;
}
static class Worker {
    public static void Collect() {
        for (int j = 0; j < 5; j++) {
            var waste = new int[32];
        }
    }
    public static void Create(out Payload value) {
        Collect();
        value = new Payload { Name = "new" + 1, Data = new int[] { 17 } };
        Collect();
    }
    public static void Forward(ref Payload value) {
        Replace(ref value);
        Collect();
    }
    public static void Replace(ref Payload value) {
        value.Name = "updated" + 2;
        Collect();
    }
    public static void Output(out string value) {
        Collect();
        value = "assigned" + 3;
        Collect();
    }
    public static int DetachArray(Owner owner) {
        owner.Data = null;
        Collect();
        return 3;
    }
    public static int DetachField(Owner[] array) {
        array[0] = null;
        Collect();
        return 4;
    }
    public static void Borrow(ref string text, int n) {
        try {
            text += n;
        } finally {
            Collect();
            Console.WriteLine(text);
        }
    }
}
"#;

#[test]
fn ref_and_out_keep_current_pointees_and_detached_owners_alive() {
    run(
        REFERENCES,
        "new1\n17\nupdated2\nassigned3\nbefore13\nfield24\n",
    );
}

const CALLS: &str = r#"using System;
try {
    var ignored = new Child();
    Console.WriteLine("unreachable");
} catch (Exception e) {
    Console.WriteLine(e.Message);
}
IRun work = new Task();
try {
    try {
        Console.WriteLine(work.Run());
    } finally {
        Parent.Collect();
        Console.WriteLine("cleaned");
    }
} catch (Exception e) {
    Console.WriteLine(e.Message);
}
try {
    try { throw new Exception("first"); }
    finally {
        Parent.Collect();
        throw new Exception("second" + 3);
    }
} catch (Exception e) { Console.WriteLine(e.Message); }

class Parent {
    public Parent() {
        try {
            throw new Exception("base" + 1);
        } finally {
            Collect();
        }
    }
    public static void Collect() {
        for (int j = 0; j < 4; j++) {
            var waste = new int[32];
        }
    }
}
class Child : Parent {}
interface IRun { int Run(); }
class Task : IRun {
    public int Run() {
        throw new Exception("method" + 2);
    }
}
"#;

#[test]
fn exceptions_cross_implicit_base_constructors_and_dispatchers() {
    run(CALLS, "base1\ncleaned\nmethod2\nsecond3\n");
}

const EXITS: &str = r#"using System;
Worker.Run();
Console.WriteLine("done");

static class Worker {
    public static void Collect() {
        for (int n = 0; n < 3; n++) {
            var unused = new int[4];
        }
    }

    public static void Run() {
        try {
            for (int i = 0; i < 4; i++) {
                try {
                    try {
                        if (i == 0) continue;
                        if (i == 1) throw new Exception("catch" + i);
                        if (i == 2) break;
                        Console.Write("unreachable");
                    } catch (Exception caught) {
                        Collect();
                        Console.Write(caught.Message);
                        continue;
                    } finally {
                        Collect();
                        Console.Write("A");
                    }
                } finally {
                    Collect();
                    Console.Write("B");
                }
            }
            Console.Write("return");
            return;
        } finally {
            Collect();
            Console.Write("C");
        }
    }
}
"#;

#[test]
fn loop_transfers_cross_only_the_finalizers_they_exit() {
    run(EXITS, "ABcatch1ABABreturnCdone\n");
}

#[test]
fn caught_implicit_faults_alone_require_a_loop_safepoint() {
    // No successful expression in the loop allocates. Omitting this poll
    // retains every exception and all the messages allocated by the parser.
    run(
        r#"using System;
Exception first = null;
int count = 0;
for (int i = 0; i < 512; i++) {
    try { Parser.Read(); }
    catch (FormatException error) {
        if (i == 0) first = error;
        count++;
    }
}
Console.WriteLine(first.Message);
Console.WriteLine(count);
static class Parser { public static int Read() => int.Parse("bad"); }
"#,
        "invalid integer\n512\n",
    );
}
