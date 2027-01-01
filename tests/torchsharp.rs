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
fn torchsharp_packed_mla_and_chunked_suffix() {
    assert_eq!(
        run(include_str!("../examples/TorchMla/Program.csxx"), true),
        "MLA passed, 32 tokens, 3 chunks, 6400 cache bytes\n"
    );
}

#[test]
fn torchsharp_expert_packing_and_fused_output() {
    assert_eq!(
        run(include_str!("../examples/TorchExperts/Program.csxx"), true),
        "MoE experts passed, 256 assignments, 32 experts, 64x128x64\n"
    );
}

#[test]
fn torchsharp_fused_expert_routing() {
    assert_eq!(
        run(include_str!("../examples/TorchRouting/Program.csxx"), true),
        "MoE routing passed, 32 rows, 32 and 256 experts, top 8\n"
    );
}

#[test]
fn four_step_transformer_with_rotary_gqa_and_gated_mlp() {
    assert_eq!(
        run(
            include_str!("../examples/TorchTransformer/Program.csxx"),
            true
        ),
        "GQA decoder, 4 steps, final token 39\n"
    );
}

#[test]
fn torchsharp_matmul_example_checks_1024_square_product() {
    let source = include_str!("../examples/TorchMatmul/Program.csxx");
    assert_eq!(run(source, true), "matmul: 1024 x 1024\n");
}

#[test]
fn tensor_matches_the_qualified_torchsharp_name() {
    let source = r#"
using TorchSharp;
using static TorchSharp.torch;
torch.Tensor x = ones(2, 3);
Tensor y = matmul(x, x.t());
TorchSharp.torch.Tensor z = y + x[0,0];
System.Console.WriteLine(z.sum().item<float>());
"#;
    assert_eq!(run(source, false), "16\n");
}

