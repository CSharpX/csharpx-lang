//! Nested contracts share one parse tree and retain partial results across GC polls.
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{profile:?}: {stderr}"
        );
        let collections = stderr
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        assert!(collections > 10, "{profile:?}: {stderr}");
    }
}

#[test]
fn nested_record_arrays_match_the_reference_fixture() {
    run_both(
        include_str!("compatibility/match/json_record_nested.csxx"),
        concat!(
            "Ada\n3\nTrue\n",
            r#"{"Rows":[{"Buyer":{"Name":"Ada"},"Lines":[{"Qty":2},{"Qty":3}],"Labels":["rush",null]},null],"Codes":[4,9]}"#,
            "\n2\n9\n",
            r#"{"Buyer":null,"Lines":null,"Labels":null}"#,
            "\ninvalid line\n",
        ),
    );
}

#[test]
fn generic_children_and_computed_records_survive_suspension() {
    run_both(
        r#"using System;
using System.Text.Json;
using System.Threading.Tasks;

var payload = new Envelope<Line<string>>(new Node<Line<string>>(new Line<string>("sku")), new [] { new Line<string>("copy") });
var wire = JsonSerializer.Serialize(payload);
Console.WriteLine(wire);
var copy = JsonSerializer.Deserialize<Envelope<Line<string>>>(wire);
await Task.Delay(1);
Console.WriteLine(copy.Item.ToString());
Console.WriteLine(copy.More[0].Value);
Console.WriteLine(copy.Mirror == payload.Item);
Console.WriteLine(copy.Revision);
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<Envelope<Line<string>>>("{}")));
Console.WriteLine(JsonSerializer.Deserialize<Box<int[]>>("{\"Item\":[1,2]}").Item[1]);

readonly record struct Envelope<T>(Node<T> Item, T[] More)
{
    public readonly int Revision;
    public Node<T> Mirror => Item;
}
record Node<T>(T Value);
readonly record struct Line<T>(T Value);
record Box<T>(T Item);
"#,
        concat!(
            r#"{"Item":{"Value":{"Value":"sku"}},"More":[{"Value":"copy"}],"Mirror":{"Value":{"Value":"sku"}}}"#,
            "\nNode { Value = Line { Value = sku } }\ncopy\nTrue\n0\n",
            r#"{"Item":null,"More":null,"Mirror":null}"#,
            "\n2\n",
        ),
    );
}

#[test]
fn recursive_contracts_obey_the_document_depth_limit_on_both_paths() {
    run_both(
        r#"using System;
using System.Text.Json;

Node root = null;
for (int i = 0; i < 64; i++) root = new Node(i, root);
var wire = JsonSerializer.Serialize(root);
var back = JsonSerializer.Deserialize<Node>(wire);
Console.WriteLine(back.Next.Next.Id);
try { JsonSerializer.Serialize(new Node(64, root)); }
catch (JsonException) { Console.WriteLine("object depth"); }
try { JsonSerializer.Serialize(new[] { root }); }
catch (JsonException) { Console.WriteLine("array depth"); }
try { JsonSerializer.Deserialize<Node[]>("[" + wire + "]"); }
catch (JsonException) { Console.WriteLine("read depth"); }
var children = new Tree[1];
var tree = new Tree(children);
children[0] = tree;
try { JsonSerializer.Serialize(tree); }
catch (JsonException) { Console.WriteLine("cycle"); }
Console.WriteLine(JsonSerializer.Serialize(back) == wire);

record Node(int Id, Node? Next);
record Tree(Tree[] Children);
"#,
        "61\nobject depth\narray depth\nread depth\ncycle\nTrue\n",
    );
}

