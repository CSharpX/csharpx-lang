//! Exercise the source library through the example's real ProjectReference.
use std::{fs, path::Path, process::Command};

fn run(program: &str, release: bool) -> String {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let library = Path::new("libraries/TorchSharp");
    let app = Path::new("examples/TorchMatmul");
    fs::create_dir_all(root.join(library)).unwrap();
    fs::create_dir_all(root.join(app)).unwrap();
    for file in fs::read_dir(library).unwrap() {
        let path = file.unwrap().path();
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("csxx" | "csxxproj")
        ) {
            fs::copy(&path, root.join(&path)).unwrap();
        }
    }
    let manifest = app.join("TorchMatmul.csxxproj");
    fs::copy(&manifest, root.join(&manifest)).unwrap();
    fs::write(root.join(app).join("Program.csxx"), program).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .arg("run")
        .arg(app)
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

#[test]
fn torchsharp_matmul_example_checks_1024_square_product() {
    let source = include_str!("../examples/TorchMatmul/Program.csxx");
    assert_eq!(run(source, true), "matmul: 1024 x 1024\n");
}

#[test]
fn item_checks_count_and_type_without_reinterpreting_storage() {
    let source = r#"
using System;
using static TorchSharp.torch;
var s = tensor(42.5f);
if (s.item<float>() != 42.5f) throw new Exception("wrong scalar");
int errors = 0;
try { s.item<int>(); } catch (ArgumentException) { errors++; }
try { ones(2).item<float>(); } catch (ArgumentException) { errors++; }
try { ones(0).item<float>(); } catch (ArgumentException) { errors++; }
if (Counter.Read<int>() != 0 || Counter.Read<float>() != 2.0f || Counter.Calls != 2)
    throw new Exception("subject evaluated more than once or wrong capture");
Console.WriteLine(errors);
class Counter {
    public static int Calls = 0;
    static float Next() { Calls++; return 2.0f; }
    public static T Read<T>() where T : struct {
        if (Next() is T value) return value;
        return default(T);
    }
}
"#;
    for release in [false, true] {
        assert_eq!(run(source, release), "3\n");
    }
}

#[test]
fn seeded_normal_draws_replay_and_advance() {
    let source = r#"
using System;
using TorchSharp;
using static TorchSharp.torch;

manual_seed(42);
Tensor first = randn(257, 129);
var next = randn_like(first);
manual_seed(42);
var replay = randn(257, 129);
if (first.numel() != 33153 || first.size(-1) != 129) throw new Exception("shape");
if (first.values[0] == next.values[0]) throw new Exception("RNG did not advance");
for (int i = 0; i < first.values.Length; i++)
    if (first.values[i] != replay.values[i]) throw new Exception("reseed");
double m = mean(first).item();
double second = mean(mul(first, first)).item();
if (!(Math.Abs(m) < 0.05 && Math.Abs(second - 1.0) < 0.05))
    throw new Exception("normal sample moments");
Console.WriteLine("ok");
"#;
    assert_eq!(run(source, false), "ok\n");
}