#[test]
fn device_descriptors_and_host_factory_placement() {
    assert_eq!(
        run(
            r#"
using System;
using TorchSharp;
using static TorchSharp.torch;
Device d = new torch.Device("CUDA:3");
if (d.type != DeviceType.CUDA || d.index != 3 || d.ToString() != "cuda:3" ||
    device(4).index != 4 || device(DeviceType.CPU).index != -1 ||
    device("cuda",2).index != 2 || CPU.ToString() != "cpu" || CUDA.ToString() != "cuda")
    throw new Exception("Descriptor");
if (torch.cuda.is_available() || torch.cuda.device_count() != 0 || torch.cuda.is_cudnn_available())
    throw new Exception("Native host device availability");
var data = tensor(new float[] { 1, 2, 4 }, device:CPU, requires_grad:true);
var moved = data.to("cpu", copy:true);
if (!object.ReferenceEquals(data.cpu(), data) || object.ReferenceEquals(moved, data) || moved.device_index != -1 || moved.is_cuda ||
    moved.device.type != DeviceType.CPU || !data.is_leaf || moved.is_leaf)
    throw new Exception("CPU copy");
moved.square().sum().backward();
if (data.grad.sum().item() != 14.0f) throw new Exception("Transfer gradient");
int errors = 0;
try { device("cuda:-2"); } catch (ArgumentException) { errors++; }
try { device("cuda:1:3"); } catch (ArgumentException) { errors++; }
try { device("bad"); } catch (ArgumentException) { errors++; }
try { data.cuda(); } catch (InvalidOperationException) { errors++; }
try { randn(4, 5, device:CUDA); } catch (InvalidOperationException) { errors++; }
Console.WriteLine(errors);
"#,
            false
        ),
        "5\n"
    );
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

#[test]
fn backward_counts_repeated_edges_and_rejects_invalid_graphs() {
    let source = r#"
using TorchSharp;
using static TorchSharp.torch;
using System;
var x = tensor(new float[] {1,2,3,4}, 2, 2).requires_grad_();
var bias = tensor(new float[] {0.5f,-2.0f}, requires_grad:true);
var a = matmul(x,x).add(bias);
var loss = a.square().mean();
if (a.is_leaf || !x.is_leaf || loss.item<float>() != 190.125f) throw new Exception("forward");
a.retain_grad();
loss.backward(retain_graph:true);
if (x.grad.GetValue(0,0) != 38.75f || x.grad.GetValue(0,1) != 61.25f ||
    x.grad.GetValue(1,0) != 66.25f || x.grad.GetValue(1,1) != 111.25f ||
    bias.grad.GetValue(0) != 11.5f || bias.grad.GetValue(1) != 14.0f ||
    a.grad.GetValue(0,0) != 3.75f) throw new Exception("graph");
loss.backward();
if (x.grad.GetValue(0,0) != 77.5f || x.grad.requires_grad) throw new Exception("accumulate");
int errors = 0;
try { loss.backward(); } catch (InvalidOperationException) { errors++; }
try { x.backward(); } catch (ArgumentException) { errors++; }
try { x.backward(ones(1)); } catch (ArgumentException) { errors++; }
try { x.detach().sum().backward(); } catch (InvalidOperationException) { errors++; }
try { x.sum().backward(inputs:new Tensor[0]); } catch (ArgumentException) { errors++; }
x.zero_grad();
x.square().sum().backward(create_graph:true);
if (!x.grad.requires_grad) throw new Exception("differentiable backward");
var h = autograd.grad(new Tensor[] {x.grad.sum()}, new Tensor[] {x})[0];
if (h.sum().item() != 8.0f) throw new Exception("second derivative");
x.zero_grad(false);
if (x.grad.sum().item() != 0.0f) throw new Exception("zero_grad");
var stale = x.square().sum();
x.detach().view(4).SetValue(3.0f, 0);
try { stale.backward(); } catch (InvalidOperationException) { errors++; }
x.zero_grad();
if (x.grad is not null) throw new Exception("zero_grad null");
var g = tensor(new float[] {1,2,3,4}, 2, 2);
x.backward(g);
g.SetValue(42.0f, 0, 0);
if (x.grad.GetValue(0,0) != 1.0f) throw new Exception("aliased upstream");
Console.WriteLine(errors);
"#;
    assert_eq!(run(source, true), "6\n");
}

#[test]
fn modules_losses_optimizers_and_shared_parameters() {
    let source = r#"
using System;
using TorchSharp;
using static TorchSharp.torch;
using static TorchSharp.torch.nn;

manual_seed(42);
var layer = Linear(2, 2);
var model = nn.Sequential(layer, torch.nn.ReLU(), layer, Dropout(1.0));
if (model.parameters().Length != 2) throw new Exception("parameter sharing");
var input = randn(3,2,requires_grad:true);
if (model.call(input).sum().item() != 0.0f) throw new Exception("dropout");
model.eval();
if (model.training || layer.training) throw new Exception("eval");
var mse = MSELoss().forward(model.forward(input), zeros(3,2));
mse.backward();
if (input.grad is null || layer.weight.grad is null) throw new Exception("module grad");
model.zero_grad();
if (layer.weight.grad is not null) throw new Exception("reset");
var logits = tensor(new float[] {1,-2,3,5,0,-10},2,3).requires_grad_();
var labels = tensor(new float[] {2,0});
var ce = nn.CrossEntropyLoss(label_smoothing:0.1).forward(logits,labels);
ce.backward();
if (Math.Abs(ce.item() - 0.51978052) > 0.000001 ||
    Math.Abs(logits.grad.GetValue(1,0) - 0.02998674) > 0.000001)
    throw new Exception("cross_entropy");
var p = tensor(1.0f, requires_grad:true);
var q = tensor(1.0f, requires_grad:true);
var adam = optim.AdamW(new Tensor[] {p,q},lr:0.1, weight_decay:0.2);
p.grad = tensor(2.0f);
adam.step();
if (Math.Abs(p.item() - 0.88f) > 0.000001 || q.item() != 1.0f) throw new Exception("AdamW");
adam.zero_grad();
q.grad = tensor(2.0f);
adam.step();
if (Math.Abs(q.item() - 0.88f) > 0.000001) throw new Exception("per-parameter step");
int errors = 0;
try { optim.SGD(new Tensor[] {q},0.1,nesterov:true); } catch (ArgumentException) { errors++; }
try { optim.Adam(new Tensor[] {q,q}); } catch (ArgumentException) { errors++; }
try { optim.Adam(new Tensor[] {q.mul(2.0f)}); } catch (ArgumentException) { errors++; }
try { nn.functional.cross_entropy(logits, tensor(new float[] {0,-2})); } catch (ArgumentException) { errors++; }
Console.WriteLine(errors);
"#;
    assert_eq!(run(source, true), "4\n");
}

#[test]
fn linear_regression_converges() {
    assert_eq!(
        run(include_str!("../examples/TorchTrain/Program.csxx"), true),
        "SGD: 24 steps, y = 2x - 1\n"
    );
}

#[test]
fn arithmetic_syntax_preserves_broadcast_and_autograd() {
    let source = r#"
using System;
using static TorchSharp.torch;
var x = tensor(new float[] { 1, 2, 3, 4 }, 2, 2).requires_grad_();
var w = tensor(new float[] { 2, 3 }).requires_grad_();
var z = 2 * x * w + 1.5;
z -= x;
var loss = (z / 2.0f).sum();
loss.backward();
if (x.grad.GetValue(0,0) != 1.5f || x.grad.GetValue(1,1) != 2.5f ||
    w.grad.GetValue(0) != 4 || w.grad.GetValue(1) != 6) throw new Exception("Operator gradient");
var y = -(2 - x) + 12.0 / w;
if (y.GetValue(0,0) != 5.0f || y.GetValue(1,1) != 6.0f) throw new Exception("Reverse scalar");
Console.WriteLine(loss.item<float>());
"#;
    assert_eq!(run(source, true), "24\n");
}

#[test]
fn strided_views_share_storage_and_scatter_overlapping_gradients() {
    let source = r#"
using System;
using TorchSharp;
using static TorchSharp.torch;
var x = tensor(new float[] {0,1,2,3,4,5,6,7,8,9,10,11}, 3,4);
var y = x.t().slice(0,1,4,2);
if (y.is_contiguous() || y.storage_offset() != 1 || y.stride(0) != 2 || y.stride(-1) != 4)
    throw new Exception("layout");
var copied = y.reshape(6);
y[-1] = tensor(23.0f);
y[0,1] += 4;
if (x.GetValue(1,1) != 9 || x[2,-1].item<float>() != 23 || copied[3].item() != 3)
    throw new Exception("shared storage");
var packed = y.contiguous();
if (!packed.is_contiguous() || packed[1,2].item<float>() != 23)
    throw new Exception("packed");
var z = x.reshape(3,2,2).permute(1,0,2).unsqueeze(1).squeeze(1);
z[1,2,0] = tensor(-4.0f);
if (x[2,2].item() != -4 || z[-1,-1].storage_offset() != 10)
    throw new Exception("permutation");
var a = ones(2,3,true);
var loss = a[1].sum() + a[1,0] + a.slice(1,0,3,2).sum() + a[0].expand(2,-1).sum();
loss.backward();
if (a.grad[0,0].item() != 3 || a.grad[1,0].item() != 3 ||
    a.grad[1,2].item() != 2 || a.grad[0,1].item() != 2) throw new Exception("scatter");
var bad = a.t().square().sum();
a.detach()[1].fill_(2);
int errors = 0;
try { bad.backward(); } catch (InvalidOperationException) { errors++; }
try { y.view(6); } catch (ArgumentException) { errors++; }
try { y.select(0,-3); } catch (ArgumentOutOfRangeException) { errors++; }
try { x.permute(0,0); } catch (ArgumentException) { errors++; }
try { x[0].expand(2,-1).copy_(ones(2,4)); } catch (InvalidOperationException) { errors++; }
try { x[0] = ones(5); } catch (ArgumentException) { errors++; }
try { x.slice(0,1,2,0); } catch (ArgumentOutOfRangeException) { errors++; }
try { a[0] = ones(3); } catch (InvalidOperationException) { errors++; }
var empty = zeros(2,0,3,true);
empty[1].sum().backward();
if (empty.grad.numel() != 0 || empty.grad.size(2) != 3) throw new Exception("empty grad");
var w = ones(2,3).t().requires_grad_();
w.sum().backward();
optim.SGD(new Tensor[] { w }, 0.5).step();
if (w[2,1].item() != 0.5f) throw new Exception("strided optimizer");
Console.WriteLine(errors);
"#;
    assert_eq!(run(source, true), "8\n");
}

#[test]
fn split_views_join_edges_and_zero_coefficient_products() {
    let source = r#"
using System;
using TorchSharp;
using static TorchSharp.torch;
var x = arange(6,dtype:float32).reshape(2,3);
var view = x.chunk(2,-1)[1];
view[0] = tensor(-7.0f);
if (x[0,2].item() != -7 || x.chunk(9,1).Length != 3 || x.tensor_split(9,1).Length != 9)
    throw new Exception("split sizes or alias");
var copy = x.repeat(1,1);
copy.zero_();
if (x[0,2].item() != -7) throw new Exception("repeat alias");
var a = ones(2,3,true);
var e = zeros(0,true);
var items = new Tensor[] { a, e, zeros(2,1), a };
var j = cat(items,1);
items[0] = null;
j.sum().backward();
if (a.grad.sum().item() != 12 || e.grad.numel() != 0 || j.size(1) != 7)
    throw new Exception("join edges");
var bias = full(3,float.NaN).requires_grad_();
var result = addmm(bias,ones(4,2),ones(2,3),beta:0.0f,alpha:2.0f);
result.sum().backward();
if (result.sum().item() != 48 || bias.grad.sum().item() != 0) throw new Exception("zero beta");
if (linspace(1,7,1).item() != 1 || logspace(1,3,3,@base:2)[2].item() != 8)
    throw new Exception("range");
int errors = 0;
try { arange(1,5,-1); } catch (ArgumentException) { errors++; }
try { arange(0,1,step:0); } catch (ArgumentException) { errors++; }
try { cat(new Tensor[] { zeros(3), zeros(1,3) }); } catch (ArgumentException) { errors++; }
try { stack(new Tensor[] { zeros(3), zeros(4) }); } catch (ArgumentException) { errors++; }
try { x.split(new long[] { 1, 0 },0); } catch (ArgumentException) { errors++; }
try { x.repeat(2); } catch (ArgumentException) { errors++; }
try { addmm(zeros(3,2,3),ones(2,3),ones(3,3)); } catch (ArgumentException) { errors++; }
Console.WriteLine(errors);
"#;
    assert_eq!(run(source, true), "7\n");
}

#[test]
fn gradient_mode_preserves_views_restores_exceptions_and_isolates_workers() {
    let source = r#"
using System;
using System.Threading.Tasks;
using TorchSharp;
using static TorchSharp.torch;
var x = ones(2,3,true);
var old = x.square().sum();
if (!is_grad_enabled()) throw new Exception("initial");
try {
    using (no_grad()) {
        if (is_grad_enabled() || (x + x).requires_grad || x.clone().requires_grad ||
            cat(new Tensor[] {x,x}).requires_grad || !ones(2,true).requires_grad)
            throw new Exception("disabled");
        var v = x.t();
        if (!v.requires_grad || !v.is_leaf) throw new Exception("view");
        v[1].fill_(4);
        x[0].copy_(zeros(3));
        using (enable_grad()) {
            if (!is_grad_enabled() || !x.square().requires_grad) throw new Exception("inner");
            using (set_grad_enabled(false)) {
                if (is_grad_enabled()) throw new Exception("inner disabled");
            }
        }
        if (is_grad_enabled()) throw new Exception("inner cleanup");
        if (await Task.Run(() => Worker.Check()) != 6) throw new Exception("thread isolation");
        throw new ArgumentException("unwind");
    }
} catch (ArgumentException) {}
if (!is_grad_enabled() || x.sum().item() != 6) throw new Exception("restore");
int errors = 0;
try { old.backward(); } catch (InvalidOperationException) { errors++; }
var outerScope = no_grad();
var innerScope = enable_grad();
try { outerScope.Dispose(); } catch (InvalidOperationException) { errors++; }
innerScope.Dispose();
outerScope.Dispose();
outerScope.Dispose();
if (!is_grad_enabled()) throw new Exception("dispose");
Console.WriteLine(errors);
static class Worker {
    public static int Check() {
        var a = ones(3,true);
        a.square().sum().backward();
        return (int)a.grad.sum().item();
    }
}
"#;
    assert_eq!(run(source, true), "2\n");
}

#[test]
fn attention_handles_masked_rows_shared_heads_and_invalid_shapes() {
    let source = r#"
using System;
using TorchSharp;
using static TorchSharp.torch;
using static TorchSharp.torch.nn.functional;
var q = ones(1,4,2,3,true);
var k = ones(1,2,3,3,true);
var v = arange(12,dtype:float32).reshape(1,2,3,2).requires_grad_();
var mask = zeros(2,3);
mask[1].fill_(float.NegativeInfinity);
var a = scaled_dot_product_attention(q,k,v,mask,enable_gqa:true);
if (a[0,0,0,0].item() != 2 || a[0,3,0,1].item() != 9 || a.select(2,1).sum().item() != 0)
    throw new Exception("GQA or mask");
a.sum().backward();
if (Math.Abs(v.grad.sum().item() - 8) > 0.0001 || !float.IsFinite(k.grad.sum().item()))
    throw new Exception("mask gradient");
var causal = scaled_dot_product_attention(q,k,v,is_casual:true,enable_gqa:true);
if (causal[0,0,1,0].item() != 1 || causal[0,2,0,1].item() != 7) throw new Exception("causal mask");
if (nn.LayerNorm(3,elementwise_affine:false).parameters().Length != 0 ||
    nn.LayerNorm(3,bias:false).parameters().Length != 1 || nn.RMSNorm(3).parameters().Length != 1)
    throw new Exception("normalization parameters");
int errors = 0;
try { layer_norm(q,new long[] {2,2}); } catch (ArgumentException) { errors++; }
try { rms_norm(q,new long[0]); } catch (ArgumentException) { errors++; }
try { scaled_dot_product_attention(q,k,v,mask,is_causal:true); } catch (ArgumentException) { errors++; }
try { scaled_dot_product_attention(ones(1,3,2,3),k,v,enable_gqa:true); } catch (ArgumentException) { errors++; }
try { scaled_dot_product_attention(ones(2,3),ones(4,3),ones(5,2)); } catch (ArgumentException) { errors++; }
Console.WriteLine(errors);
"#;
    assert_eq!(run(source, true), "5\n");
}

#[test]
fn dtype_promotion_sharing_strided_writes_and_gradients() {
    let source = r#"using System;
using CSharpX;
using TorchSharp;
using static TorchSharp.torch;
var source = new Half[] { (Half)1.0f, (Half)2.0f, (Half)3.0f, (Half)4.0f };
var x = from_array(source).view(2, 2);
var copy = tensor(source, new long[] { 2, 2 });
x.T[1,0] = tensor(7.0f);
if ((float)source[1] != 7 || copy.GetValue(0,1) != 2 || x.dtype != float16 || x.nbytes != 8)
    throw new Exception("Typed storage alias.");
x.mT.narrow(0, 0, 1).fill_(1.00146484375f);
if (x.ReadCpuFloat16(2) != 1.001953125f || x.ReadCpuFloat16(1) != 7.0f)
    throw new Exception("Strided write with ties to even.");
var bf = x.bfloat16();
var chain = bf.t().contiguous().half().@float();
if (bf.dtype != bfloat16 || chain.dtype != float32 || chain[1,0].item<float>() != 7)
    throw new Exception("Casts and views.");
var words = new BFloat16[] { BitConverter.UInt16BitsToBFloat16(0x7f81), (BFloat16)(-0.0f) };
var raw = tensor(words).clone();
if (BitConverter.BFloat16ToUInt16Bits(raw[0].item<BFloat16>()) != 0x7f81 ||
    BitConverter.BFloat16ToUInt16Bits(raw[1].item<BFloat16>()) != 0x8000)
    throw new Exception("Copy changed raw bits.");
var mixed = x + bf;
if (mixed.dtype != float32 || (2.0f * bf).dtype != bfloat16 ||
    ones_like(x).dtype != float16 || zeros_like(bf, dtype: float32).dtype != float32 ||
    x.to(bf).dtype != bfloat16 || x.type_as(bf).dtype != bfloat16)
    throw new Exception("Promotion.");
var z = ones(2, 3, 4, dtype: half, device: CPU, requires_grad: true);
z.mT.select(1,1).@float().square().sum().backward();
if (!z.is_leaf || z.grad.dtype != float16 || z.grad.sum().item() != 12 || z.grad[1,1,1].item() != 2)
    throw new Exception("Cast gradient.");
if (zeros(2,0).dim() != 2 || ones(2,1,0).dim() != 3 || randn(2,1,1,0).dim() != 4 ||
    full(new long[] { 2, 2 }, 3.0f, dtype: float16).sum().item() != 12 ||
    randn(new long[] { 0 }, dtype: bfloat16).nbytes != 0)
    throw new Exception("Factory overloads.");
int errors = 0;
try { x[0,0].item<float>(); } catch (ArgumentException) { errors++; }
try { x.matmul(bf); } catch (ArgumentException) { errors++; }
try { zeros(2, dtype: qint32); } catch (ArgumentException) { errors++; }
try { bf.ReadCpuBFloat16(-1); } catch (ArgumentOutOfRangeException) { errors++; }
try { z.grad = zeros(z.shape); } catch (ArgumentException) { errors++; }
Console.WriteLine(errors);
"#;
    for release in [false, true] {
        assert_eq!(run(source, release), "5\n");
    }
}

#[test]
fn integer_boolean_and_double_tensors_preserve_exact_values() {
    for release in [false, true] {
        assert_eq!(
            run(include_str!("gpu/TorchNumeric.csxx"), release),
            "Typed tensors passed\n"
        );
    }
}

#[test]
fn boolean_comparisons_where_and_saved_mask_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchMasks.csxx"), true),
        "Tensor comparisons passed\n"
    );
}