#[test]
fn primitive_array_members_preserve_null_empty_and_duplicate_conversion_rules() {
    run_both(
        r#"using System;
using System.Text.Json;
var wire = "{\"Counts\":[0,-1],\"Totals\":[4294967296],\"Paid\":[true,false],\"Names\":[null,\"ok\"],\"Ratios\":[0.125]}";
var payload = JsonSerializer.Deserialize<Summary>(wire);
Console.WriteLine(JsonSerializer.Serialize(payload) == wire);
var empty = JsonSerializer.Deserialize<Summary>("{\"Names\":[],\"Counts\":null}");
Console.WriteLine(empty.Names.Length == 0 && empty.Counts == null);
var absent = JsonSerializer.Deserialize<Report>("{}");
Console.WriteLine(absent.Data.Paid == null && absent.Other == null);
Console.WriteLine(JsonSerializer.Serialize(absent));
string[] invalid = {
    "{\"Data\":null}",
    "{\"Data\":{\"Counts\":[null]}}",
    "{\"Data\":{\"Counts\":[2147483648]}}",
    "{\"Data\":{\"Totals\":[9223372036854775808]}}",
    "{\"Data\":{\"Names\":[true]}}",
    "{\"Data\":{\"Paid\":{}},\"Data\":{}}",
    "{\"Data\":{\"Ratios\":[1e999]}}",
    "{\"Other\":{\"Id\":true},\"Other\":null}",
    "{\"Other\":{\"Id\":false,\"\\u0049d\":2}}"
};
int errors = 0;
foreach (var body in invalid)
{
    try { JsonSerializer.Deserialize<Report>(body); }
    catch (JsonException) { errors++; }
}
Console.WriteLine(errors == invalid.Length);
payload.Ratios[0] = double.Parse("NaN");
try { JsonSerializer.SerializeToElement(payload); }
catch (JsonException) { Console.WriteLine("nonfinite"); }
Console.WriteLine(JsonSerializer.Deserialize<Report>("{\"Other\":{\"Id\":17}}").Other.Id);

record Report(Summary Data, Child? Other);
record Child(int Id);
record struct Summary(int[] Counts, long[] Totals, bool[] Paid, string?[] Names, double[] Ratios);
"#,
        concat!(
            "True\nTrue\nTrue\n",
            r#"{"Data":{"Counts":null,"Totals":null,"Paid":null,"Names":null,"Ratios":null},"Other":null}"#,
            "\nTrue\nnonfinite\n17\n",
        ),
    );
}

#[test]
fn unsupported_nested_contracts_are_rejected_at_the_call_site() {
    let dir = tempfile::tempdir().unwrap();
    for (target, declarations) in [
        (
            "Envelope",
            "record Envelope(Detail[] Items); record Detail(float Unit);",
        ),
        (
            "Envelope<Detail>[]",
            "record Envelope<T>(T Item); record struct Detail(uint[] Values);",
        ),
        (
            "Envelope",
            "record Envelope(Detail Item); record Detail(int Id) { public float Unit => 1.0f; }",
        ),
        (
            "Envelope",
            "record Envelope(Detail Item); record Detail(Envelope Back, byte Number);",
        ),
    ] {
        let source = format!(
            "using System.Text.Json;\nJsonSerializer.Deserialize<{target}>(\"null\");\n{declarations}"
        );
        fs::write(dir.path().join("Invalid.csxx"), &source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Invalid.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(
            message.contains("CSXX2023") && message.contains(target),
            "{message}"
        );
        assert!(
            message.contains("Detail.") && !message.contains("#read"),
            "{message}"
        );
    }
}

#[test]
fn open_nested_and_array_arguments_hide_validation_witnesses() {
    let dir = tempfile::tempdir().unwrap();
    for target in ["Envelope<Line<T>>", "Envelope<T[]>"] {
        let source = format!(
            r#"using System.Text.Json;
return;
record Envelope<T>(T Value);
record Line<T>(T Item);
static class Reader {{
    public static {target} Decode<T>(string json) => JsonSerializer.Deserialize<{target}>(json);
}}"#
        );
        fs::write(dir.path().join("Invalid.csxx"), &source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Invalid.csxx"])
            .output()
            .unwrap();
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{source}: {message}");
        assert!(
            message.contains("CSXX2023: Deserialize requires a concrete JSON type"),
            "{message}"
        );
        assert!(!message.contains("<<"), "{message}");
    }
}

#[test]
fn nested_writers_ignore_fields_and_never_dispatch_user_equality() {
    run_both(
        r#"using System;
using System.Text.Json;
var first = new Product();
var pack = new Pack(first, new Product[] { first, null });
var wire = JsonSerializer.Serialize(pack);
Console.WriteLine(wire);
var copy = JsonSerializer.Deserialize<Pack>(wire);
Console.WriteLine(copy.Item.Rank);
Console.WriteLine(copy.Rows[0].Id);
Console.WriteLine(JsonSerializer.SerializeToElement(copy).GetProperty("Rows")[1].ValueKind);
Console.WriteLine(new Header<int>(new Product[] { first }, new Box<int>[] { new Box<int>(3) }).ToString());

record Pack(Product Item, Product[] Rows);
record Box<T>(T Value);
record Header<T>(Product[] Rows, Box<T>[] Numbers);
sealed record Product(int Id)
{
    public int Rank = 7;
    public Product() : this(9) { Rank = 11; }
    public bool Equals(Product? other) { throw new InvalidOperationException("Equals called"); }
    public override int GetHashCode() => Id;
}
"#,
        concat!(
            r#"{"Item":{"Id":9},"Rows":[{"Id":9},null]}"#,
            "\n7\n9\nNull\nHeader { Rows = Product[], Numbers = Box`1[System.Int32][] }\n",
        ),
    );
}