#[test]
fn matrix_edges_broadcasting_reductions_and_shape_errors() {
    let source = r#"
using System;
using TorchSharp;
using static TorchSharp.torch;

// One complete 4 x 8 SIMD tile with both row and column tails.
var left = zeros(5, 3);
var right = zeros(3, 11);
for (int i = 0; i < left.values.Length; i++) left.values[i] = i - 4;
for (int i = 0; i < right.values.Length; i++) right.values[i] = i % 7;
var product = mm(left, right);
if (product.size(0) != 5 || product.size(1) != 11) throw new Exception("mm shape");
for (int i = 0; i < 5; i++)
    for (int j = 0; j < 11; j++) {
        float expected = 0.0f;
        for (int k = 0; k < 3; k++) expected += left.GetValue(i, k) * right.GetValue(k, j);
        if (product.GetValue(i, j) != expected) throw new Exception("mm value");
    }

var matrix = tensor(new float[] { 1, 2, 3, 4, 5, 6 }).reshape(2, -1);
var vector = tensor(new float[] { 7, 8, 9 });
if (matrix.mv(vector).GetValue(1) != 122 || matmul(vector, matrix.t()).GetValue(0) != 50)
    throw new Exception("matrix and vector");
var scalar = dot(vector, vector);
if (scalar.dim() != 0 || scalar.item() != 194) throw new Exception("dot");
if (scalar.transpose(0, -1).mean(-1).item() != 194) throw new Exception("scalar axis");
var output = matrix.add(vector, 2.0f).mul(3.0f).div(6.0f).sub(10.0f).relu();
if (output.GetValue(1, 2) != 2 || output.GetValue(0, 0) != 0) throw new Exception("broadcast");
if (matrix.sum(-1, true).GetValue(0, 0) != 6 || matrix.mean(0).GetValue(2) != 4.5f)
    throw new Exception("axis reductions");
var empty = matmul(zeros(2, 0), zeros(0, 3));
if (empty.numel() != 6 || empty.sum().item() != 0) throw new Exception("empty contraction");

int errors = 0;
try { mm(matrix, matrix); } catch (ArgumentException) { errors++; }
try { add(matrix, ones(2)); } catch (ArgumentException) { errors++; }
try { matrix.reshape(-1, -1); } catch (ArgumentException) { errors++; }
try { zeros(0, -1); } catch (ArgumentOutOfRangeException) { errors++; }
try { ones(65536, 65536); } catch (ArgumentOutOfRangeException) { errors++; }
Console.WriteLine(errors);
"#;
    for release in [false, true] {
        assert_eq!(run(source, release), "5\n");
    }
}

#[test]
fn matmul_broadcasts_leading_axes_and_bmm_requires_matching_batches() {
    let source = r#"
using System;
using static TorchSharp.torch;

// [2, 1, 5, 3] @ [3, 3, 9] -> [2, 3, 5, 9]. Different leading
// ranks test both implicit padding and repetition of an explicit singleton.
var a = zeros(2, 1, 5, 3);
var b = zeros(3, 3, 9);
for (int i = 0; i < a.values.Length; i++) a.values[i] = i;
for (int i = 0; i < b.values.Length; i++) b.values[i] = i - 20;
var c = matmul(a, b);
if (c.dim() != 4 || c.size(0) != 2 || c.size(1) != 3 || c.size(2) != 5 || c.size(3) != 9)
    throw new Exception("broadcast batch shape");
for (int i = 0; i < 2; i++)
    for (int j = 0; j < 3; j++)
        for (int row = 0; row < 5; row++)
            for (int col = 0; col < 9; col++) {
                float expected = 0.0f;
                for (int k = 0; k < 3; k++)
                    expected += a.GetValue(i, 0, row, k) * b.GetValue(j, k, col);
                if (c.GetValue(i, j, row, col) != expected) throw new Exception("batch offset");
            }

var v = tensor(new float[] { 1, 0, 0 });
var av = a.matmul(v);
var vb = matmul(v, b);
if (av.dim() != 3 || av.GetValue(1, 0, 4) != 27 || vb.dim() != 2 || vb.GetValue(2, 8) != 42)
    throw new Exception("vector promotion");
var paired = a.reshape(2, 5, 3).bmm(ones(2, 3, 1));
if (paired.GetValue(1, 4, 0) != 84) throw new Exception("bmm");
var zero = matmul(ones(2, 4, 0), zeros(1, 0, 6));
if (zero.numel() != 48 || zero.sum().item() != 0) throw new Exception("zero contraction");
var empty = matmul(zeros(0, 4, 3), ones(1, 3, 6));
if (empty.numel() != 0 || empty.size(-1) != 6) throw new Exception("zero batch");

int errors = 0;
try { bmm(ones(1, 2, 3), b); } catch (ArgumentException) { errors++; }
try { bmm(ones(2, 3), b); } catch (ArgumentException) { errors++; }
try { matmul(ones(2, 2, 3), b); } catch (ArgumentException) { errors++; }
try { matmul(tensor(1.0f), b); } catch (ArgumentException) { errors++; }
Console.WriteLine(errors);
"#;
    assert_eq!(run(source, true), "4\n");
}