#[test]
fn index_selection_validates_maps_and_accumulates_repeated_rows() {
    assert_eq!(
        run(include_str!("gpu/TorchIndex.csxx"), true),
        "Tensor indexing passed\n"
    );
}

#[test]
fn embedding_padding_frequency_pretrained_maxnorm_and_half_parameters() {
    assert_eq!(
        run(include_str!("gpu/TorchEmbedding.csxx"), true),
        "Embedding passed\n"
    );
}

#[test]
fn compiled_module_registration_and_shared_training() {
    assert_eq!(
        run(include_str!("gpu/TorchModule.csxx"), true),
        "Custom module passed\n"
    );
}

#[test]
fn fused_gate_updates_both_projection_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchGates.csxx"), true),
        "SwiGLU passed\n"
    );
}

#[test]
fn first_extreme_index_and_nan_order() {
    assert_eq!(
        run(include_str!("gpu/TorchExtrema.csxx"), true),
        "Greedy selection passed\n"
    );
}

#[test]
fn rotary_tables_and_cache_append_on_one_stream() {
    assert_eq!(
        run(include_str!("gpu/TorchKV.csxx"), true),
        "Rotary and KV cache passed\n"
    );
}

#[test]
fn checkpoint_preflight_identity_and_raw_tensor_io() {
    assert_eq!(
        run(include_str!("gpu/TorchCheckpoint.csxx"), true),
        "TorchSharp binary checkpoints passed\n"
    );
}

#[test]
fn generic_module_moves_preserve_weights_buffers_and_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchModulePlacement.csxx"), true),
        "Module placement passed\n"
    );
}

#[test]
fn reverse_graph_pruning_repeated_roots_and_higher_derivatives() {
    assert_eq!(
        run(include_str!("gpu/TorchReverse.csxx"), true),
        "Reverse graph passed\n"
    );
}

#[test]
fn tensor_extensions_keep_aliases_and_scalar_dtypes() {
    assert_eq!(
        run(include_str!("gpu/TorchExtensions.csxx"), true),
        "Tensor extensions passed\n"
    );
}

#[test]
fn multiple_axes_use_one_reduction_and_keep_zero_as_a_dimension() {
    assert_eq!(
        run(include_str!("gpu/TorchAxes.csxx"), true),
        "Axis reduction and dtype checks passed\n"
    );
}

#[test]
fn extrema_pair_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchMinMax.csxx"), true),
        "Extrema, indices and tie gradients passed\n"
    );
}

#[test]
fn cumulative_scans_and_truth() {
    assert_eq!(
        run(include_str!("gpu/TorchScans.csxx"), true),
        "Cumulative scans and truth reductions passed\n"
    );
}

#[test]
fn single_dispatch_gate_up_and_silu() {
    assert_eq!(
        run(include_str!("gpu/TorchProjection.csxx"), true),
        "Fused gate and up projection passed\n"
    );
}

#[test]
fn torchsharp_using_aliases() {
    assert_eq!(
        run(include_str!("gpu/TorchAliases.csxx"), true),
        "TorchSharp aliases passed\n"
    );
}

#[test]
fn torchsharp_order_statistics() {
    assert_eq!(
        run(include_str!("gpu/TorchRanking.csxx"), true),
        "Tensor ranking passed\n"
    );
}

#[test]
fn dispose_scopes_track_identities_promotion_faults_and_workers() {
    assert_eq!(
        run(include_str!("gpu/TorchScope.csxx"), true),
        "TorchSharp dispose scopes passed\n"
    );
}

#[test]
fn joint_variance_standard_deviation_and_higher_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchMoments.csxx"), true),
        "TorchSharp moments passed\n"
    );
}

#[test]
fn scatter_index_updates_and_repeated_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchScatter.csxx"), true),
        "TorchSharp scatter passed\n"
    );
}

#[test]
fn axis_joins_preserve_strided_integer_values() {
    assert_eq!(
        run(include_str!("gpu/TorchJoins.csxx"), true),
        "Axis joins and pitched copies passed\n"
    );
}

#[test]
fn gaussian_functions_in_place_views_and_saved_versions() {
    assert_eq!(
        run(include_str!("gpu/TorchGelu.csxx"), true),
        "GELU and resident updates passed\n"
    );
}

#[test]
fn distance_norm_gradient_ties_empty_domains_and_modes() {
    assert_eq!(
        run(include_str!("gpu/TorchDistance.csxx"), true),
        "Distance gradients and validation passed\n"
    );
}

#[test]
fn convolution_modules_transpose_and_folding() {
    assert_eq!(
        run(include_str!("gpu/TorchConv.csxx"), true),
        "Convolution layers and window validation passed\n"
    );
}

#[test]
fn packed_int8_gradients_rounding_and_storage() {
    assert_eq!(
        run(include_str!("gpu/TorchPacked.csxx"), true),
        "INT8 storage, rounding and versions passed\n"
    );
}

#[test]
fn affine_quantization_preserves_storage_axes_and_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchQuantized.csxx"), true),
        "Affine quantization, channels and gradients passed\n"
    );
}

#[test]
fn generator_state_and_named_views() {
    assert_eq!(
        run(include_str!("gpu/TorchGenerator.csxx"), true),
        "Generator and named views passed\n"
    );
}

#[test]
fn default_generator_has_atomic_draw_blocks_across_workers() {
    let source = r#"
using System;
using System.Threading.Tasks;
using TorchSharp;
using static TorchSharp.torch;
manual_seed(1234);
int first = Worker.Draw();
int second = Worker.Draw();
var after = get_rng_state();
manual_seed(1234);
var a = Task.Run(() => Worker.Draw());
var b = Task.Run(() => Worker.Draw());
int u = await a;
int v = await b;
if (first == second || !((first == u && second == v) || (first == v && second == u)))
    throw new Exception("overlapping draws");
if (!after.allclose(get_rng_state(), 0, 0)) throw new Exception("worker cursor");
Console.WriteLine("ok");
public static class Worker
{
    public static int Draw()
    {
        using var x = rand(4097);
        return BitConverter.SingleToInt32Bits(x.values[4096]);
    }
}
"#;
    assert_eq!(run(source, true), "ok\n");
}

#[test]
fn draft_verification_nucleus_boundaries() {
    assert_eq!(
        run(include_str!("gpu/TorchSampling.csxx"), true),
        "Draft and nucleus boundaries passed\n"
    );
}

#[test]
fn shape_conversions_and_unflatten() {
    assert_eq!(
        run(include_str!("gpu/TorchSize.csxx"), true),
        "Size and unflatten passed\n"
    );
}

#[test]
fn distribution_sampling_and_state_replay() {
    assert_eq!(
        run(include_str!("gpu/TorchDistributions.csxx"), true),
        "Distribution sampling and state replay passed\n"
    );
}

#[test]
fn torchsharp_initializers_scalars_and_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchInit.csxx"), true),
        "Initialization, scalar precision and gradients passed\n"
    );
}

#[test]
fn dropout_channel_masks_and_modes() {
    assert_eq!(
        run(include_str!("gpu/TorchDropout.csxx"), true),
        "Dropout modes and replay passed\n"
    );
}

#[test]
fn triangular_mask_and_diagonal_views() {
    assert_eq!(
        run(include_str!("gpu/TorchTriangle.csxx"), true),
        "Triangular masks, diagonal views and gradients passed\n"
    );
}

#[test]
fn indexed_cross_entropy_and_log_reductions() {
    assert_eq!(
        run(include_str!("gpu/TorchClassification.csxx"), true),
        "Sparse cross entropy, NLL and logsumexp passed\n"
    );
}

#[test]
fn pooling_boundaries_gradient_indices_and_invalid_geometry() {
    assert_eq!(
        run(include_str!("gpu/TorchPool.csxx"), true),
        "Pooling edge cases passed\n"
    );
}

#[test]
fn piecewise_clamp_in_place_aliases_and_saved_bounds() {
    assert_eq!(
        run(
            include_str!("../examples/TorchActivation/Program.csxx"),
            true
        ),
        "ELU, Hardswish and Softplus passed for 1031 values and gradients\n"
    );
    assert_eq!(
        run(include_str!("gpu/TorchActivation.csxx"), true),
        "Activation, clamp and alias checks passed\n"
    );
}

#[test]
fn channel_norm_state_and_precision() {
    assert_eq!(
        run(include_str!("gpu/TorchChannelNorm.csxx"), true),
        "Channel normalization passed\n"
    );
}

#[test]
fn pointwise_and_sequence_losses() {
    assert_eq!(
        run(include_str!("gpu/TorchLosses.csxx"), true),
        "Tensor loss tests passed\n"
    );
}

#[test]
fn optimizer_states_follow_parameters_and_preserve_gradient_versions() {
    assert_eq!(
        run(include_str!("gpu/TorchOptimizers.csxx"), true),
        "Optimizer updates and ownership passed\n"
    );
}

#[test]
fn interpolation_support_and_gradients_use_saved_geometry() {
    assert_eq!(
        run(include_str!("gpu/TorchResize.csxx"), true),
        "Interpolation geometry and gradients passed\n"
    );
}

#[test]
fn permutations_bilinear_and_one_hot() {
    assert_eq!(
        run(include_str!("gpu/TorchShuffle.csxx"), true),
        "Shuffle classes and bilinear passed\n"
    );
}

#[test]
fn affine_grid_and_grid_sample_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchGrid.csxx"), true),
        "Affine grids and sampling gradients passed\n"
    );
}

#[test]
fn registered_lists_dictionaries_and_named_sequential() {
    assert_eq!(
        run(include_str!("gpu/TorchContainers.csxx"), true),
        "Module and parameter containers passed\n"
    );
}

#[test]
fn recurrent_states_and_packed_inputs() {
    assert_eq!(
        run(include_str!("gpu/TorchRecurrent.csxx"), true),
        "Recurrent passed\n"
    );
}

#[test]
fn attention_masks_and_independently_cloned_stacks() {
    assert_eq!(
        run(include_str!("gpu/TorchTransformerLayers.csxx"), true),
        "Transformer layers passed\n"
    );
}

#[test]
fn typed_range_factories() {
    assert_eq!(
        run(include_str!("gpu/TorchRanges.csxx"), true),
        "Typed ranges passed\n"
    );
}

#[test]
fn typed_arithmetic_updates_preserve_storage_and_saved_graphs() {
    assert_eq!(
        run(include_str!("gpu/TorchArithmetic.csxx"), true),
        "Arithmetic passed\n"
    );
}

#[test]
fn tensor_accessors_preserve_layout_types_and_enumerator_lifetimes() {
    assert_eq!(
        run(include_str!("gpu/TorchData.csxx"), true),
        "Typed data passed\n"
    );
}

#[test]
fn torchsharp_integer_and_resident_division_rounding_modes() {
    assert_eq!(
        run(include_str!("gpu/TorchDivision.csxx"), true),
        "Division modes passed\n"
    );
}

#[test]
fn tensor_exponents_and_in_place_power() {
    assert_eq!(
        run(include_str!("gpu/TorchPower.csxx"), true),
        "Tensor power passed\n"
    );
}

#[test]
fn compound_broadcast_kernels_and_updates() {
    assert_eq!(
        run(include_str!("gpu/TorchCompound.csxx"), true),
        "Compound pointwise passed\n"
    );
}

#[test]
fn tracked_views_rebase_updates_on_their_nonleaf_base() {
    assert_eq!(
        run(include_str!("gpu/TorchViewUpdates.csxx"), true),
        "View updates passed\n"
    );
}

#[test]
fn matrix_layouts_preserve_transposed_batch_offsets() {
    assert_eq!(
        run(include_str!("gpu/TorchMatrixLayouts.csxx"), true),
        "Transposed products passed\n"
    );
}

#[test]
fn matrix_chains_axes_and_in_place_product_guards() {
    assert_eq!(
        run(include_str!("gpu/TorchContractions.csxx"), true),
        "Contractions passed\n"
    );
}

#[test]
fn ilist_tensor_inputs_and_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchListInputs.csxx"), true),
        "Tensor lists passed\n"
    );
}

#[test]
fn typed_arrays_lists_shapes_and_shared_construction() {
    assert_eq!(
        run(include_str!("gpu/TorchInputs.csxx"), true),
        "Typed input factories passed\n"
    );
}

#[test]
fn real_math_preserves_ieee_signs_and_tracked_view_updates() {
    assert_eq!(
        run(include_str!("gpu/TorchReal.csxx"), true),
        "Torch real math passed\n"
    );
}

#[test]
fn movement_operators_preserve_layout_aliases_and_weighted_positions() {
    assert_eq!(
        run(include_str!("gpu/TorchMovement.csxx"), true),
        "Torch movement passed\n"
    );
}

#[test]
fn checked_strided_views_accumulate_windows_and_copy_storage_for_scatter() {
    assert_eq!(
        run(include_str!("gpu/TorchStrided.csxx"), true),
        "Torch strided views passed\n"
    );
}

#[test]
fn metadata_mutations_preserve_sibling_shapes_and_storage_versions() {
    assert_eq!(
        run(include_str!("gpu/TorchMetadata.csxx"), true),
        "Torch metadata passed\n"
    );
}

#[test]
fn scalar_factories_preserve_layout_borrowed_arrays_and_out_aliases() {
    assert_eq!(
        run(include_str!("gpu/TorchFactories.csxx"), true),
        "Torch factories passed\n"
    );
}

#[test]
fn triangular_and_cholesky_solves_preserve_broadcast_and_error_contracts() {
    assert_eq!(
        run(include_str!("gpu/TorchTriangular.csxx"), true),
        "Torch triangular solve passed\n"
    );
}

#[test]
fn lu_factors_solve_pivot_order_and_singular_status() {
    assert_eq!(
        run(include_str!("gpu/TorchLU.csxx"), true),
        "Torch LU passed\n"
    );
}

#[test]
fn real_determinants_logarithms_and_retained_higher_order_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchDeterminants.csxx"), true),
        "Torch determinants passed\n"
    );
}

#[test]
fn qr_modes_reflector_products_and_derivative_restrictions() {
    assert_eq!(
        run(include_str!("gpu/TorchQR.csxx"), true),
        "Torch QR passed\n"
    );
}

#[test]
fn array_factories_borrow_rectangular_storage_and_bound_buffer_offsets() {
    assert_eq!(
        run(include_str!("gpu/TorchBuffers.csxx"), true),
        "Shared array buffers passed\n"
    );
}

#[test]
fn matrix_exponentials_scale_batches_and_differentiate_defective_matrices() {
    assert_eq!(
        run(include_str!("gpu/TorchMatrixExp.csxx"), true),
        "Torch matrix exponential passed\n"
    );
}

#[test]
fn singular_values_and_batched_orthogonal_factors() {
    assert_eq!(
        run(include_str!("gpu/TorchSVD.csxx"), true),
        "Torch SVD passed\n"
    );
}

#[test]
fn matrix_orders_and_condition_numbers() {
    assert_eq!(
        run(include_str!("gpu/TorchMatrixNorm.csxx"), true),
        "Torch matrix norms passed\n"
    );
}

#[test]
fn symmetric_eigensystems_read_only_the_selected_triangle() {
    assert_eq!(
        run(include_str!("gpu/TorchEigh.csxx"), true),
        "Torch eigh passed\n"
    );
}

#[test]
fn pseudo_inverse_cutoffs_and_constant_rank_derivatives() {
    assert_eq!(
        run(include_str!("gpu/TorchPinv.csxx"), true),
        "Torch pseudo-inverse passed\n"
    );
}

#[test]
fn least_squares_legacy_qr_and_minimum_norm_outputs() {
    assert_eq!(
        run(include_str!("gpu/TorchLeastSquares.csxx"), true),
        "Torch least squares passed\n"
    );
}

#[test]
fn bunch_kaufman_blocks_and_guarded_pivoted_solves() {
    assert_eq!(
        run(include_str!("gpu/TorchLDL.csxx"), true),
        "Torch LDL passed\n"
    );
}

#[test]
fn complex_aliases_and_conjugate_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchComplex.csxx"), true),
        "Complex storage and conjugate views passed\n"
    );
}

#[test]
fn complex_products_branch_cuts_and_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchComplexMath.csxx"), true),
        "Complex products, branch cuts and gradients passed\n"
    );
}

#[test]
fn fourier_mixed_radix_hermitian_and_adjoint() {
    assert_eq!(
        run(include_str!("gpu/TorchFFT.csxx"), true),
        "Fourier transforms, frequencies and adjoints passed\n"
    );
}

#[test]
fn general_eigendecomposition_handles_complex_pairs_and_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchEig.csxx"), true),
        "Torch eig passed\n"
    );
}

#[test]
fn special_polynomials_check_endpoints_out_aliases_and_entropy_limits() {
    assert_eq!(
        run(include_str!("gpu/TorchPolynomials.csxx"), true),
        "Torch orthogonal polynomials passed\n"
    );
}

#[test]
fn gamma_and_zeta_preserve_poles_tails_and_derivatives() {
    assert_eq!(
        run(include_str!("gpu/TorchGamma.csxx"), true),
        "Torch gamma functions passed\n"
    );
}

#[test]
fn bessel_airy_scaled_outputs_and_second_derivatives() {
    assert_eq!(
        run(include_str!("gpu/TorchBessel.csxx"), true),
        "Torch Bessel and Airy passed\n"
    );
}

#[test]
fn integer_bits_gcd_lcm_retain_width_and_guard_overlapping_views() {
    assert_eq!(
        run(include_str!("gpu/TorchIntegerBits.csxx"), true),
        "Torch integer bits passed\n"
    );
}

#[test]
fn ieee_neighbors_nan_replacements_and_signed_zeros() {
    assert_eq!(
        run(include_str!("gpu/TorchIeee.csxx"), true),
        "Torch IEEE words passed\n"
    );
}

#[test]
fn frexp_ldexp_all_half_words_and_subnormal_rounding() {
    assert_eq!(
        run(include_str!("gpu/TorchExponents.csxx"), true),
        "Torch binary exponents passed\n"
    );
}

#[test]
fn logarithmic_pairs_and_double_tensor_powers() {
    assert_eq!(
        run(include_str!("gpu/TorchLogPairs.csxx"), true),
        "Torch log pairs passed\n"
    );
}

#[test]
fn sampled_data_preserves_boundary_stencils_nonuniform_grids_and_missing_gradients() {
    assert_eq!(
        run(include_str!("gpu/TorchCalculus.csxx"), true),
        "Torch calculus passed\n"
    );
}

#[test]
fn prefix_extrema_retain_exact_words_latest_ties_and_repeated_adjoints() {
    assert_eq!(
        run(include_str!("gpu/TorchPrefix.csxx"), true),
        "Torch prefix extrema passed\n"
    );
}

#[test]
fn ordered_search_respects_batch_bounds_exact_int64_and_mutated_sorters() {
    assert_eq!(
        run(include_str!("gpu/TorchSearch.csxx"), true),
        "Torch ordered search passed\n"
    );
}

#[test]
fn histogram_edges_selectors_handles_and_checked_counts() {
    assert_eq!(
        run(include_str!("gpu/TorchHistogram.csxx"), true),
        "Torch histograms passed\n"
    );
}

#[test]
fn statistics_weighted_covariance_renorm_and_checked_observations() {
    assert_eq!(
        run(include_str!("gpu/TorchStatistics.csxx"), true),
        "Torch statistics passed\n"
    );
}

#[test]
fn broadcast_matrix_operands_keep_both_axes_and_reduce_their_gradients() {
    assert_eq!(
        run(
            include_str!("../examples/TorchBatchBroadcast/Program.csxx"),
            true
        ),
        "Broadcast matmul passed (126 outputs, 150 gradients)\n"
    );
    assert_eq!(
        run(include_str!("gpu/TorchBatchHistory.csxx"), true),
        "Batch history passed\n"
    );
}
