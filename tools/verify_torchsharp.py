"""Compare the CSharpX source library against CPU PyTorch on identical inputs.

Only this optional comparison tool imports torch. It builds one temporary
consumer project per backend without changing the source library.
"""
import argparse
import ctypes
import math
from pathlib import Path
import shutil
import subprocess
import tempfile
import warnings

import torch
from torch.nn import functional as F

ROOT = Path(__file__).resolve().parents[1]
PRIMITIVES = {
    torch.bool: ("bool", "Bool"), torch.uint8: ("byte", "Byte"), torch.int8: ("sbyte", "SByte"),
    torch.int16: ("short", "Int16"), torch.int32: ("int", "Int32"), torch.int64: ("long", "Int64"),
    torch.float64: ("double", "Double"),
}


def dtype_name(dtype):
    return "@bool" if dtype == torch.bool else str(dtype).split(".")[-1]


class Suite:
    def __init__(self, device=None):
        self.statements = ["using System;", "using TorchSharp;", "using static TorchSharp.torch;"]
        self.device = "" if device is None else f"device: {device}, "
        self.expected = []
        self.names = set()
        self.single_outputs = set()

    def line(self, source):
        self.statements.append(source)

    def tensor(self, name, data, grad=True, dtype=torch.float32):
        if dtype in (torch.complex64, torch.complex128):
            source = torch.as_tensor(data, dtype=dtype).detach().clone()
            pairs = torch.view_as_real(source.resolve_conj())
            self.tensor(name + "Lanes", pairs, False, pairs.dtype)
            self.line(f"var {name} = {name}Lanes.view_as_complex().requires_grad_({str(grad).lower()});")
            return source.requires_grad_(grad)
        storage = dtype if dtype in PRIMITIVES else torch.float32
        t = torch.as_tensor(data, dtype=storage).detach().clone().requires_grad_(grad)
        options = self.device
        if dtype != torch.float32:
            options += f"dtype: {dtype_name(dtype)}, "
        shape = ", ".join(str(n) for n in t.shape)
        scalar = PRIMITIVES[dtype][0] if dtype in PRIMITIVES else "float"
        def literal(v):
            if dtype == torch.bool:
                return str(v).lower()
            if isinstance(v, float) and not math.isfinite(v):
                kind = "double" if dtype == torch.float64 else "float"
                return kind + (".NaN" if math.isnan(v) else ".NegativeInfinity" if v < 0 else ".PositiveInfinity")
            if dtype == torch.float64:
                return f"{v:.17e}"
            if dtype in PRIMITIVES:
                return str(v) + ("L" if dtype == torch.int64 else "")
            return f"{v:.9e}f"
        values = ", ".join(literal(v) for v in t.detach().flatten().tolist())
        if t.ndim == 0:
            self.line(f"var {name} = tensor({values}, {options}requires_grad: {str(grad).lower()});")
            return t.detach().to(dtype).requires_grad_(grad)
        self.line(f"var {name} = tensor(new {scalar}[] {{ {values} }}, new long[] {{ {shape} }}, "
                  f"{options}requires_grad: {str(grad).lower()});")
        return t.detach().to(dtype).requires_grad_(grad)

    def check(self, name, expression, expected):
        assert name not in self.names
        self.names.add(name)
        var = "actual" + str(len(self.names))
        self.line(f"var {var} = {expression};")
        tests = [f"{var}.dim() != {expected.ndim}"]
        tests.append(f"{var}.dtype != {dtype_name(expected.dtype)}")
        tests.extend(f"{var}.size({d}) != {n}" for d, n in enumerate(expected.shape))
        self.line(f"if ({' || '.join(tests)}) throw new Exception(\"{name} shape\");")
        if expected.is_complex():
            self.line(f"var {var}Lanes = {var}.resolve_conj().view_as_real();")
            var += "Lanes"
            expected = torch.view_as_real(expected.resolve_conj())
        if expected.dtype in PRIMITIVES:
            read = f"{var}.ReadCpu{PRIMITIVES[expected.dtype][1]}(k)"
            if expected.dtype == torch.bool:
                read += " ? 1 : 0"
            self.line(f"for (int k = 0; k < {var}.numel(); k++) Console.WriteLine({read});")
        else:
            self.single_outputs.add(name)
            self.line(f"var {var}Values = {var}.values;")
            self.line(f"for (int k = 0; k < {var}Values.Length; k++) Console.WriteLine({var}Values[k]);")
        for i, value in enumerate(expected.detach().flatten().tolist()):
            self.expected.append((name, i, value))

    def check_words(self, name, expression, expected):
        """Compare every bit of real output, including subnormals and the sign of zero."""
        self.check(name,expression,expected)
        var = "actual"+str(len(self.names))
        read, convert = {
            torch.float64: ("Double", "DoubleToInt64Bits("),
            torch.float32: ("Single", "SingleToInt32Bits("),
            torch.float16: ("Float16", "HalfToUInt16Bits((Half)"),
            torch.bfloat16: ("BFloat16", "BFloat16ToUInt16Bits((CSharpX.BFloat16)"),
        }[expected.dtype]
        kind = {8:torch.int64,4:torch.int32,2:torch.uint16}[expected.element_size()]
        # NaN payload propagation depends on the input literal. The ordinary
        # check above verifies its classification. Check exact words elsewhere.
        skip = expected.isnan().flatten().tolist()
        words = expected.detach().contiguous().view(kind).flatten().tolist()
        self.line(f"for (int k=0; k<{len(words)}; k++) {{ var lane={var}.ReadCpu{read}(k); "
                  f"if (!double.IsNaN(lane)) Console.WriteLine(BitConverter.{convert}lane)); }}")
        self.expected.extend((name+"Bits",i,w) for i,w in enumerate(words) if not skip[i])

    def run(self, compiler, backend, cuda_arch=None):
        with tempfile.TemporaryDirectory(prefix="csxx-torch-") as tmp:
            root = Path(tmp)
            library = root / "Lib"
            library.mkdir()
            for src in (ROOT / "libraries/TorchSharp").glob("*.csxx*"):
                if src.suffix in (".csxx", ".csxxproj"):
                    shutil.copy2(src, library)
            (root / "Probe.csxxproj").write_text(
                '<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/TorchSharp.csxxproj"/>'
                '</ItemGroup></Project>', encoding="utf-8")
            (root / "Program.csxx").write_text("\n".join(self.statements), encoding="utf-8")
            cmd = ["run", root] if backend == "native" else ["gpu", "run", root, "--backend", backend]
            if cuda_arch is not None and backend == "nvidia":
                cmd.extend(["--cuda-arch", cuda_arch])
            result = subprocess.run([compiler, *cmd, "--release"], capture_output=True, text=True, timeout=300)
            if result.returncode != 0:
                raise SystemExit(result.stderr or f"compiler returned {result.returncode}")
            actual = result.stdout.splitlines()
        if len(actual) != len(self.expected):
            raise SystemExit(f"{backend}: got {len(actual)} scalars, expected {len(self.expected)}")
        worst = normalized = 0.0
        location = ""
        for raw, (name, i, expected) in zip(actual, self.expected):
            if isinstance(expected, int):
                if int(raw) != expected:
                    raise SystemExit(f"{backend}: {name}[{i}] expected {expected}, got {raw}")
                continue
            a = float(raw)
            if name in self.single_outputs:
                # Console emits a round-trippable Single. Comparing its short
                # decimal as a Double invents error on large gradients.
                a = ctypes.c_float(a).value
            if math.isnan(a) and math.isnan(expected):
                continue
            if not math.isclose(a, expected, rel_tol=2e-5, abs_tol=5e-6):
                raise SystemExit(f"{backend}: {name}[{i}] expected {expected}, got {a}")
            if a == expected:
                continue
            error = abs(a - expected)
            normalized = max(normalized, error/max(1.0,abs(expected)))
            if error > worst:
                worst = error
                location = f"{name}[{i}], expected {expected:.10g}, actual {a:.10g}"
        return len(self.names), len(actual), worst, location, normalized


def matmul(s):
    for i, (left, right) in enumerate([
        ((3,), (3,)), ((3,), (2, 3, 4)), ((2, 3, 4), (4,)), ((2, 1, 3, 4), (3, 4, 5)),
        ((17, 19), (19, 23)), ((2, 0), (0, 4)), ((0, 2, 3), (1, 3, 4)),
    ]):
        x = s.tensor(f"x{i}", torch.randn(*left))
        y = s.tensor(f"y{i}", torch.randn(*right))
        z = x @ y
        g = s.tensor(f"g{i}", torch.randn_like(z), False)
        s.line(f"var z{i} = matmul(x{i},y{i}); z{i}.backward(g{i});")
        z.backward(g)
        s.check(f"matmul{i}", f"z{i}", z)
        s.check(f"dx{i}", f"x{i}.grad", x.grad)
        s.check(f"dy{i}", f"y{i}.grad", y.grad)


    for i, dtype in enumerate((torch.float32, torch.float16, torch.bfloat16)):
        for a_count,b_count in ((1,3),(3,1),(3,3)):
            prefix = f"batchContract{i}A{a_count}B{b_count}"
            a = s.tensor(prefix+"X", (torch.arange(a_count*15).reshape(a_count,3,5)%9-4)/8, True, dtype)
            b = s.tensor(prefix+"Y", (torch.arange(b_count*35).reshape(b_count,7,5)%11-5)/8, True, dtype)
            out = a @ b.transpose(-1,-2)
            s.line(f"var {prefix}Z = matmul({prefix}X, {prefix}Y.transpose(-1,-2));")
            s.check(prefix+"Z",prefix+"Z",out)
            out.sum().backward()
            s.line(f"{prefix}Z.sum().backward();")
            s.check(prefix+"dX",prefix+"X.grad",a.grad)
            s.check(prefix+"dY",prefix+"Y.grad",b.grad)


def calculus(s):
    a = s.tensor("a", torch.linspace(-1.4, 1.4, 30).reshape(2, 3, 5))
    b = s.tensor("b", [[0.1], [0.9], [1.6]])
    y = (a + 1.2 * b).sigmoid()
    t = y.square().sqrt().log().exp().neg().abs() + (a.sin() - a.cos()).tanh()
    loss = ((t.relu() * y / (b + 2)).sum(dim=1).mean() + y.pow(3).mean() + F.softplus(a).sum())
    s.line("var h = (a + 1.2 * b).sigmoid();")
    s.line("var t = (-h.square().sqrt().log().exp()).abs() + (a.sin() - a.cos()).tanh();")
    s.line("var cost = (t.relu() * h / (b + 2)).sum(1).mean() + h.pow(3.0f).mean() + a.softplus().sum();")
    s.line("cost.backward();")
    loss.backward()
    s.check("chain", "cost", loss)
    s.check("broadcast_a", "a.grad", a.grad)
    s.check("broadcast_b", "b.grad", b.grad)
    x = s.tensor("shared", [[1, 2], [3, 4]])
    q = (x @ x).softmax(0)
    r = q.square().sum() + q.log_softmax(1).mean()
    r.backward(retain_graph=True)
    r.backward()
    s.line("var q = matmul(shared, shared).softmax(0);")
    s.line("var r = q.square().sum().add(q.log_softmax(1).mean()); r.backward(retain_graph: true); r.backward();")
    s.check("shared", "shared.grad", x.grad)


def losses(s):
    scores = s.tensor("scores", [[1, -2, 3], [5, 0, -10], [0, 1, 2], [-2, 0, -1]])
    targets = s.tensor("labels", [2, 0, -100, 1], False)
    w = s.tensor("weights", [0.5, 1, 3], False)
    ce = F.cross_entropy(scores, targets.long(), weight=w, label_smoothing=0.1)
    ce.backward()
    s.line("var ce = nn.CrossEntropyLoss(weights, label_smoothing: 0.1).forward(scores, labels); ce.backward();")
    s.check("ce", "ce", ce)
    s.check("ce_grad", "scores.grad", scores.grad)
    x = s.tensor("logits", [-80, -3, 0, 1, 100])
    y = s.tensor("target", [1, 0, 1, 1, 0], False)
    bce = F.binary_cross_entropy_with_logits(x, y)
    bce.backward()
    s.line("var bce = nn.functional.binary_cross_entropy_with_logits(logits, target); bce.backward();")
    s.check("bce", "bce", bce)
    s.check("bce_grad", "logits.grad", x.grad)


def training(s):
    inputs = s.tensor("features", [[-1, 2], [2, 1], [3, -1], [0.1, -0.5]], False)
    targets = s.tensor("answers", [[1], [0.5], [2], [-1]], False)
    for name, optimizer, options in [
        ("SGD", torch.optim.SGD, dict(momentum=0.8, weight_decay=0.1, nesterov=True)),
        ("Adam", torch.optim.Adam, dict(weight_decay=0.1, amsgrad=True)),
        ("AdamW", torch.optim.AdamW, dict(weight_decay=0.1)),
    ]:
        w = s.tensor(f"w{name}", [[0.5, -0.2]])
        b = s.tensor(f"b{name}", [0.3])
        opt = optimizer([w, b], lr=0.025, **options)
        args = ", ".join(f"{k}: {str(v).lower()}" for k, v in options.items())
        s.line(f"var m{name} = nn.Linear(w{name}, b{name});")
        s.line(f"var opt{name} = optim.{name}(m{name}.parameters(), 0.025, {args});")
        for step in range(5):
            opt.zero_grad()
            y = F.linear(inputs, w, b)
            loss = F.mse_loss(y, targets)
            loss.backward()
            opt.step()
            v = f"loss{name}{step}"
            s.line(f"opt{name}.zero_grad(); var {v} = nn.functional.mse_loss(m{name}.forward(features), answers);")
            s.line(f"{v}.backward(); opt{name}.step();")
            s.check(v, v, loss)
            s.check(f"{v}_w", f"w{name}", w)
            s.check(f"{v}_b", f"b{name}", b)
            s.check(f"{v}_grad", f"w{name}.grad", w.grad)


def row_ops(s):
    x = torch.arange(2 * 2051, dtype=torch.float32).remainder(13).reshape(2, 2051) - 1300
    x[0, 2049] = -1279
    x.requires_grad_()
    s.line("var wide = zeros(2,2051);")
    s.line("for (int i = 0; i < wide.values.Length; i++) wide.values[i] = i % 13 - 1300;")
    s.line("wide.values[2049] = -1279; wide.requires_grad_();")
    p = x.softmax(-1)
    q = x.log_softmax(-1)
    (p.square().sum() + q.mean()).backward()
    s.line("var wideP = wide.softmax(-1); var wideQ = wide.log_softmax(-1);")
    s.line("wideP.square().sum().add(wideQ.mean()).backward();")
    s.check("wide-softmax", "wideP", p)
    s.check("wide-logsoftmax", "wideQ", q)
    s.check("wide-grad", "wide.grad", x.grad)
    u = torch.arange(3*4*5, dtype=torch.float32).reshape(3,4,5)
    s.line("var strided = zeros(3,4,5);")
    s.line("for (int i = 0; i < strided.values.Length; i++) strided.values[i] = i;")
    s.check("strided-softmax", "strided.softmax(1)", u.softmax(1))
    s.check("strided-logsoftmax", "strided.log_softmax(0)", u.log_softmax(0))
    s.check("strided-mean", "strided.mean(-2,true)", u.mean(-2, keepdim=True))
    s.check("strided-sum", "strided.sum(0)", u.sum(0))
    s.check("empty-mean", "zeros(3,0).mean(1)", torch.zeros(3,0).mean(1))
    s.check("empty-sum", "zeros(3,0).sum()", torch.zeros(3,0).sum())



def views(s):
    x = s.tensor("viewInput", torch.randn(3, 4, 5))
    a = x.permute(1, 2, 0)[-2].narrow(0, -4, 3)
    b = x[:, -4:-1:2, :].transpose(0, 2)
    c = x[1, 2].unsqueeze(-2).expand(7, -1)
    d = x[-1, 1, -2]
    s.line("var viewA = viewInput.permute(1,2,0)[-2].narrow(0,-4,3);")
    s.line("var viewB = viewInput.slice(1,-4,-1,2).transpose(0,2);")
    s.line("var viewC = viewInput[1,2].unsqueeze(-2).expand(7,-1);")
    s.line("var viewD = viewInput[-1,1,-2];")
    for name, value in zip("ABCD", [a, b, c, d]):
        s.check(f"view-{name}", f"view{name}", value)
    s.check("view-reshape", "viewB.reshape(3,-1)", b.reshape(3, -1))
    s.check("view-select", "viewB.select(1,-1).contiguous()", b.select(1, -1).contiguous())
    s.check("view-empty", "viewInput.slice(-1,4,2)", x[..., 4:2])
    s.check("view-stride", "viewInput.slice(2,-80,99,2)", x[:, :, -80:99:2])
    s.check("view-squeeze", "viewB.unsqueeze(1).unsqueeze(-1).squeeze()", b)
    s.check("view-scalar", "viewD.unsqueeze(-1).squeeze(0)", d)
    s.check("view-matmul", "viewA.mm(viewA.t())", a @ a.t())
    s.check("view-reduction", "viewB.softmax(1).sum(0)", b.softmax(1).sum(0))
    (a.square().sum() + b.sin().mean() + c.sum() + d * 2).backward()
    s.line("(viewA.square().sum() + viewB.sin().mean() + viewC.sum() + viewD * 2).backward();")
    s.check("view-grad", "viewInput.grad", x.grad)
    y = s.tensor("viewMutable", torch.randn(2, 3, 4), False)
    y[0] = y[-1, 1]
    y.permute(1, 2, 0)[2, 0] = -8.0
    y[1, 1] += 3
    s.line("viewMutable[0] = viewMutable[-1,1];")
    s.line("viewMutable.permute(1,2,0)[2,0] = tensor(-8.0f);")
    s.line("viewMutable[1,1] += 3;")
    s.check("view-write", "viewMutable", y)


def joins(s):
    x = s.tensor("joinX", torch.randn(3, 2, 5))
    y = s.tensor("joinY", torch.randn(2, 2, 5))
    e = s.tensor("joinEmpty", torch.zeros(0))
    z = torch.cat((e, x, y, x), dim=-3).transpose(0, 2)
    u = torch.stack((x, x.sin()), -2)
    v = y.transpose(0, 2).repeat(2, 1, 3, 1)
    s.line("var joinZ = cat(new Tensor[] {joinEmpty,joinX,joinY,joinX}, -3).transpose(0,2);")
    s.line("var joinU = stack(new Tensor[] {joinX,joinX.sin()}, -2);")
    s.line("var joinV = joinY.transpose(0,2).repeat(2,1,3,1);")
    s.check("join-cat", "joinZ", z)
    s.check("join-stack", "joinU", u)
    s.check("join-repeat", "joinV", v)
    s.check("join-repeat-empty", "joinY.repeat(1,0,1)", y.repeat(1, 0, 1))
    s.check("join-compact", "concat(joinZ.chunk(3,-1), -1)", z)
    s.check("join-unbind", "stack(unbind(joinZ,1),1)", z)
    s.check("join-split", "joinZ.split(new long[] {3,0,5},2)[2]", z.split([3, 0, 5],2)[2])
    s.check("join-split-scalar", "joinZ.split(3,-1)[2]", z.split(3,-1)[2])
    s.check("join-sections", "tensor_split(joinZ,3,-1)[1]", torch.tensor_split(z,3,-1)[1])
    s.check("join-indices", "joinZ.tensor_split(new long[] {-3,1},-1)[2]", torch.tensor_split(z,[-3,1],-1)[2])
    s.check("join-chunk-empty", "joinEmpty.chunk(5)[4]", e.chunk(5)[4])
    (z.chunk(3, -1)[1].square().sum() + u.mean() + v.sum()).backward()
    s.line("(joinZ.chunk(3,-1)[1].square().sum() + joinU.mean() + joinV.sum()).backward();")
    for name, arg in [("X", x), ("Y", y), ("Empty", e)]:
        s.check(f"join-grad-{name}", f"join{name}.grad", arg.grad)


def products(s):
    a = s.tensor("blasA", torch.randn(2,3,4))
    b = s.tensor("blasB", torch.randn(2,4,5))
    c = s.tensor("blasC", torch.randn(5))
    x = c.baddbmm(a, b, beta=-0.25, alpha=1.25)
    y = torch.addbmm(c, a, b, beta=0.5, alpha=-0.75)
    z = torch.addmm(c, a[1], b[0], alpha=0.25)
    s.line("var blasX = blasC.baddbmm(blasA, blasB, beta:-0.25f, alpha:1.25f);")
    s.line("var blasY = addbmm(blasC, blasA, blasB, beta:0.5f, alpha:-0.75f);")
    s.line("var blasZ = addmm(blasC, blasA[1], blasB[0], alpha:0.25f);")
    for name, value in zip("XYZ", [x, y, z]):
        s.check(f"blas-{name}", f"blas{name}", value)
    s.check("blas-inner", "inner(blasA,blasB.transpose(1,2))", torch.inner(a,b.transpose(1,2)))
    s.check("blas-outer", "blasC.outer(blasA[1,2])", torch.outer(c,a[1,2]))
    s.check("blas-addmv", "addmv(zeros(4),blasB[1],blasC)", torch.mv(b[1],c))
    (x.sum() + y.sum() + z.sum()).backward()
    s.line("(blasX.sum() + blasY.sum() + blasZ.sum()).backward();")
    for name, value in zip("ABC", [a, b, c]):
        s.check(f"blas-grad-{name}", f"blas{name}.grad", value.grad)
    s.line("var blasBad = full(5,float.NaN).requires_grad_();")
    s.line("var blasZero = addmm(blasBad,blasA[0],blasB[0],beta:0.0f); blasZero.sum().backward();")
    s.check("blas-beta0", "blasZero", a[0] @ b[0])
    s.check("blas-beta0-grad", "blasBad.grad", torch.zeros(5))
    s.check("range-step", "arange(3.0,-1.5,-0.25)", torch.arange(3.0,-1.5,-0.25))
    s.check("range-single", "linspace(1.0,-3.0,1)", torch.linspace(1,-3,1))
    s.check("range-linear", "linspace(-0.2,0.7,12)", torch.linspace(-0.2,0.7,12))
    s.check("range-log", "logspace(-1.0,3.0,9,2.0)", torch.logspace(-1,3,9,base=2))


def attention(s):
    x = s.tensor("normX", torch.randn(2,3,5))
    w = s.tensor("normW", torch.randn(3,5))
    b = s.tensor("normB", torch.randn(3,5))
    ln = F.layer_norm(x, (3,5), w, b, eps=1e-4)
    rms = F.rms_norm(x,(3,5), w, eps=1e-5)
    s.line("var normL = nn.functional.layer_norm(normX,new long[] {3,5},normW,normB,eps:1e-4);")
    s.line("var normR = nn.functional.rms_norm(normX,new long[] {3,5},normW,eps:1e-5);")
    s.check("layernorm", "normL", ln)
    s.check("rmsnorm", "normR", rms)
    s.check("layernorm-module", "nn.LayerNorm(5).forward(normX)", F.layer_norm(x, (5,)))
    s.check("rmsnorm-module", "nn.RMSNorm(5).forward(normX)", F.rms_norm(x,(5,)))
    s.check("layernorm-flat", "nn.LayerNorm(4).forward(ones(3,4))", torch.zeros(3,4))
    (ln.square().mean()+rms.sum()).backward()
    s.line("(normL.square().mean()+normR.sum()).backward();")
    for name, value in zip("XWB", [x,w,b]):
        s.check(f"norm-grad-{name}", f"norm{name}.grad", value.grad)
    q = s.tensor("attnQ", torch.randn(2,3,4,5))
    k = s.tensor("attnK", torch.randn(1,3,7,5))
    v = s.tensor("attnV", torch.randn(2,3,7,6))
    mask = s.tensor("attnMask", torch.randn(4,7)*0.3)
    with torch.no_grad():
        mask[1].fill_(float("-inf"))
        mask[2,3] = float("-inf")
    s.line("using (no_grad()) { attnMask[1].fill_(float.NegativeInfinity); attnMask[2,3] = tensor(float.NegativeInfinity); }")
    for name, args, cs in [("Causal", dict(is_causal=True), ", is_causal:true"),
                           ("Masked", dict(attn_mask=mask), ",attn_mask:attnMask")]:
        result = F.scaled_dot_product_attention(q,k,v,**args)
        s.line(f"var attn{name} = nn.functional.scaled_dot_product_attention(attnQ,attnK,attnV{cs});")
        s.check(f"attn-{name}", f"attn{name}", result)
        g = s.tensor(f"attnGrad{name}", torch.randn_like(result), False)
        result.backward(g)
        s.line(f"attn{name}.backward(attnGrad{name});")
    for name, value in zip(["Q","K","V","Mask"],[q,k,v,mask]):
        s.check(f"attn-grad-{name}",f"attn{name}.grad", value.grad)
    qa = s.tensor("gqaQ", torch.randn(1,4,2,3))
    ka = s.tensor("gqaK", torch.randn(1,2,5,3))
    va = s.tensor("gqaV", torch.randn(1,2,5,3))
    z = F.scaled_dot_product_attention(qa,ka,va,enable_gqa=True)
    s.line("var gqaZ = nn.functional.scaled_dot_product_attention(gqaQ,gqaK,gqaV,enable_gqa:true);")
    s.check("gqa", "gqaZ", z)
    z.sum().backward()
    s.line("gqaZ.sum().backward();")
    for name, value in zip("QKV",[qa,ka,va]):
        s.check(f"gqa-grad-{name}",f"gqa{name}.grad", value.grad)
    s.check("attn-empty", "nn.functional.scaled_dot_product_attention(ones(3,4),zeros(0,4),zeros(0,5))", torch.zeros(3,5))


def precision(s):
    # Dyadic inputs make all intermediate products exactly representable in
    # FP32. A low-precision running accumulator still loses information.
    for index, kind in enumerate((torch.float16, torch.bfloat16)):
        tag = f"low{index}"
        x = s.tensor(tag + "X", torch.randint(-68, 68, (2, 17, 35)) / 64, dtype=kind)
        w = s.tensor(tag + "W", torch.randint(-68, 68, (35, 9)) / 64, dtype=kind)
        y = x @ w
        loss = y.relu().float().sum()
        loss.backward()
        s.line(f"var {tag}Y = matmul({tag}X, {tag}W);")
        s.line(f"var {tag}Loss = {tag}Y.relu().@float().sum();")
        s.line(f"{tag}Loss.backward();")
        s.check(tag + " product", tag + "Y", y)
        s.check(tag + " loss", tag + "Loss", loss)
        s.check(tag + " gradient x", tag + "X.grad", x.grad)
        s.check(tag + " gradient w", tag + "W.grad", w.grad)
        s.check(tag + " strided", tag + "X.mT.narrow(-1, 1, 8).contiguous()", x.mT.narrow(-1, 1, 8))
        s.check(tag + " promoted scalar", tag + "W * 0.75f", w * 0.75)
        s.check(tag + " sum", tag + "X.sum(-1)", x.sum(-1))
        s.check(tag + " cast", tag + "X.@float()", x.float())
        s.check(tag + " back to back", tag + "X.half().bfloat16()", x.half().bfloat16())
        s.check(tag + " rounded", tag + "Y + " + tag + "Y", y + y)
        s.check(tag + " type promotion", tag + "Y.half() + " + tag + "Y.bfloat16()", y.half() + y.bfloat16())
        s.check(tag + " join", f"cat(new Tensor[] {{ {tag}Y, {tag}Y }}, -1)", torch.cat((y, y), -1))


def grouped_attention(s):
    # Distinct L, S, E and Ev plus broadcast over one batch and three heads.
    # Force the math reference so output/grad comparisons do not depend on
    # platform-specific CPU flash attention kernels.
    for case, fmt in enumerate((torch.float32, torch.float16, torch.bfloat16)):
        name = f"group{case}"
        q = s.tensor(name + "Q", torch.randn(2, 6, 3, 4) * 0.5, dtype=fmt)
        k = s.tensor(name + "K", torch.randn(1, 2, 5, 4) * 0.5, dtype=fmt)
        v = s.tensor(name + "V", torch.randn(2, 2, 5, 7) * 0.5, dtype=fmt)
        mask = s.tensor(name + "Mask", torch.randn(6, 3, 5) * 0.25)
        with torch.no_grad():
            mask[1, 1].fill_(float("-inf"))
        s.line(f"using (no_grad()) {{ {name}Mask[1,1].fill_(float.NegativeInfinity); }}")
        with torch.nn.attention.sdpa_kernel(torch.nn.attention.SDPBackend.MATH):
            y = F.scaled_dot_product_attention(q, k, v, mask, enable_gqa=True)
            y.float().sum().backward()
        s.line(f"var {name}Y = nn.functional.scaled_dot_product_attention("
               f"{name}Q, {name}K, {name}V, {name}Mask, enable_gqa:true);")
        s.line(f"{name}Y.@float().sum().backward();")
        s.check(name + " output", name + "Y", y)
        for var, value in zip(("Q", "K", "V", "Mask"), (q, k, v, mask)):
            s.check(name + " gradient " + var, name + var + ".grad", value.grad)
        if fmt != torch.float32:
            # Mask is binary for p=0.5, including on 16-bit storage. Counting
            # drawn samples (or matching a generator bit stream) is out of scope.
            s.line(f"var {name}Drop = nn.functional.dropout(ones_like({name}V), 0.5);")
            s.line(f"if ({name}Drop.dtype != {name}V.dtype) throw new Exception(\"Dropout dtype\");")
            s.line(f"var {name}Samples = {name}Drop.values;")
            s.line(f"int {name}Kept = 0;")
            s.line(f"for (int i = 0; i < {name}Samples.Length; i++) {{ "
                   f"if ({name}Samples[i] == 2.0f) {name}Kept++; "
                   f"else if ({name}Samples[i] != 0.0f) throw new Exception(\"Dropout mask\"); }}")
            s.line(f"if ({name}Kept == 0 || {name}Kept == {name}Samples.Length) "
                   "throw new Exception(\"Degenerate mask\");")


def online_attention(s):
    # No gradient graph means the common unmasked cases must also work
    # without allocating the entire [B,H,L,S] matrix of scores.
    for i, kind in enumerate((torch.float32, torch.float16, torch.bfloat16)):
        tag = f"decode{i}"
        q = s.tensor(tag+"Q", torch.randn(2, 6, 3, 16) * 0.5, dtype=kind)
        k = s.tensor(tag+"K", torch.randn(2, 2, 11, 16) * 0.5, dtype=kind)
        v = s.tensor(tag+"V", torch.randn(2, 2, 11, 7) * 0.5, dtype=kind)
        for causal in (False, True):
            flag = str(causal).lower()
            with torch.no_grad(), torch.nn.attention.sdpa_kernel(torch.nn.attention.SDPBackend.MATH):
                y = F.scaled_dot_product_attention(q, k, v, is_causal=causal, enable_gqa=True)
            s.line(f"using (no_grad()) {{ var {tag}Y = nn.functional.scaled_dot_product_attention("
                   f"{tag}Q, {tag}K, {tag}V, is_causal:{flag}, enable_gqa:true);")
            s.line(f"if ({tag}Y.requires_grad) throw new Exception(\"No-grad inference\");")
            s.check(tag + " causal " + flag, tag + "Y", y)
            s.line("}")
    x = s.tensor("sameQkv", torch.randn(2, 3, 13), grad=False)
    s.check("shared qkv", "nn.functional.scaled_dot_product_attention(sameQkv, sameQkv, sameQkv)",
            F.scaled_dot_product_attention(x, x, x))
    s.check("no heads axis", "nn.functional.scaled_dot_product_attention(sameQkv[0], sameQkv[0], sameQkv[1])",
            F.scaled_dot_product_attention(x[0], x[0], x[1]))


def strided_device(s):
    x = s.tensor("layoutInput", torch.linspace(-1, 1, 2 * 3 * 2 * 3 * 4 * 6).reshape(2, 3, 2, 3, 4, 6))
    bias = s.tensor("layoutBias", [0.125, -0.25, 0.5])
    v = x[..., 1::2].permute(4, 1, 3, 2, 0, 5)
    z = (v + bias).softmax(2)
    s.line("var layoutView = layoutInput.slice(-1,1,6,2).permute(4,1,3,2,0,5);")
    s.line("var layoutZ = (layoutView + layoutBias).softmax(2);")
    s.check("layout-high-rank", "layoutView.contiguous()", v.contiguous())
    s.check("layout-non-last", "layoutZ.mean(1)", z.mean(1))
    s.check("layout-broadcast", "layoutView[0,0,0,0,0].expand(4,7,3).clone()",
            v[0, 0, 0, 0, 0].expand(4, 7, 3).clone())
    loss = z.square().sum() + v.reshape(3, -1).log_softmax(0).mean()
    loss.backward()
    s.line("(layoutZ.square().sum() + layoutView.reshape(3,-1).log_softmax(0).mean()).backward();")
    s.check("layout-backward", "layoutInput.grad", x.grad)
    s.check("layout-bias-grad", "layoutBias.grad", bias.grad)
    for dtype in (torch.float16, torch.bfloat16):
        tag = str(dtype).split(".")[-1]
        t = s.tensor("layout" + tag, torch.arange(96).reshape(2, 3, 4, 4), False, dtype)
        s.check("layout-" + tag, "layout" + tag + ".transpose(1,2).reshape(8,12)",
                t.transpose(1, 2).reshape(8, 12))


def strided_attention(s):
    q = s.tensor("cacheQ", torch.randn(2, 4, 6, 9), grad=False)
    k = s.tensor("cacheK", torch.randn(1, 17, 2, 9), grad=False)
    v = s.tensor("cacheV", torch.randn(2, 2, 17, 14), grad=False)
    qv = q[:, 1:].transpose(1, 2)
    kv = k[:, 2:16:2].transpose(1, 2).expand(2, -1, -1, -1)
    vv = v[:, :, 2:16:2, 1::2]
    s.line("var stridedQ = cacheQ.narrow(1,1,3).transpose(1,2);")
    s.line("var stridedK = cacheK.slice(1,2,16,2).transpose(1,2).expand(2,-1,-1,-1);")
    s.line("var stridedV = cacheV.slice(2,2,16,2).slice(-1,1,14,2);")
    for causal in (True, False):
        with torch.nn.attention.sdpa_kernel(torch.nn.attention.SDPBackend.MATH):
            expected = F.scaled_dot_product_attention(qv, kv, vv, enable_gqa=True, is_causal=causal)
        s.check(f"strided attention {causal}", "nn.functional.scaled_dot_product_attention("
                f"stridedQ,stridedK,stridedV,is_causal:{str(causal).lower()},enable_gqa:true)", expected)
    with torch.nn.attention.sdpa_kernel(torch.nn.attention.SDPBackend.MATH):
        expected = F.scaled_dot_product_attention(qv, qv, qv)
    s.check("strided shared qkv", "nn.functional.scaled_dot_product_attention(stridedQ,stridedQ,stridedQ)",
            expected)


def typed_numbers(s):
    kinds = [torch.bool, torch.uint8, torch.int8, torch.int16, torch.int32, torch.int64,
             torch.float16, torch.bfloat16, torch.float32, torch.float64]
    names = ", ".join(map(dtype_name, kinds))
    s.line(f"var kinds = new ScalarType[] {{ {names} }};")
    promoted = [kinds.index(torch.promote_types(a, b)) for a in kinds for b in kinds]
    scalar = [kinds.index(torch.result_type(torch.ones(1, dtype=a), torch.ones((), dtype=b)))
              for a in kinds for b in kinds]
    casts = [int(torch.can_cast(a, b)) for a in kinds for b in kinds]
    for label, data in (("promoted", promoted), ("scalarTypes", scalar), ("casts", casts)):
        s.line(f"int[] {label} = new int[] {{ " + ",".join(map(str, data)) + " };")
    s.line("""
for (int i = 0; i < 100; i++) {
    var promoteA = kinds[i / 10];
    var promoteB = kinds[i % 10];
    if (promote_types(promoteA,promoteB) != kinds[promoted[i]] || can_cast(promoteA,promoteB) != (casts[i] == 1) ||
        result_type(zeros(1,dtype:promoteA),zeros(new long[0],dtype:promoteB)) != kinds[scalarTypes[i]])
        throw new Exception($"Promotion mismatch at {i}");
}""")
    x = s.tensor("typedLong", [[2**53 + 1, -4], [5, 2**60 + 3]], False, torch.int64)
    y = s.tensor("typedInt", [7, 3], False, torch.int32)
    s.check("typed-long-add", "typedLong + typedInt", x + y)
    s.check("typed-long-product", "typedLong.matmul(typedLong.t())", x @ x.t())
    s.check("typed-long-sum", "typedLong.t().sum(1)", x.t().sum(1))
    s.check("typed-long-cast", "typedLong.@int()", x.int())
    s.check("typed-int-div", "typedInt / 2", y / 2)
    s.check("typed-int-cat", "cat(new Tensor[] {typedLong,typedInt.unsqueeze(0)},0)",
            torch.cat((x, y.unsqueeze(0))))
    d = s.tensor("typedDouble", [[0.317892961154591, -0.5, 2.125], [3, 5, -7]], True, torch.float64)
    z = (d @ d.t()).log_softmax(0)
    z.square().sum().backward()
    s.line("var typedZ = typedDouble.matmul(typedDouble.t()).log_softmax(0);")
    s.line("typedZ.square().sum().backward();")
    s.check("typed-f64", "typedZ", z)
    s.check("typed-f64-grad", "typedDouble.grad", d.grad)
    mask = s.tensor("typedMask", [[True, False, False], [False, False, False]], False, torch.bool)
    q = s.tensor("maskedQ", torch.randn(1, 2, 2, 7))
    k = s.tensor("maskedK", torch.randn(1, 2, 3, 7))
    v = s.tensor("maskedV", torch.randn(1, 2, 3, 5))
    with torch.nn.attention.sdpa_kernel(torch.nn.attention.SDPBackend.MATH):
        out = F.scaled_dot_product_attention(q, k, v, mask)
        out.sum().backward()
    s.line("var typedMasked = nn.functional.scaled_dot_product_attention(maskedQ, maskedK, maskedV, typedMask);")
    s.line("typedMasked.sum().backward();")
    s.check("typed-mask", "typedMasked", out)
    s.check("typed-mask-grad", "maskedV.grad", v.grad)
    s.check("typed-mask-cast", "typedMask.@byte()", mask.byte())
    s.check("typed-bool-sum", "typedMask.sum(1)", mask.sum(1))


def comparison_masks(s):
    a = s.tensor("branchA", [[-3, 2, 1], [4, -1, 2]])
    b = s.tensor("branchB", [0.5, 2, 0.75])
    mask = a >= b
    out = torch.where(mask, a, b)
    fill = out.masked_fill(a < 0, 17)
    fill.square().mean().backward()
    s.line("var branchMask = branchA >= branchB;")
    s.line("var branchOut = where(branchMask,branchA,branchB);")
    s.line("var branchFill = branchOut.masked_fill(branchA < 0,17);")
    s.line("branchFill.square().mean().backward();")
    for label, op in (("==", torch.eq), ("!=", torch.ne), ("<", torch.lt),
                      ("<=", torch.le), (">", torch.gt), (">=", torch.ge)):
        s.check("compare" + label, "branchA " + label + " branchB", op(a, b))
    s.check("mask logical", "branchMask.logical_xor(branchA == 2)", mask.logical_xor(a == 2))
    s.check("mask compound", "(branchMask & (branchA > 1)) | ~(branchB != 2)", (mask & (a > 1)) | ~(b != 2))
    s.check("mask out", "branchOut", out)
    s.check("mask fill", "branchFill", fill)
    s.check("mask left grad", "branchA.grad", a.grad)
    s.check("mask right grad", "branchB.grad", b.grad)
    for dtype in (*PRIMITIVES, torch.float16, torch.bfloat16):
        tag = "compare" + str(dtype).split(".")[-1]
        x = s.tensor(tag, [0, 1, 1, 0, 1, 0], False, dtype)
        test = x == x.flip(0)
        y = s.tensor(tag + "Other", x.flip(0), False, dtype)
        s.check(tag, f"{tag} == {tag}Other", test)
        s.check(tag + " select", f"where({tag} == {tag}Other,{tag},{tag}Other)", torch.where(test, x, y))


def indexed(s):
    x = s.tensor("idxSource", torch.arange(60).view(3, 4, 5) * 0.25 - 4)
    ids = s.tensor("idxVec", [2, 0, 2, 1, 0], False, torch.int64)
    a = s.tensor("idxRows", [[2], [-1], [1]], False, torch.int64)
    b = s.tensor("idxCols", [3, -2, 2, 0], False, torch.int32)
    g = s.tensor("idxG", [[[2, 3, 1], [1, 0, 1]], [[1, 1, 1], [2, 3, 2]]], False, torch.int64)
    h = s.tensor("idxAlong", [[[1], [3], [1]]], False, torch.int64)
    flat = s.tensor("idxFlat", [[0, -1], [-60, 31]], False, torch.int64)
    mask = s.tensor("idxMask", [[1, 0, 1, 0], [0, 0, 0, 0], [0, 1, 1, 0]], False, torch.bool)
    tiny = s.tensor("idxTiny", [[[1], [1], [0], [0]]], False, torch.bool)
    empty = s.tensor("idxEmpty", [], False, torch.int64)
    scalar = s.tensor("idxScalar", -2, False, torch.int64)
    zero = s.tensor("idxZero", 0, False, torch.int64)
    cases = [
        ("index_select(idxSource,0,idxVec)", x.index_select(0, ids)),
        ("idxSource.transpose(2,1).index_select(-1,idxVec)", x.transpose(2, 1).index_select(-1, ids)),
        ("idxSource.index_select(1,idxZero)", x.index_select(1, zero)),
        ("idxSource.index_select(0,idxEmpty)", x.index_select(0, empty)),
        ("idxSource.gather(1,idxG)", x.gather(1, g)),
        ("idxSource.take(idxFlat)", x.take(flat)),
        ("idxSource.take_along_dim(idxAlong,1)", x.take_along_dim(h, 1)),
        ("idxSource.take_along_dim(idxG)", x.take_along_dim(g)),
        ("idxSource[idxRows,idxCols]", x[a, b]),
        ("idxSource[idxScalar]", x[scalar]),
        ("idxSource[idxMask]", x[mask]),
        ("idxSource[idxEmpty]", x[empty]),
        ("idxSource[idxRows]", x[a]),
        ("idxSource.masked_select(idxTiny)", x.masked_select(tiny)),
        ("idxSource.masked_select(idxSource > 0)", x.masked_select(x > 0)),
    ]
    loss = 0
    parts = []
    for n, (expr, ref) in enumerate(cases):
        var = f"idxResult{n}"
        s.line(f"var {var} = {expr};")
        s.check(f"index {n}", var, ref)
        loss += ref.square().sum()
        parts.append(var + ".square().sum()")
    loss.backward()
    s.line("(" + " + ".join(parts) + ").backward();")
    s.check("index grad", "idxSource.grad", x.grad)
    s.check("index nonzero", "idxMask.nonzero()", mask.nonzero())
    s.check("index argwhere", "argwhere(idxSource.tanh() < 0)", (x.tanh() < 0).argwhere())
    s.check("index where", "where(idxMask)[1]", torch.where(mask)[1])
    s.check("index scalar nonzero", "idxScalar.nonzero()", scalar.nonzero())
    y = x.detach().clone()
    y[mask] = 9
    y.index_put_((a, b), x[0, 0].detach(), accumulate=True)
    s.line("var idxCopy = idxSource.detach().clone();")
    s.line("idxCopy[idxMask] = tensor(9.0f);")
    s.line("idxCopy.index_put_(idxSource.detach()[0,0], new Tensor[] { idxRows, idxCols }, accumulate:true);")
    s.check("index put", "idxCopy", y)
    for dtype in (*PRIMITIVES, torch.float16, torch.bfloat16):
        tag = "indexTest" + str(dtype).split(".")[-1]
        v = s.tensor(tag, [[1, 0, 2], [3, 4, 5]], False, dtype)
        s.check(tag, f"{tag}.t()[idxVec]", v.t()[ids])


def feature_norms(s):
    # Exact binary inputs keep the independent FP32 comparisons sensitive
    # to a second normalization of a partial chunk or incorrect row stride.
    for width in (7, 1536, 2051):
        name = f"fn{width}"
        x = s.tensor(name + "X", (torch.arange(2*width).reshape(2, width) % 11 - 5) / 16, False)
        w = s.tensor(name + "W", (torch.arange(width) % 5 + 1) / 8, False)
        b = s.tensor(name + "B", (torch.arange(width) % 7 - 3) / 8, False)
        r = s.tensor(name + "R", (torch.arange(2*width).reshape(2, width) % 7 - 3) / 16, False)
        args = f"{name}X,new long[] {{ {width} }}"
        for suffix, expr, ref in [
            ("layer", f"layer_norm({args},{name}W,{name}B)", F.layer_norm(x, (width,), w, b)),
            ("lw", f"layer_norm({args},{name}W)", F.layer_norm(x, (width,), w)),
            ("plain", f"layer_norm({args})", F.layer_norm(x, (width,))),
            ("rms", f"rms_norm({args},{name}W)", F.rms_norm(x, (width,), w)),
            ("rp", f"rms_norm({args})", F.rms_norm(x, (width,))),
            ("add", f"add_rms_norm({name}X,{name}R,new long[] {{ {width} }},{name}W,out Tensor {name}S)",
             F.rms_norm(x + r, (width,), w, 1e-6)),
        ]:
            s.check(name + suffix, "nn.functional." + expr, ref)
        s.check(name + " sum", name + "S", x + r)
    for dtype, tag in [(torch.half, "fnHalf"), (torch.bfloat16, "fnBf")]:
        x = s.tensor(tag + "X", torch.arange(18).view(3, 6) / 8, False, dtype)
        w = s.tensor(tag + "W", torch.arange(6) / 4, False, dtype)
        s.check(tag + " rms", f"nn.functional.rms_norm({tag}X,new long[] {{6}},{tag}W)",
                F.rms_norm(x, (6,), w))
        s.check(tag + " layer", f"nn.functional.layer_norm({tag}X,new long[] {{6}},{tag}W)",
                F.layer_norm(x, (6,), w))
    a = s.tensor("fnTrainX", [[-1, 3, 2], [2, 4, -3]])
    b = s.tensor("fnTrainR", [[2, 3, 0], [1, 0, -1]])
    c = s.tensor("fnTrainW", [0.5, 2, 1])
    ref = F.rms_norm(a+b, (3,), c, eps=1e-6)
    (ref.square().sum() + (a+b).mean()).backward()
    s.line("var fnTrainY = nn.functional.add_rms_norm(fnTrainX,fnTrainR,new long[] {3},fnTrainW,out Tensor fnTrainS);")
    s.line("(fnTrainY.square().sum() + fnTrainS.mean()).backward();")
    for prefix, value in [("X", a), ("R", b), ("W", c)]:
        s.check("residual norm grad " + prefix, f"fnTrain{prefix}.grad", value.grad)


def embeddings(s):
    data = torch.tensor([[3., 4., 0.], [-2., 1., -3.], [2., -1., 0.], [0., 3., -4.]])
    ids = s.tensor("emIds", [[3, 1, 1], [0, 1, 3]], False, torch.int64)
    token = s.tensor("emToken", 2, False, torch.int32)
    blank = s.tensor("emEmpty", torch.empty(2, 0), False, torch.int64)
    for suffix, scale, p in [("Plain", False, 2.0), ("Freq", True, 2.0), ("L1", True, 1.0)]:
        tag = "em" + suffix
        w = s.tensor(tag + "W", data, False)
        module = torch.nn.Embedding.from_pretrained(w, freeze=False, padding_idx=-1, max_norm=1.5,
                                                    norm_type=p, scale_grad_by_freq=scale)
        y = module(ids)
        z = module(token)
        (y.square().sum() + z.sum()).backward()
        s.line(f"var {tag} = nn.Embedding_from_pretrained({tag}W, freeze:false, padding_idx:-1, "
               f"max_norm:1.5, norm_type:{p}, scale_grad_by_freq:{str(scale).lower()});")
        s.line(f"var {tag}Y = {tag}.forward(emIds);")
        s.line(f"var {tag}Z = {tag}.call(emToken);")
        s.line(f"({tag}Y.square().sum() + {tag}Z.sum()).backward();")
        s.check(tag, tag + "Y", y)
        s.check(tag + " scalar", tag + "Z", z)
        s.check(tag + " weight", tag + ".weight", module.weight)
        s.check(tag + " shared", tag + "W", w)
        s.check(tag + " grad", tag + ".weight.grad", module.weight.grad)
        s.check(tag + " empty", tag + ".forward(emEmpty)", module(blank))
    for dtype in (torch.float16, torch.bfloat16, torch.float64):
        tag = "em" + str(dtype).split(".")[-1]
        w = s.tensor(tag + "Table", data, True, dtype)
        y = F.embedding(ids.t(), w, padding_idx=1, scale_grad_by_freq=True)
        y.sum().backward()
        s.line(f"var {tag}Result = nn.functional.embedding(emIds.t(),{tag}Table,padding_idx:1,scale_grad_by_freq:true);")
        s.line(f"{tag}Result.sum().backward();")
        s.check(tag + " forward", tag + "Result", y)
        s.check(tag + " grad", tag + "Table.grad", w.grad)


def gated_activations(s):
    x = s.tensor("ax", torch.linspace(-4, 4, 48).reshape(2, 4, 6))
    u = s.tensor("au", torch.linspace(-1, 1, 6))
    f = F.silu(x) * u
    g = F.glu(x, 1)
    m = F.mish(x)
    z = F.logsigmoid(x)
    s.line("var agate = nn.functional.silu_mul(ax,au);")
    s.line("var aglu = nn.GLU(1).call(ax);")
    s.line("var amish = nn.Mish().call(ax);")
    s.line("var alogsig = nn.LogSigmoid().call(ax);")
    s.line("var ac = agate.square().mean() + aglu.sum() + amish.sum() + alogsig.sum() + nn.SiLU().call(ax).sum();")
    s.line("ac.backward();")
    (f.square().mean() + g.sum() + m.sum() + z.sum() + F.silu(x).sum()).backward()
    for key, value in [("agate", f), ("aglu", g), ("amish", m), ("alogsig", z), ("ax.grad", x.grad), ("au.grad", u.grad)]:
        s.check("gated_" + key, key, value)
    s.check("silu_inplace", "nn.functional.SiLU(ax.detach().clone(),inplace:true)", F.silu(x))
    s.check("silu_tied", "nn.functional.silu_mul(ax,ax)", F.silu(x) * x)
    for i, dt in enumerate([torch.float64, torch.float16, torch.bfloat16]):
        a = s.tensor(f"actft{i}", [[-11, -3.5, 0, 1.5, 6, 21]], False, dt)
        s.check(f"fused_ft{i}", f"nn.functional.silu_mul(actft{i},actft{i})",
                (F.silu(a if i == 0 else a.float()) * a).to(dt))
        s.check(f"silu_ft{i}", f"actft{i}.silu()", F.silu(a))


def arg_reductions(s):
    x = s.tensor("argx", torch.arange(6*7*9).remainder(13).reshape(6, 7, 9))
    s.line("var argview = argx.transpose(0,2).narrow(2,1,5).square();")
    view = x.transpose(0,2).narrow(2,1,5).square()
    for k, op in enumerate(("argmin", "argmax")):
        fn = getattr(torch, op)
        s.check("all_" + op, f"{op}(argview)", fn(view))
        for d in (0, 1, -1):
            s.check(f"{op}_{d}", f"argview.{op}({d},keepdim:true)", fn(view, d, keepdim=True))
        s.check(f"{op}_scalar", f"argx[0,0,0].{op}(0,true)", fn(x[0,0,0], 0, keepdim=True))
    for i, dt in enumerate((torch.float64, torch.float16, torch.bfloat16, torch.int8, torch.int64)):
        q = s.tensor(f"argt{i}", [[1, 5, 5, -1], [-3, -3, 1, 1]], False, dt)
        s.check(f"arg_typed_{i}", f"argmax(argt{i}, -1)", q.argmax(-1))
        s.check(f"arg_min_typed_{i}", f"argt{i}.argmin(0)", q.argmin(0))
    z = s.tensor("argbig", [2**54, 2**54+1, 2**54+1], False, torch.int64)
    s.check("index_exact", "argbig.argmax()", z.argmax())


def rotary(s):
    def reference(t, c, sn):
        a, b = t.chunk(2, -1)
        return torch.cat((a*c - b*sn, a*sn + b*c), -1)

    q = s.tensor("rotQ", torch.linspace(-2, 2, 2*3*5*14).view(2,3,5,14))
    c = s.tensor("rotC", torch.randn(13,7))
    sn = s.tensor("rotS", torch.randn(13,7))
    y = reference(q,c[7:12],sn[7:12])
    (y * y).mean().backward()
    s.line("var rotY = nn.functional.rotary_embedding(rotQ,rotC,rotS,offset:7);")
    s.line("rotY.square().mean().backward();")
    s.check("rotary_train", "rotY", y)
    for name, grad in [("rotQ", q.grad), ("rotC", c.grad), ("rotS", sn.grad)]:
        s.check(name + "_grad", name + ".grad", grad)
    s.line("nn.functional.rotary_tables(23, 14, out Tensor rotCos, out Tensor rotSin, theta:5000);")
    angles = torch.arange(23).double()[:,None] * (5000. ** (-torch.arange(7).double() / 7.))
    for i, dt in enumerate((torch.float32, torch.float16, torch.bfloat16)):
        x = s.tensor(f"rotX{i}", torch.rand(2, 5, 14)-.5, False, dt)
        r = reference(x.float(),angles[18:].cos().float(),angles[18:].sin().float()).to(dt)
        s.check(f"rotary_eval{i}", f"nn.functional.rotary_embedding(rotX{i},rotCos,rotSin,18)", r)
    s.check("rot_zero", "nn.functional.rotary_embedding(rotX0.narrow(1,0,0),rotCos,rotSin,23)",
            torch.empty(2,0,14))


def cache_attention(s):
    s.line("var kvStore = new nn.KVCache(11);")
    keys, vals = [], []
    for i, n in enumerate((3, 1, 2, 5)):
        k = s.tensor(f"kvK{i}", torch.randn(2, 2, n, 8), False)
        v = s.tensor(f"kvV{i}", torch.randn(2, 2, n, 5), False)
        q = s.tensor(f"kvQ{i}", torch.randn(2, 8, 1, 8), False)
        keys.append(k)
        vals.append(v)
        full_k = torch.cat(keys, -2)
        full_v = torch.cat(vals, -2)
        s.line(f"kvStore.append(kvK{i},kvV{i});")
        out = F.scaled_dot_product_attention(q, full_k, full_v, enable_gqa=True)
        s.check(f"cached_{i}", f"nn.functional.scaled_dot_product_attention(kvQ{i},kvStore.keys,kvStore.values,enable_gqa:true)", out)
    s.check("full_key_cache", "kvStore.keys", full_k)
    s.check("full_value_cache", "kvStore.values", full_v)
    s.line("kvStore.clear(); kvStore.append(kvK1,kvV1);")
    s.check("reused_key_cache", "kvStore.keys", keys[1])
    s.check("reused_value_cache", "kvStore.values", vals[1])


def reverse_derivatives(s):
    x = s.tensor("adX", [[0.4, -0.9, 1.2], [1.1, 0.7, -0.8]])
    w = s.tensor("adW", [[-0.2, 0.1], [0.7, 0.2], [-0.5, 0.9]])
    v = s.tensor("adV", [[0.2, -0.3], [1.7, 0.9]])
    a = x @ w
    b = torch.softmax(a, 1)
    c = (b.square() + a.sin() * a.tanh()).sum()
    d = torch.autograd.grad([c, a, c], [x, w, a, x, v], [None, v, None], retain_graph=True,
                            create_graph=True, allow_unused=True)
    s.line("var adA = adX.matmul(adW); var adB = adA.softmax(1);")
    s.line("var adC = (adB.square() + adA.sin() * adA.tanh()).sum();")
    s.line("var adD = autograd.grad(new Tensor[] {adC,adA,adC}, new Tensor[] {adX,adW,adA,adX,adV}, "
           "new Tensor[] {null,adV,null}, retain_graph:true, create_graph:true, allow_unused:true);")
    s.line('if (adD[4] is not null || adX.grad is not null) throw new Exception("unused input or accumulation");')
    h = torch.autograd.grad(d[0].square().sum() + d[1].square().sum(), [x, w, v])
    s.line("var adH = autograd.grad(new Tensor[] {adD[0].square().sum() + adD[1].square().sum()}, "
           "new Tensor[] {adX, adW, adV});")
    for name, derivatives in [("adD", d[:4]), ("adH", h)]:
        for i, derivative in enumerate(derivatives):
            s.check(f"{name}{i}", f"{name}[{i}]", derivative)

    y = s.tensor("adY", [[-0.4, 0.9, -1.3], [0.7, -1.1, 0.5], [0.9, -0.9, 1.2]])
    index = s.tensor("adIndex", [1, 0, 1, 2], grad=False, dtype=torch.int64)
    r = torch.index_select(y, 0, index)[:, ::2]
    t = r.square().sum() + F.silu(y[0]).sum() + y.relu().sum() + y.abs().sum()
    dy = torch.autograd.grad(t, y, create_graph=True, retain_graph=True)[0]
    hy = torch.autograd.grad(dy.sum(), y)[0]
    s.line("var adR = adY.index_select(0,adIndex).slice(1,0,3,2);")
    s.line("var adT = adR.square().sum() + adY[0].silu().sum() + adY.relu().sum() + adY.abs().sum();")
    s.line("var adDy = autograd.grad(new Tensor[] {adT}, new Tensor[] {adY}, "
           "create_graph:true, retain_graph:true)[0];")
    s.line("var adHy = autograd.grad(new Tensor[] {adDy.sum()}, new Tensor[] {adY})[0];")
    s.check("indexed_dy", "adDy", dy)
    s.check("indexed_hy", "adHy", hy)
    u = s.tensor("adU", [[1.0000000001, -0.5], [1.0000000002, 3]], dtype=torch.float64)
    u[0].square().sum().backward()
    s.line("adU[0].square().sum().backward();")
    s.check("double_slice_gradient", "adU.grad", u.grad)


def dimension_reductions(s):
    x = s.tensor("redX", torch.arange(120, dtype=torch.float32).view(2, 3, 4, 5) / 16 - 3)
    y = x.transpose(0, 2)
    s.line("var redY = redX.transpose(0, 2);")
    s.check("sum-zero-is-axis", "redX.sum(0)", x.sum(0))
    s.check("static-sum-zero", "sum(redX, 0)", x.sum(0))
    s.check("sum-two", "redY.sum(2, 0)", y.sum((2, 0)))
    s.check("sum-three", "redY.sum(1, -1, 0, true)", y.sum((1, -1, 0), keepdim=True))
    s.check("sum-span", "sum(redY, new long[] { 1, 2, 3 }.AsSpan())", y.sum((1, 2, 3)))
    s.check("sum-all-keep", "redY.sum(new long[0], true)", y.sum((), keepdim=True))
    s.check("sum-explicit-double", "redX.sum(type: float64)", x.sum(dtype=torch.float64))
    s.check("mean-two", "mean(redY, new long[] { 0, -2 })", y.mean((0, -2)))
    s.check("mean-double", "redY.mean(new long[] { 1, 3 }, true, float64)",
            y.mean((1, 3), keepdim=True, dtype=torch.float64))
    s.check("sum-half-rows", "redY.half().sum(new long[] { 1, -1 })", y.half().sum((1, -1)))
    s.check("sum-bfloat-upcast", "redY.bfloat16().sum(-1, 0, type: float32)",
            y.bfloat16().sum((-1, 0), dtype=torch.float32))
    loss = y.sum((2, 0)).square().mean() + y.mean((1, 3), keepdim=True).sum()
    loss.backward()
    s.line("redY.sum(2, 0).square().mean().add(redY.mean(new long[] {1, 3}, true).sum()).backward();")
    s.check("sum-mean-grad", "redX.grad", x.grad)
    z = s.tensor("redBig", [[2**54+1, 3, -7], [5, -9, 12]], False, torch.int64)
    s.check("sum-int64-row", "redBig.sum(1)", z.sum(1))
    s.check("sum-int32", "redBig.sum(type: int32)", z.sum(dtype=torch.int32))
    s.check("mean-numeric", "redBig.mean(1, true, float64)", z.mean(1, True, dtype=torch.float64))
    small = s.tensor("redShort", [[120, 30], [58, -12]], False, torch.int8)
    s.check("sum-promote", "redShort.sum(0)", small.sum(0))
    s.check("sum-signed-byte", "redShort.sum(1, type: int8)", small.sum(1, dtype=torch.int8))
    b = s.tensor("redMask", [[True, True], [False, False]], False, torch.bool)
    s.check("sum-mask-bool", "redMask.sum(1, type: ScalarType.Bool)", b.sum(1, dtype=torch.bool))
    s.check("sum-mask", "redMask.sum(0)", b.sum(0))
    scalar = s.tensor("redScalar", 3.5, False)
    s.check("sum-scalar", "redScalar.sum(new long[] {-1}, true)", scalar.sum((-1,), keepdim=True))
    s.check("sum-empty", "zeros(3, 0, 2).sum(1, 2, true)", torch.zeros(3, 0, 2).sum((1, 2), True))
    s.check("sum-empty-outer", "zeros(0, 3, 2).sum(1, 2)", torch.zeros(0, 3, 2).sum((1, 2)))


def extreme_values(s):
    x = s.tensor("exInput", [[[-9, 4, 3, 4], [-9, 4, 2, 1], [-2, 1, 3, 1]],
                             [[-9, 3, 3, 2], [0, 5, 5, 0], [4, 4, 0, 0]]])
    y = x.transpose(0, 1)
    s.line("var exView = exInput.transpose(0, 1);")
    maxima = y.max(1, keepdim=True)
    minima = y.min(-1)
    s.line("var exPair = max(exView, 1, keepdim: true);")
    s.line("var (exMin, exIndex) = exView.min(-1);")
    s.check("max-values", "exPair.values", maxima.values)
    s.check("max-indexes", "exPair.indexes", maxima.indices)
    s.check("min-values", "exMin", minima.values)
    s.check("min-indexes", "exIndex", minima.indices)
    s.check("max-global", "max(exView)", y.max())
    s.check("min-global", "exInput.min()", x.min())
    s.check("max-tuple-direct", "exView.max(-1).Item1", y.max(-1).values)
    s.check("aminmax-min", "aminmax(exView, -2).min", torch.aminmax(y, dim=-2).min)
    s.check("aminmax-max", "exView.aminmax(keepdim: true).max", torch.aminmax(y, keepdim=True).max)
    reduced = torch.amax(y, (0, -1), keepdim=True)
    s.line("var exMany = exView.amax(new long[] { 0, -1 }, true);")
    s.check("amax-many", "exMany", reduced)
    s.check("amin-many", "exView.amin(0, 1)", y.amin((0, 1)))
    s.check("amax-all", "exView.amax()", y.amax())
    s.check("amin-span", "amin(exView, new long[] { 1 }.AsSpan())", y.amin(1))
    loss = maxima.values.sum() + minima.values.sum() + y.max() + x.min() + reduced.sum()
    loss.backward()
    s.line("(exPair.values.sum() + exMin.sum() + exView.max() + exInput.min() + exMany.sum()).backward();")
    s.check("max-min-grad", "exInput.grad", x.grad)
    a = s.tensor("exA", [[-2, 2, 4], [1, 2, 0]])
    b = s.tensor("exB", [[1, 2, -1]])
    s.check("max-broadcast", "maximum(exA, exB)", torch.maximum(a, b))
    s.check("min-broadcast", "exA.min(exB)", torch.minimum(a, b))
    (torch.maximum(a, b) * 2 + torch.minimum(a, b)).sum().backward()
    s.line("(exA.maximum(exB) * 2.0f + minimum(exA, exB)).sum().backward();")
    s.check("max-broadcast-grad-a", "exA.grad", a.grad)
    s.check("max-broadcast-grad-b", "exB.grad", b.grad)
    for i, dtype in enumerate((torch.int64, torch.int32, torch.int16, torch.bool, torch.float16,
                               torch.bfloat16, torch.float64)):
        v = f"exType{i}"
        offset = 2**54 if i == 0 else 0
        source = s.tensor(v, [[offset+1, offset+3, offset+2], [0, 0, 1]], False, dtype)
        s.check(f"max-typed-{i}", v+".max(1).values", source.max(1).values)
        s.check(f"min-index-typed-{i}", v+".min(1).indexes", source.min(1).indices)
        s.check(f"min-typed-{i}", v+".amin(1)", source.amin(1))


def cumulative_scans(s):
    x = s.tensor("scX", [[2, 0, 3, -1], [0, -1, 0, 0.5], [1, 1.5, -2, 0.25]])
    s.check("prod-axis0", "scX.prod(0)", x.prod(0))
    s.check("prod-all", "prod(scX)", x.prod())
    s.check("prod-preserve", "prod(scX, -1, true)", x.prod(-1, True))
    s.check("scan-sum0", "cumsum(scX, 0)", x.cumsum(0))
    s.check("scan-product", "cumprod(scX, -1)", x.cumprod(-1))
    s.check("scan-cast", "scX.half().cumprod(0, type: float32)", x.half().cumprod(0, dtype=torch.float32))
    s.check("scan-log", "logcumsumexp(scX.t(), 0)", x.t().logcumsumexp(0))
    s.check("scan-double", "scX.cumsum(1, float64)", x.cumsum(1, dtype=torch.float64))
    s.check("scan-all", "all(scX, -1, true)", x.all(-1, True))
    s.check("scan-any", "scX.any(0)", x.any(0))
    s.check("scan-count", "count_nonzero(scX, new long[] { 0, 1 })", torch.count_nonzero(x, (0, 1)))
    s.check("scan-mask", "scX.ge(0L).count_nonzero(new long[] { -1 })", torch.count_nonzero(x.ge(0), -1))
    loss = (x.prod(1).sum() + x.cumprod(-1).square().sum() + x.cumsum(0).square().sum()
            + x.logcumsumexp(1).square().sum())
    loss.backward()
    s.line("(scX.prod(1).sum() + scX.cumprod(-1).square().sum() + scX.cumsum(0).square().sum()"
           " + scX.logcumsumexp(1).square().sum()).backward();")
    s.check("scan-grad", "scX.grad", x.grad)
    w = s.tensor("scW", [[1.5, 0.25, -2.0], [0.5, -0.25, 1.25]])
    loss = w.prod(1).sum() + w.cumprod(1).sum() + w.logcumsumexp(1).sum()
    d = torch.autograd.grad(loss, [w], create_graph=True)[0]
    h = torch.autograd.grad(d.square().sum(), [w])[0]
    s.line("var scF = scW.prod(1).sum() + scW.cumprod(1).sum() + scW.logcumsumexp(1).sum();")
    s.line("var scD = autograd.grad(new Tensor[] {scF}, new Tensor[] {scW}, "
           "retain_graph:true, create_graph:true)[0];")
    s.check("scan-d", "scD", d)
    s.check("scan-h", "autograd.grad(new Tensor[] {scD.square().sum()}, new Tensor[] {scW})[0]", h)
    v = s.tensor("scV", (torch.arange(134).view(2, 67) % 3 - 1) / 32 + 1, False)
    s.check("scan-multiple-warps", "scV.cumprod(1)", v.cumprod(1))
    s.check("scan-log-large", "(scV * 1024).logcumsumexp(1)", (v * 1024).logcumsumexp(1))
    s.check("scan-truth-long", "scV.all(1)", v.all(1))
    s.check("scan-sum-long", "scV.bfloat16().cumsum(1)", v.bfloat16().cumsum(1))
    a = s.tensor("scInts", [[2**55+3, -4, 2], [0, -2, 9]], False, torch.int64)
    s.check("scan-int", "scInts.cumsum(1)", a.cumsum(1))
    s.check("scan-prod-int", "scInts.cumprod(1)", a.cumprod(1))
    s.check("prod-int", "scInts.prod(-1)", a.prod(-1))
    b = s.tensor("scBytes", [[1, 0, 1], [2, 7, 255]], False, torch.uint8)
    s.check("scan-byte", "scBytes.all(1)", b.all(1))
    s.check("scan-any-byte", "any(scBytes)", b.any())
    s.check("scan-uint8", "scBytes.cumsum(1, ScalarType.Byte)", b.cumsum(1, dtype=torch.uint8))
    s.check("scan-empty", "zeros(3,0).cumprod(1)", torch.zeros(3, 0).cumprod(1))
    s.check("prod-empty", "zeros(3,0).prod(1)", torch.zeros(3, 0).prod(1))
    s.check("all-empty", "zeros(3,0).all(1)", torch.zeros(3, 0).all(1))
    s.check("any-empty", "zeros(3,0).any(0)", torch.zeros(3, 0).any(0))


def silu_projections(s):
    x = s.tensor("sjX", torch.arange(18, dtype=torch.float32).reshape(2, 3, 3)/8 - 1)
    w = s.tensor("sjW", torch.arange(30, dtype=torch.float32).reshape(10, 3)/16 - 0.75)
    def reference(data, weights):
        gate, up = weights.chunk(2, 0)
        return F.silu(F.linear(data, gate)) * F.linear(data, up)
    expected = reference(x, w)
    s.line("var sjY = nn.functional.silu_projection(sjX, sjW);")
    s.check("silu-projection-training", "sjY", expected)
    s.line("sjY.square().sum().backward();")
    expected.square().sum().backward()
    s.check("silu-projection-input-grad", "sjX.grad", x.grad)
    s.check("silu-projection-shared-weight-grad", "sjW.grad", w.grad)
    s.check("silu-projection-packed", "nn.functional.silu_projection(sjX.detach(), sjW.detach())", expected)
    s.check("silu-projection-unpacked",
            "nn.functional.silu_projection(sjX.detach(),sjW.detach().narrow(0,0,5),sjW.detach().narrow(0,5,5))",
            expected)
    s.check("silu-projection-stride", "nn.functional.silu_projection(sjX.detach().transpose(1,2),sjW.detach())",
            reference(x.transpose(1, 2), w))
    s.check("silu-projection-empty", "nn.functional.silu_projection(zeros(2,0),zeros(6,0))",
            reference(torch.zeros(2, 0), torch.zeros(6, 0)))


def ranking(s):
    x = s.tensor("rkX", ((torch.arange(3 * 67) * 37) % 211 - 100).reshape(3, 67))
    for k in (0, 1, 8, 9, 32, 33, 67):
        pair = x.topk(k, largest=k % 2 == 0)
        s.line(f"var rkP{k} = topk(rkX, {k}, largest: {str(k % 2 == 0).lower()});")
        s.check(f"prefix{k}", f"rkP{k}.values", pair.values)
        s.check(f"prefix-id{k}", f"rkP{k}.indices", pair.indices)
    t = x.t()
    s.line("var rkView = rkX.t();")
    third = t.kthvalue(3, dim=0, keepdim=True)
    last = t.kthvalue(65, dim=0, keepdim=False)
    order = t.sort(dim=0, descending=True, stable=True)
    s.line("var rkHead = kthvalue(rkView, 3, 0, keepdim: true);")
    s.line("var rkTail = rkView.kthvalue(65, 0);")
    s.line("var rkOrder = rkView.sort(0, descending: true, stable: true);")
    s.check("third", "rkHead.values", third.values)
    s.check("third-ids", "rkHead.indices", third.indices)
    s.check("last3", "rkTail.values", last.values)
    s.check("last3-ids", "rkTail.indices", last.indices)
    s.check("sort-stride", "rkOrder.Values", order.values)
    s.check("sort-stride-ids", "rkOrder.Indices", order.indices)
    loss = (x.topk(9, largest=False).values.square().sum() + third.values.sum() * 7
            + order.values[9].sum() + last.values.sum())
    s.line("(rkP9.values.square().sum() + rkHead.values.sum() * 7.0f + rkOrder.Values[9].sum() + rkTail.values.sum()).backward();")
    loss.backward()
    s.check("rank-gradient", "rkX.grad", x.grad)
    z = s.tensor("rkTies", [[i % 7 for i in range(63)], [5] * 63], False, torch.bfloat16)
    s.check("sort-stable-bf16", "sort(rkTies, stable: true).indices", z.argsort(stable=True))
    s.check("sort-reverse", "argsort(rkTies, 1, true, true)", z.argsort(dim=1, descending=True, stable=True))
    s.check("sort-nonlast", "msort(rkTies)", torch.msort(z))
    q = s.tensor("rkLong", [[2**55 + 9, 2**55, 2**55 - 1], [-1, 8, 3]], False, torch.int64)
    s.check("topk-int64", "rkLong.topk(2).indexes", q.topk(2).indices)
    s.check("kth-int64", "Tensor.kthvalue(rkLong, 2, null).values", q.kthvalue(2).values)
    d = s.tensor("rkDouble", [[5.0, 5.000000001, 4.0, -2.0]], False, torch.float64)
    s.check("sort-f64", "rkDouble.argsort()", d.argsort())
    b = s.tensor("rkBool", [[True, False, True], [False, False, True]], False, torch.bool)
    s.check("sort-bool", "rkBool.sort().Values", b.sort().values)
    scalar = s.tensor("rkZero", -2.0, False)
    s.check("topk-scalar", "rkZero.topk(0).values", scalar.topk(0).values)
    s.check("sort-empty-rank", "zeros(0,3,2).sort(0).Indices", torch.zeros(0, 3, 2).sort(0).indices)


def order_statistics(s):
    x = s.tensor("osX", [[4, 7, 3, 1, 8], [0, 2, 3, 5, -4], [6, -4, 1, 11, 14]])
    q = s.tensor("osQ", [0., .0625, .25, .5, .625, .75, .8, 1., .0625])
    sample = torch.quantile(x.t(), q, dim=0, keepdim=True)
    s.line("var osV = quantile(osX.t(), osQ, dim: 0, keepdim: true);")
    s.check("quantiles", "osV", sample)
    m = x.median(-1)
    s.line("var osMedian = osX.median(-1);")
    s.check("median-axis", "osMedian.values", m.values)
    s.check("median-axis-indices", "osMedian.indices", m.indices)
    (sample.square().sum() + x.median() + m.values.sum()).backward()
    s.line("(osV.square().sum() + median(osX) + osMedian.values.sum()).backward();")
    s.check("quantile-gradient", "osX.grad", x.grad)
    s.check("quantile-dq", "osQ.grad", q.grad)
    z = s.tensor("osZ", [[1, 2, 1, 3, 3, 1], [8, 8, 7, 11, 7, 12]])
    modes = z.mode()
    s.line("var osModes = mode(osZ);")
    s.check("modes", "osModes.values", modes.values)
    s.check("mode-indices", "osModes.indices", modes.indices)
    (z.median() + modes.values.sum()).backward()
    s.line("(osZ.median() + osModes.values.sum()).backward();")
    s.check("mode-gradient", "osZ.grad", z.grad)
    nan = float("nan")
    y = s.tensor("osY", [[nan, 2, nan, 7, 4], [nan] * 5, [-3, -1, nan, -1, 4]])
    p = s.tensor("osP", [.2, .5, .9])
    nq = torch.nanquantile(y, p, dim=-1)
    s.line("var osNQ = osY.nanquantile(osP);")
    s.check("nanquantiles", "osNQ", nq)
    s.check("nanquantile-axis", "osY.quantile(osP)", y.quantile(p, dim=-1))
    s.check("nanmedian", "nanmedian(osY)", y.nanmedian())
    s.check("median-nans", "osY.median()", y.median())
    s.check("nanmedian-row", "nanmedian(osY, 1, true).values", y.nanmedian(1, keepdim=True).values)
    (nq.sum() + y.nanmedian() + y.median()).backward()
    s.line("(osNQ.sum() + osY.nanmedian() + osY.median()).backward();")
    s.check("nan-gradient", "osY.grad", y.grad)
    s.check("nan-dq", "osP.grad", p.grad)
    f = s.tensor("osD", [[2.01, 2., 2.005, -4.5], [1., 2., 5., 7.]], dtype=torch.float64)
    r = s.tensor("osR", .77, dtype=torch.float64)
    v = torch.quantile(f, r, dim=-1)
    s.line("var osDV = quantile(osD, osR);")
    s.check("quantile-f64", "osDV", v)
    s.line("osDV.sum().backward();")
    v.sum().backward()
    s.check("quantile-f64-dx", "osD.grad", f.grad)
    s.check("quantile-f64-dq", "osR.grad", r.grad)
    i = s.tensor("osI", [[2**54, 2**54+1, 2**54+1, 2**54+4]], False, torch.int64)
    s.check("mode-int64", "osI.mode().values", i.mode().values)
    s.check("median-int64", "osI.median()", i.median())
    s.check("median-empty", "zeros(0).median()", torch.empty(0).median())


def expert_routing(s):
    x = s.tensor("rtX", torch.linspace(-1.0, 1.5, 24).reshape(2, 3, 4))
    w = s.tensor("rtW", torch.sin(torch.arange(4 * 35).reshape(4, 35) * .03125))
    pair = torch.topk(x @ w, 5)
    y = pair.values.softmax(-1)
    s.line("var rtTrain = nn.functional.moe_routing(rtX, rtW, 5);")
    s.check("route-train", "rtTrain.weights", y)
    s.check("route-train-index", "rtTrain.indices", pair.indices)
    y.square().sum().backward()
    s.line("rtTrain.weights.square().sum().backward();")
    s.check("route-grad-x", "rtX.grad", x.grad)
    s.check("route-grad-gate", "rtW.grad", w.grad)
    s.line("var rtEval = nn.functional.moe_routing(rtX.detach(), rtW.detach(), 5);")
    s.check("route-eval", "rtEval.weights", y)
    s.check("route-eval-index", "rtEval.indices", pair.indices)
    z = s.tensor("rtScores", (((torch.arange(257) * 101) % 257) / 64.0 + 1400).reshape(1, 257))
    for k in (1, 2, 7, 8, 9):
        values, indices = z.topk(k)
        weights = values.softmax(-1)
        s.line(f"var rt{k} = nn.functional.topk_softmax(rtScores, {k});")
        s.check(f"route-softmax{k}", f"rt{k}.weights", weights)
        s.check(f"route-softmax-index{k}", f"rt{k}.indices", indices)
    z.topk(7).values.softmax(-1).square().sum().backward()
    s.line("rt7.weights.square().sum().backward();")
    s.check("route-logit-grad", "rtScores.grad", z.grad)
    low = s.tensor("rtReduced", [[2.1, -1.0, 3.75, 4., 8.]], True, torch.bfloat16)
    low_weights = low.float().topk(3).values.softmax(-1)
    s.line("var rtLow = nn.functional.topk_softmax(rtReduced, 3);")
    s.check("route-low-weights", "rtLow.weights", low_weights)
    low_weights.square().sum().backward()
    s.line("rtLow.weights.square().sum().backward();")
    s.check("route-low-grad", "rtReduced.grad", low.grad)


def central_moments(s):
    x = s.tensor("cmX", (((torch.arange(120) * 7) % 31 - 13) / 8).reshape(2, 3, 4, 5))
    t = x.transpose(0, 2)
    s.line("var cmT = cmX.transpose(0, 2);")
    v, m = torch.var_mean(t, dim=(0, -2), keepdim=True)
    d, a = torch.std_mean(x, dim=(0, 1, -1), correction=0)
    s.line("var cmVM = var_mean(cmT, (0, -2), keepdim:true);")
    s.line("var (cmStd, cmMean) = cmX.std_mean((0, 1, -1), unbiased:false);")
    s.check("var-two", "cmVM.@var", v)
    s.check("var-mean-two", "cmVM.mean", m)
    s.check("std-three", "cmStd", d)
    s.check("std-mean-three", "cmMean", a)
    s.check("variance-all", "var_mean(cmX).var", torch.var(x))
    s.check("std-all", "cmT.std()", t.std())
    s.check("var-global-pop", "torch.var(cmT, false)", t.var(correction=0))
    s.check("var-span", "cmT.var_mean(new long[] { -2, 0 }.AsSpan()).std", t.var((-2, 0)))
    s.check("std-span", "std(cmX, new long[] { 0, 2 }.AsSpan(), type: float64)",
            x.double().std((0, 2)))
    s.check("var-half", "cmT.half().var(-1, false)", t.half().var(-1, correction=0))
    s.check("mean-bfloat", "cmT.bfloat16().std_mean(1).mean", t.bfloat16().mean(1))
    s.check("std-single-axis", "cmX.std(dim: 1, keepdim:true)", x.std(1, keepdim=True))
    s.line("(cmVM.var.square().sum() + cmVM.mean.sum() - cmStd.sum() + cmMean.sum()).backward();")
    (v.square().sum() + m.sum() - d.sum() + a.sum()).backward()
    s.check("moments-backward", "cmX.grad", x.grad)
    y = s.tensor("cmX2", [[65536., 65536.125, 65536.25], [5., 5., 5.]])
    sigma, mu = torch.std_mean(y, -1, correction=0)
    s.line("var cmP = std_mean(cmX2, -1, false);")
    s.check("shifted-std", "cmP.std", sigma)
    s.check("shifted-mean", "cmP.mean", mu)
    s.line("cmP.std.sum().backward();")
    sigma.sum().backward()
    s.check("constant-std-grad", "cmX2.grad", y.grad)
    f = s.tensor("cmF", [[1e10, 1e10 + 1., 1e10 + 2.], [1., 2., 3.]], dtype=torch.float64)
    s.check("var-double", "cmF.var(-1)", f.var(-1))
    s.check("std-double", "cmF.std(0)", f.std(0))
    r = s.tensor("cmR", torch.randn(2, 2051), grad=False)
    s.check("long-var", "cmR.var_mean(-1).var", r.var(-1))
    s.check("long-std", "cmR.std(-1)", r.std(-1))


def scatter_updates(s):
    x = s.tensor("scX", torch.randn(3, 4, 5))
    u = s.tensor("scU", torch.randn(3, 6, 5))
    ind = s.tensor("scI", [1, 1, 2, 3, 1, 2], False, torch.int64)
    ids = s.tensor("scIds", torch.arange(90).view(3, 6, 5) % 4, False, torch.int32)
    c = x.index_copy(1, ind, u)
    a = torch.index_add(x, 1, ind, u, alpha=-0.75)
    b = x.index_fill(1, ind, 9.5)
    d = torch.scatter(x, -2, ids, u)
    e = torch.scatter_add(x, 1, ids, u)
    s.line("var scC = scX.index_copy(1,scI,scU);")
    s.line("var scA = index_add(scX, 1,scI,scU,alpha:-0.75);")
    s.line("var scB = index_fill(scX,1,scI,9.5);")
    s.line("var scD = scatter(scX, -2,scIds,scU);")
    s.line("var scE = scatter_add(scX, 1,scIds,scU);")
    for name, value in zip("CABDE", [c, a, b, d, e]):
        s.check("update-" + name, "sc" + name, value)
    s.line("(scC.square() + scA.square() + scB + scD.square() + scE.square()).sum().backward();")
    (c.square() + a.square() + b + d.square() + e.square()).sum().backward()
    s.check("update-input-grad", "scX.grad", x.grad)
    s.check("update-src-grad", "scU.grad", u.grad)
    s.check("sc-prefix", "scX.scatter(1,scIds.narrow(2,1,3),scU)", x.scatter(1, ids[:, :, 1:4], u))
    s.check("sc-fill", "scX.scatter(1,scIds,-1)", x.scatter(1, ids, -1))
    s.check("sc-half", "scX.half().index_add(1,scI,scU.half())", x.half().index_add(1, ind, u.half()))
    for dtype, val in [(torch.float16, 2048), (torch.bfloat16, 256)]:
        key = "round" + str(val)
        f = s.tensor(key, [[[val], [1], [-val]]], False, dtype)
        i = s.tensor(key + "I", [0, 0, 0], False, torch.int64)
        z = torch.zeros_like(f)
        s.check(key + "-middle", f"zeros_like({key}).index_add(1,{key}I,{key})",
                z.index_add(1, i, f))
        s.check(key + "-edge", f"zeros_like({key}).transpose(0,1).index_add(0,{key}I,{key}.transpose(0,1))",
                z.transpose(0, 1).index_add(0, i, f.transpose(0, 1)))
        s.check(key + "-sc", f"zeros_like({key}).scatter_add(1,{key}I.reshape(1,3,1),{key})",
                z.scatter_add(1, i.reshape(1, 3, 1), f))
        s.check(key + "-ids32", f"zeros_like({key}).reshape(3).index_add(0,{key}I.to_type(int32),{key}.reshape(3))",
                z.view(3).index_add(0, i.int(), f.view(3)))
    s.check("sc-half-alpha", "scX.half().index_add(1,scI,scU.half(),alpha:-0.75)",
            x.half().index_add(1, ind, u.half(), alpha=-0.75))
    s.check("sc-bfloat-copy", "scX.bfloat16().index_copy(1,scI,scU.bfloat16())",
            x.bfloat16().index_copy(1, ind, u.bfloat16()))
    s.check("sc-double", "scX.to_type(float64).scatter_add(1,scIds,scU.to_type(float64))",
            x.double().scatter_add(1, ids, u.double()))
    for dtype in (torch.bool, torch.uint8, torch.int8, torch.int16, torch.int32, torch.int64):
        name = "sc" + str(dtype).split(".")[-1]
        data = torch.arange(9).view(3, 3)
        if dtype == torch.int64:
            data += 2 ** 54
        if dtype == torch.bool:
            data = data % 2
        t = s.tensor(name, data, False, dtype)
        s.check(name + "-copy", name + ".index_copy(0,tensor(new long[] { 2,1,0 })," + name + ".t())",
                t.index_copy(0, torch.tensor([2, 1, 0]), t.T))
        if dtype != torch.bool:
            s.check(name + "-add", name + ".index_add(1,tensor(new int[] { 2,1,1 })," + name + ".t(),alpha:2)",
                    t.index_add(1, torch.tensor([2, 1, 1], dtype=torch.int32), t.T, alpha=2))
    s.check("empty-update", "scX.index_add(1, tensor(new long[0]), scU.narrow(1,0,0))", x)
    s.line("var scMod = scX.detach().clone().transpose(1,2);")
    s.line("scMod.index_add_(2,scI,scU.detach().transpose(1,2),alpha:2);")
    ref = x.detach().clone().transpose(1, 2)
    ref.index_add_(2, ind, u.detach().transpose(1, 2), alpha=2)
    s.check("sc-alias", "scMod", ref)
    s.check("sc-negative-fill", "scMod.index_fill_(2,tensor(new long[] { -3,-1 }),4)",
            ref.index_fill_(2, torch.tensor([-3, -1]), 4))


def mixture_of_experts(s):
    n, d, f, h, e, k = 5, 7, 11, 9, 6, 3
    x = s.tensor("mx", torch.randn(n, d) * .3)
    weight = s.tensor("mw", torch.randn(n, k).softmax(-1))
    ids = s.tensor("mi", [[1, 2, 4], [2, 2, 4], [4, 2, 1], [1, 1, 4], [4, 1, 2]], False, torch.int64)
    gate = s.tensor("mg", torch.randn(e, d, f) * .3)
    up = s.tensor("mu", torch.randn(e, d, f) * .3)
    down = s.tensor("md", torch.randn(e, f, h) * .3)
    order = ids.flatten().argsort(stable=True)
    inverse = order.argsort().view(n, k)
    prefix = torch.cat([torch.zeros(1, dtype=torch.long), ids.flatten().bincount(minlength=e).cumsum(0)])
    packed = x.index_select(0, order // k)
    s.line("var mb = nn.functional.moe_token_permute(mx.detach(), mi, 6);")
    s.check("packed-input", "mb.tokens", packed)
    s.check("packed-position", "mb.restore", inverse)
    s.check("packed-offsets", "mb.offsets", prefix)
    s.check("packed-inverse", "nn.functional.moe_token_unpermute(mb.tokens, mb.restore, mw.detach())",
            x * weight.sum(-1, keepdim=True))
    # Independent dense formulation computes every expert output, including
    # those with no assignments, then gathers slots in the given order.
    dense = (F.silu(x @ gate) * (x @ up)) @ down
    y = (dense[ids, torch.arange(n)[:, None]] * weight.unsqueeze(-1)).sum(1)
    s.check("one-expert", "nn.functional.moe_expert_ffn(mx,mg[1],mu[1],md[1])", dense[1])
    s.line("var my = nn.functional.moe_experts(mx, mw, mi, mg, mu, md);")
    s.check("expert-output", "my", y)
    s.line("my.square().sum().backward();")
    y.square().sum().backward()
    for name, t in zip("xwgud", [x, weight, gate, up, down]):
        s.check("expert-grad-" + name, "m" + name + ".grad", t.grad)
    s.check("expert-inference",
            "nn.functional.moe_experts(mx.detach(),mw.detach(),mi,mg.detach(),mu.detach(),md.detach())", y)
    s.check("expert-strided",
            "nn.functional.moe_experts(mx.detach(),mw.detach(),mi,mg.detach(),mu.detach(),md.detach().transpose(1,2).contiguous().transpose(1,2))", y)
    s.check("expert-empty", "nn.functional.moe_experts(mx.narrow(0,0,0),mw.narrow(0,0,0),mi.narrow(0,0,0),mg,mu,md)",
            torch.empty(0, h))


def axis_joins(s):
    x = s.tensor("axisX", torch.randn(4,6,8))
    y = s.tensor("axisY", torch.randn(4,6,8))
    a = s.tensor("axisA", torch.randn(6))
    b = s.tensor("axisB", torch.randn(6))
    c = s.tensor("axisC", torch.tensor(-1.25))
    idx = s.tensor("axisIds", [2, -1, 3], False, torch.int64)
    for name, fun in (("hstack", torch.hstack), ("vstack", torch.vstack),
                      ("row_stack", torch.vstack), ("column_stack", torch.column_stack),
                      ("dstack", torch.dstack)):
        s.check(name+"-1d", f"{name}(axisA,axisB)", fun((a,b)))
        s.check(name+"-3d", f"{name}(axisX,axisY)", fun((x,y)))
    for rank, fun in [(1,torch.atleast_1d),(2,torch.atleast_2d),(3,torch.atleast_3d)]:
        s.check("scalar-rank-"+str(rank), f"axisC.atleast_{rank}d()", fun(c))
        s.check("matrix-rank-"+str(rank), f"axisX[0].atleast_{rank}d()", fun(x[0]))
    block = torch.block_diag(a,b,c,x[0])
    s.line("var axisBlock = block_diag(axisA,axisB,axisC,axisX[0]);")
    s.check("block-diagonal", "axisBlock", block)
    s.check("empty-diagonal", "block_diag()", torch.block_diag())
    s.check("split-vector", "hsplit(axisA,2)[1]", torch.hsplit(a,2)[1])
    for name, axis, size in (("vsplit",0,2), ("hsplit",1,3), ("dsplit",2,4)):
        s.check(name, f"{name}(axisX,{size})[1]", torch.tensor_split(x,size,axis)[1])
        s.check(name+"-index", f"axisY.{name}(axisIds)[1]", torch.tensor_split(y,idx,axis)[1])
        s.check(name+"-reverse", f"axisY.{name}(new long[] {{2,-1,3}})[2]", torch.tensor_split(y,idx,axis)[2])
    s.check("depth-tuple", "dsplit(axisY,(1L,2L,4L))[2]", torch.dsplit(y,(1,2,4))[2])
    s.check("horizontal-tuple", "hsplit(axisY,(1L,3L))[1]", torch.hsplit(y,(1,3))[1])
    s.check("split-scalar", "tensor_split(axisX,tensor(3L),0)[1]", torch.tensor_split(x,3,0)[1])
    s.check("split-rejoin", "cat(axisX.split(2,-1),-1)", x)
    s.check("join-reversed", "cat(new Tensor[] {axisX.transpose(0,1),axisY.transpose(0,1)},-1)",
            torch.cat((x.transpose(0,1), y.transpose(0,1)), -1))
    s.check("join-broadcast", "cat(new Tensor[] {axisX,axisY[0].expand(4,6,8)},1)",
            torch.cat((x,y[0].expand_as(x)),1))
    loss = block.square().sum() + torch.column_stack((a,b,a)).mean() + torch.dstack((x,y)).mean()
    loss.backward()
    s.line("(axisBlock.square().sum()+column_stack(axisA,axisB,axisA).mean()+dstack(axisX,axisY).mean()).backward();")
    for tag, value in zip("XYABC", [x,y,a,b,c]):
        s.check("axis-grad-"+tag, f"axis{tag}.grad", value.grad)


def attention_scale(s):
    q = s.tensor("scaleQ", torch.randn(2,4,3,11) * .5)
    k = s.tensor("scaleK", torch.randn(2,2,7,11) * .5)
    v = s.tensor("scaleV", torch.randn(2,2,7,5) * .5)
    for i, scale in enumerate((0.0, -0.25, .375)):
        with torch.nn.attention.sdpa_kernel(torch.nn.attention.SDPBackend.MATH):
            result = F.scaled_dot_product_attention(q,k,v,is_causal=True,enable_gqa=True,scale=scale)
        expr = f"nn.functional.scaled_dot_product_attention(scaleQ,scaleK,scaleV,is_causal:true,enable_gqa:true,scale:{scale})"
        s.line("using (no_grad()) {")
        s.check("custom-inference-"+str(i), expr, result)
        s.line("}")
    s.line(f"var scaleOut = {expr};")
    s.check("custom-graph", "scaleOut", result)
    result.square().sum().backward()
    s.line("scaleOut.square().sum().backward();")
    for tag, value in zip("QKV", [q,k,v]):
        s.check("scale-grad-"+tag, f"scale{tag}.grad", value.grad)


def latent_attention(s):
    # Independent split-score oracle for tile-rs examples 19-22. The rotary
    # suffix contributes to scores, never to the default sqrt denominator.
    b, h, seq, model, latent, content, rotary, offset = 2, 3, 5, 13, 9, 7, 4, 2
    x = s.tensor("mlX", torch.randn(b,1,seq,model) * .3)
    dq = s.tensor("mlDQ", torch.randn(h,model,latent) * .3)
    uq = s.tensor("mlUQ", torch.randn(h,latent,content+rotary) * .3)
    dkv = s.tensor("mlDKV", torch.randn(model,content+rotary) * .3)
    value = s.tensor("mlV", torch.randn(b,1,seq,9))
    angles = torch.arange(seq+offset)[:,None] / torch.tensor([1.,100.])
    c = s.tensor("mlCos", angles.cos())
    sn = s.tensor("mlSin", angles.sin())

    def rotate(t):
        left, right = t.chunk(2,-1)
        return torch.cat([left*c[offset:] - right*sn[offset:], right*c[offset:] + left*sn[offset:]], -1)

    def rms(t):
        return t * torch.rsqrt(t.square().mean(-1,keepdim=True)+1e-6)

    compressed = x @ dq
    qc, qr = (rms(compressed) @ uq).split([content, rotary], -1)
    kc, kr = (x @ dkv).split([content, rotary], -1)
    kc, qr, kr = rms(kc), rotate(qr), rotate(kr)
    q, k = torch.cat([qc,qr],-1), torch.cat([kc,kr],-1)
    logits = (qc @ kc.transpose(-1,-2) + qr @ kr.transpose(-1,-2)) / math.sqrt(content)
    weights = logits.masked_fill(torch.ones(seq,seq,dtype=torch.bool).triu(1), -torch.inf).softmax(-1)
    output = weights @ value
    s.line("var mlCompressed = nn.functional.mla_compress_q(mlX,mlDQ);")
    s.line(f"var mlQ = nn.functional.mla_decompress_q(mlCompressed,mlUQ,mlCos,mlSin,offset:{offset});")
    s.line(f"var mlK = nn.functional.mla_compress_kv(mlX,mlDKV,mlCos,mlSin,offset:{offset});")
    s.line(f"var mlOut = nn.functional.mla_attention_packed(mlQ,mlK,{rotary},mlV,enable_gqa:true);")
    s.check("mla-compressed", "mlCompressed", compressed)
    s.check("mla-query", "mlQ", q)
    s.check("mla-key", "mlK", k)
    s.check("mla-train", "mlOut", output)
    output.square().mean().backward()
    s.line("mlOut.square().mean().backward();")
    for name, tensor in zip(("X","DQ","UQ","DKV","Cos","Sin","V"), (x,dq,uq,dkv,c,sn,value)):
        s.check("mla-grad-"+name, f"ml{name}.grad", tensor.grad)
    s.line("using (no_grad()) {")
    s.line(f"var mq = nn.functional.mla_decompress_q(mlCompressed,mlUQ,mlCos,mlSin,offset:{offset});")
    s.line(f"var mk = nn.functional.mla_compress_kv(mlX,mlDKV,mlCos,mlSin,offset:{offset});")
    s.line(f"var mqParts = mq.split(new long[] {{{content},{rotary}}},-1);")
    s.line(f"var mkParts = mk.split(new long[] {{{content},{rotary}}},-1);")
    s.check("mla-split", "nn.functional.mla_attention(mqParts[0],mqParts[1],mkParts[0],mkParts[1],mlV,enable_gqa:true)", output)
    s.check("mla-latent", f"nn.functional.mla_attention_packed(mq,mk,{rotary},enable_gqa:true)", weights @ kc)
    s.check("mla-override", f"nn.functional.mla_attention_packed(mq,mk,{rotary},mlV,false,true,0.0)", value.mean(-2,keepdim=True).expand_as(output))
    s.line(f"using var cacheM = new nn.MLACache(11,{rotary});")
    start = 0
    for n in (2,1,2):
        s.line(f"cacheM.append(mk.narrow(-2,{start},{n}));")
        s.check(f"mla-chunk-{start}", f"cacheM.attend(mq.narrow(-2,{start},{n}),enable_gqa:true)", (weights @ kc)[:,:,start:start+n])
        start += n
    s.check("mla-cache-keys", "cacheM.keys", k)
    s.check("mla-cache-values", "cacheM.values", kc)
    s.line("cacheM.clear(); cacheM.append(mk);")
    s.check("mla-prefill", "cacheM.attend(mq,enable_gqa:true)", weights @ kc)
    s.line("}")
    for i, dtype in enumerate((torch.float16, torch.bfloat16, torch.float32)):
        raw = s.tensor(f"mlaRaw{i}", torch.randn(3,seq,content+rotary), False, dtype)
        prefix, rotation = raw.float().split([content,rotary],-1)
        expected = torch.cat([rms(prefix),rotate(rotation)],-1).to(dtype)
        s.line("using (no_grad()) {")
        s.check("mla-dtype-"+str(i), f"nn.functional.mla_prepare(mlaRaw{i},mlCos,mlSin,true,{offset})", expected)
        s.line("}")


def gaussian(s):
    for i, dtype in enumerate((torch.float32, torch.float64)):
        a = f"gaX{i}"
        x = s.tensor(a, [[-.79, -.46, -.002], [0, .23, .81]], dtype=dtype)
        mode = "TorchSharp.Modules.GELU.Approximate.tanh"
        expressions = [
            (f"nn.functional.gelu({a})", F.gelu(x)),
            (f"nn.GELU({mode}).forward({a})", F.gelu(x, approximate="tanh")),
            (f"nn.functional.quick_gelu({a})", x * torch.sigmoid(1.702*x)),
            (f"{a}.erf()", x.erf()), (f"erfc({a})", x.erfc()), (f"erfinv({a})", x.erfinv()),
            (f"special.erfcx({a})", torch.special.erfcx(x)),
            (f"special.ndtr({a})", torch.special.ndtr(x)),
            (f"special.ndtri({a}.mul(0.5f).add(0.5f))", torch.special.ndtri(x*.5+.5)),
        ]
        for k, (expr, expected) in enumerate(expressions):
            y = f"gaY{i}Z{k}"
            s.line(f"var {y} = {expr};")
            s.check(y, y, expected)
            d, = torch.autograd.grad(expected.sum(), x, create_graph=True)
            dd, = torch.autograd.grad(d.sum(), x)
            s.line(f"var {y}D = autograd.grad(new Tensor[] {{ {y}.sum() }}, new Tensor[] {{ {a} }}, "
                   "retain_graph:true, create_graph:true)[0];")
            s.check(y+"D", y+"D", d)
            s.check(y+"DD", f"autograd.grad(new Tensor[] {{ {y}D.sum() }}, new Tensor[] {{ {a} }})[0]", dd)
        b = f"gaTail{i}"
        t = s.tensor(b, [-math.inf, -20, -3.25, -1.4, -1, -.99999994, -1e-9, -0., 0, 1e-30, .5,
                         .99999994, 1., 1.4, 1.5, 2.9, 3, 8.4, 18, 30, math.inf, math.nan],
                     False, dtype=dtype)
        for fn in ("erf", "erfc", "erfcx", "erfinv", "ndtr", "ndtri"):
            s.check(b+fn, f"special.{fn}({b})", getattr(torch.special, fn)(t))
        s.check(b+"gelu", f"{b}.gelu()", F.gelu(t))
        s.check(b+"tanh", f"{b}.gelu({mode})", F.gelu(t, approximate="tanh"))
    for i, dtype in enumerate((torch.float16, torch.bfloat16)):
        a = f"gaHalf{i}"
        x = s.tensor(a, [-2, -1.2, -.7, 0., .09, .6, 1.2, 2.], False, dtype=dtype)
        s.check(a+"G", f"{a}.gelu()", F.gelu(x))
        s.check(a+"T", f"nn.functional.gelu({a}, {mode})", F.gelu(x, approximate="tanh"))
        s.check(a+"E", f"special.erf({a})", x.erf())
    t = s.tensor("gaRare", [1e-298, 1e-137, 1e-45, 1e-21, 1e-6, 1.0 - 1e-15], False, torch.float64)
    s.check("gaRareP", "special.ndtri(gaRare)", torch.special.ndtri(t))


def distances(s):
    modes = ("use_mm_for_euclid_dist_if_necessary", "use_mm_for_euclid_dist", "donot_use_mm_for_euclid_dist")
    for i, (shape, other, p, which) in enumerate([
        ((3,4), (7,4), 2., 2), ((2,1,3,5), (1,4,6,5), 2., 1),
        ((1,4,3,5), (2,1,6,5), 2., 2), ((32,64), (32,64), 2., 0),
        ((2,3,4), (2,4), .7, 0), ((2,3,4), (2,4), 3., 0), ((3,2), (4,2), math.inf, 0),
        ((4,5), (2,5), 0., 1), ((3,5), (1,2,5), 1., 2), ((0,3), (4,3), 2., 2),
        ((3,0), (4,0), 2., 1), ((2,3,4), (2,2,4), 2., 1),
    ]):
        prefix = f"dst{i}"
        dtype = torch.float64 if i == 11 else torch.float32
        a = torch.randn(*shape) * .3
        b = torch.randn(*other) * .3
        if i in (0,6,7):
            a[0], b[0] = 0, 0
            a[1] = 1
        x = s.tensor(prefix+"A", a, dtype=dtype)
        y = s.tensor(prefix+"B", b, dtype=dtype)
        mode = modes[which]
        expected = torch.cdist(x, y, p=p, compute_mode=mode)
        weight = s.tensor(prefix+"W", torch.randn_like(expected)*.25, False, dtype)
        dx, dy = torch.autograd.grad(expected, (x,y), weight)
        order = "double.PositiveInfinity" if math.isinf(p) else str(p)
        s.line(f"var {prefix}Z = cdist({prefix}A, {prefix}B, {order}, compute_mode.{mode});")
        s.line(f"{prefix}Z.backward({prefix}W);")
        s.check(prefix+"Z", prefix+"Z", expected)
        s.check(prefix+"A", prefix+"A.grad", dx)
        s.check(prefix+"B", prefix+"B.grad", dy)
    x = s.tensor("vqInput", [[0.,0.],[.3,.6],[1.,1.],[1.1,1.1]])
    w = s.tensor("vqWeight", [[0.,0.],[1.,1.],[1.,1.],[-1.,-1.]])
    scores = (x[:,None]-w[None,:]).square().sum(-1)
    ids = scores.argmin(-1)
    y = F.embedding(ids,w)
    s.line("var vq = nn.functional.vector_quantize(vqInput, vqWeight);")
    s.check("vqIds", "vq.indices", ids)
    s.check("vqY", "vq.quantized", y)
    s.check("vqDist", "nn.functional.vq_distance(vqInput, vqWeight)", scores)
    (y.sum()+scores.sum()).backward()
    s.line("(vq.quantized.sum()+nn.functional.vq_distance(vqInput,vqWeight).sum()).backward();")
    s.check("vqDX", "vqInput.grad", x.grad)
    s.check("vqDW", "vqWeight.grad", w.grad)


def vector_norms(s):
    for i, (p, dims, keep) in enumerate([
        (2., [0,2], True), (2., [-2], False), (0., None, False), (1., [0], False),
        (.5, [1], False), (3., [1,0], True), (math.inf, [2], True),
        (-math.inf, [0,1], False), (-1.0, [2], False), (2., None, True),
    ]):
        a = f"vn{i}"
        data = torch.arange(-12,12).remainder(7).reshape(2,3,4).float()*.25 - .5
        x = s.tensor(a, data, dtype=torch.float64 if i in (0,9) else torch.float32)
        order = {math.inf:"double.PositiveInfinity",-math.inf:"double.NegativeInfinity"}.get(p,str(p))
        axes = "null" if dims is None else "new long[] {" + ",".join(map(str,dims))+"}"
        y = torch.linalg.vector_norm(x, p, dim=dims, keepdim=keep)
        s.line(f"var {a}Y = linalg.vector_norm({a}, {order}, {axes}, {str(keep).lower()});")
        s.check(a+"Y", a+"Y", y)
        if p != 0.:
            y.sum().backward()
            s.line(f"{a}Y.sum().backward();")
            s.check(a+"G", a+".grad", x.grad)
    a = s.tensor("vdA", [[.001,0.],[0.,0.],[-1.,.7],[.13,-2.]])
    b = s.tensor("vdB", [[.4,.5]])
    c = F.cosine_similarity(a,b,dim=-1,eps=.01)
    n = F.normalize(a,dim=1,eps=.01)
    d = F.pairwise_distance(a,b,p=1.5,eps=.01,keepdim=True)
    t = a.dist(b,p=2)
    s.line("var vdC = nn.CosineSimilarity(-1, 0.01).forward(vdA,vdB);")
    s.line("var vdN = nn.functional.normalize(vdA, eps:0.01);")
    s.line("var vdD = nn.PairwiseDistance(1.5,0.01,true).call(vdA,vdB);")
    s.line("var vdT = dist(vdA,vdB);")
    for name, value in [("vdC",c),("vdN",n),("vdD",d),("vdT",t)]:
        s.check(name,name,value)
    (c.sum()+n.sum()+d.sum()+t).backward()
    s.line("(vdC.sum()+vdN.sum()+vdD.sum()+vdT).backward();")
    s.check("vdAG", "vdA.grad", a.grad)
    s.check("vdBG", "vdB.grad", b.grad)
    h = s.tensor("vnH", [[3.,4.,5.],[0.,0.,0.]],False,torch.float16)
    s.check("vnHalf", "norm(vnH,1)", h.norm(dim=1))
    s.check("vnGlobal", "norm(vnH)", h.norm())
    s.check("vnEmpty", "norm(zeros(2,0,3),1,true)", torch.zeros(2,1,3))
    a = s.tensor("vnD", [[1.,3.,4.],[-2.,3.,.5]])
    y = torch.linalg.vector_norm(a,dim=1).sum()
    g, = torch.autograd.grad(y,a,create_graph=True)
    dd, = torch.autograd.grad(g.sum(),a)
    s.line("var vnDG = autograd.grad(new Tensor[] { vnD.norm(1).sum() }, "
           "new Tensor[] {vnD}, retain_graph:true, create_graph:true)[0];")
    s.check("vnDD","autograd.grad(new Tensor[] { vnDG.sum() }, new Tensor[] {vnD})[0]",dd)


def window_columns(s):
    for i, (shape, k, d, p, step, dtype) in enumerate([
        ((2,3,5,6), (2,3), (1,1), (0,1), (2,1), torch.float32),
        ((2,4,5), (3,2), (1,2), (1,2), (1,2), torch.float32),
        ((1,2,5,5), (2,2), (2,2), (1,1), (1,1), torch.float64),
        ((0,2,4,4), (2,2), (1,1), (0,0), (1,1), torch.float32),
        ((2,2,4,5), (2,3), (2,1), (1,1), (2,1), torch.float16),
        ((1,2,4,5), (2,3), (1,2), (1,1), (1,2), torch.bfloat16),
        ((1,1,5,7), (1,1), (1,1), (0,0), (1,1), torch.float32),
    ]):
        z = f"win{i}"
        x = s.tensor(z+"X", torch.randint(-10,11,shape)*.125, dtype=dtype)
        data = x.transpose(-1,-2) if i == 1 else x
        size = tuple(data.shape[-2:])
        cols = F.unfold(data, k, d, p, step)
        image = F.fold(cols, size, k, d, p, step)
        y = s.tensor(z+"G", torch.randint(-8,9,image.shape)*.25, False, dtype=dtype)
        dx, dc = torch.autograd.grad(image, (x,cols), y)
        args = "2, 2, 1, 1" if i == 2 else f"{k}, {d}, {p}, {step}"
        out = "5" if i == 2 else str(size)
        inp = z+"X.transpose(-1,-2)" if i == 1 else z+"X"
        if i % 2 == 0:
            s.line(f"var {z}C = nn.Unfold({args}).forward({inp});")
            s.line(f"var {z}Y = nn.Fold({out}, {args}).forward({z}C);")
        else:
            s.line(f"var {z}C = nn.functional.unfold({inp}, {args});")
            s.line(f"var {z}Y = nn.functional.fold({z}C, {out}, {args});")
        s.line(f"{z}C.retain_grad(); {z}Y.backward({z}G);")
        s.check(z+"C", z+"C", cols)
        s.check(z+"Y", z+"Y", image)
        s.check(z+"dc", z+"C.grad", dc)
        s.check(z+"dx", z+"X.grad", dx)


def border_padding(s):
    for i, (shape, pad, mode, mod) in enumerate([
        ((2,3,4), (1,2), "constant", "ConstantPad1d"),
        ((3,4), (-2,3), "reflect", None),
        ((2,2,4,5), (2,-1,1,2), "replicate", "ReplicationPad2d"),
        ((2,4,5), (1,2,-1,1), "circular", None),
        ((1,2,3,4,3), (1,1,1,1,1,1), "reflect", "ReflectionPad3d"),
        ((2,2,4,5), (1,2,3,0), "constant", "ZeroPad2d"),
        ((2,2), (1,1,1,1), "constant", None),
        ((1,3,4), (-2,-1), "constant", None),
        ((1,3,4), (-4,2), "constant", None),
        ((2,4,3), (1,2), "replicate", None),
        ((2,3,3,4), (0,0,0,0), "reflect", None),
        ((1,2,3,4), (1,-1,-2,1), "constant", "ConstantPad2d"),
    ]):
        z = f"pad{i}"
        dtype = torch.float64 if i in (0,9) else torch.float32
        value = -.75 if mode == "constant" and mod != "ZeroPad2d" else 0.
        x = s.tensor(z+"X", torch.randn(shape), dtype=dtype)
        expected = F.pad(x, pad, mode, value)
        dy = s.tensor(z+"G", torch.randn_like(expected)*.25, False, dtype)
        dx, = torch.autograd.grad(expected, (x,), dy)
        if mod:
            args = f"{pad}, {value}" if value else str(pad)
            call = f"nn.{mod}({args}).forward({z}X)"
        else:
            args = "1L" if i == 6 else str(pad)
            call = f"nn.functional.pad({z}X, {args}, PaddingModes.{mode.capitalize()}, {value})"
        s.line(f"var {z}Y = {call}; {z}Y.backward({z}G);")
        s.check(z+"Y", z+"Y", expected)
        s.check(z+"grad", z+"X.grad", dx)


def convolutions(s):
    # Include a non-contiguous channels-last view, per-group weights, even
    # kernels with asymmetric same padding and output_padding >= stride.
    cases = [
        ((2,4,7), (6,4,1), 1, 0, 1, 1, None, True),
        ((4,8), (4,2,3), 2, 1, 2, 2, None, False),
        ((2,3,8), (6,1,4), 1, "same", 1, 3, None, True),
        ((2,4,5,7), (6,2,2,3), (1,2), (1,1), (2,1), 2, None, True),
        ((3,7,5), (4,3,2,3), (1,1), "same", (1,1), 1, None, False),
        ((1,2,3,5,4), (2,1,2,2,2), (1,2,1), (0,1,1), (1,1,2), 2, None, True),
        ((2,4,5,6), (3,2,2,1,2), (1,1,1), "valid", (2,2,1), 1, None, False),
        ((2,4,5), (4,3,2), 2, 1, 1, 2, 1, True),
        ((2,3), (2,3,3), 1, 1, 3, 1, 2, False),
        ((1,4,3,4), (4,3,3,2), (2,1), (1,0), (1,2), 2, (1,0), True),
        ((1,2,3,4,2), (2,3,2,1,2), (2,2,1), (1,0,1), (2,1,2), 1, (0,1,0), True),
        ((0,2,4,5), (3,2,2,2), (1,1), (0,0), (1,1), 1, None, True),
        ((2,3,4,5), (4,3,1,1), (1,1), (0,0), (1,1), 1, None, True),
        ((1,2,4,6), (2,2,2,3), (1,2), (1,1), (1,1), 1, None, True),
        ((2,4,5), (4,2,3), 2, 1, 1, 2, None, False),
        ((2,3,4), (3,4,1), 1, 0, 1, 1, 0, True),
        ((2,4,5), (4,2,3), 1, 1, 1, 2, None, True),
        ((2,3,5,6), (3,2,2,3), (1,2), (1,1), (1,2), 1, (0,1), False),
    ]
    for i, (shape, kernel, stride, pad, dilation, groups, op, with_bias) in enumerate(cases):
        z = f"cnv{i}"
        rank = len(kernel) - 2
        trans = op is not None
        cl = i in (0,12,15)
        dtype = {13: torch.float64, 14: torch.float16, 16: torch.bfloat16, 17: torch.float16}.get(i,torch.float32)
        def sample(shape):
            if dtype in (torch.float16, torch.bfloat16):
                return torch.randint(-2,3,shape)*.25
            return torch.randn(*shape)*.25
        source = (shape[0], *shape[2:], shape[1]) if cl else shape
        x = s.tensor(z+"X", sample(source), dtype=dtype)
        w = s.tensor(z+"W", sample(kernel), dtype=dtype)
        b = s.tensor(z+"B", sample((kernel[1]*groups if trans else kernel[0],)), dtype=dtype) if with_bias else None
        args = dict(stride=stride, padding=pad, dilation=dilation, groups=groups)
        if trans:
            args["output_padding"] = op
        name = ("conv_transpose" if trans else "conv") + str(rank) + "d"
        data = x.movedim(-1,1) if cl else x
        expected = getattr(F,name)(data, w, b, **args)
        dy = s.tensor(z+"G", sample(expected.shape), False, dtype)
        inputs = (x,w,b) if with_bias else (x,w)
        grads = torch.autograd.grad(expected, inputs, dy)
        def fmt(value):
            if isinstance(value, str):
                return "Padding." + value.capitalize()
            if rank == 1:
                return str(value)
            return "new long[] { " + ", ".join(map(str,value)) + " }"
        trailing = [fmt(stride),fmt(pad)] + ([fmt(op)] if trans else []) + [fmt(dilation),str(groups)]
        mode = "_padding" if isinstance(pad,str) else ""
        source = z+"X" + (".permute(0, " + str(rank+1) + ", " + ", ".join(map(str,range(1,rank+1))) + ")" if cl else "")
        bias = z+"B" if with_bias else "null"
        s.line(f"var {z}Y = nn.functional.{name}{mode}({source}, {z}W, {bias}, {', '.join(trailing)});")
        s.line(f"{z}Y.backward({z}G);")
        s.check(z+"Y", z+"Y", expected)
        for suffix, g in zip("XWB", grads):
            s.check(z+suffix, z+suffix+".grad", g)


def convolution_layers(s):
    cases = [
        ("Conv1d", (2,4,6), 4, 6, 3, 2, 1, 1, 2, "circular", None),
        ("Conv1d", (2,5), 2, 4, 2, 1, "same", 1, 1, "reflect", None),
        ("Conv2d", (2,2,5,6), 2, 4, (2,3), (1,2), (2,1), (2,1), 2, "replicate", None),
        ("Conv2d", (1,2,4,5), 2, 3, (2,3), (1,1), "same", (1,1), 1, "reflect", None),
        ("Conv3d", (2,4,4,3), 2, 2, (2,1,3), (1,1,1), "same", (1,1,1), 1, "circular", None),
        ("ConvTranspose1d", (1,4,4), 4, 4, 3, 2, 1, 1, 2, "zeros", [8]),
        ("ConvTranspose2d", (2,4,2,3), 4, 2, (2,3), (1,2), (0,1), (1,2), 2, "zeros", [2,2,3,8]),
        ("ConvTranspose3d", (2,2,2,3), 2, 2, (2,3,1), (2,1,2), (1,0,0), (1,2,1), 1, "zeros", [3,6,5]),
    ]
    for i, (name, shape, ci, co, k, st, pad, dil, groups, mode, size) in enumerate(cases):
        z = f"layerC{i}"
        layer = getattr(torch.nn,name)(ci, co, k, stride=st, padding=pad, dilation=dil, groups=groups,
                                        padding_mode=mode)
        x = s.tensor(z+"X", torch.randn(*shape)*.25)
        s.tensor(z+"W", layer.weight, False)
        s.tensor(z+"B", layer.bias, False)
        y = layer(x) if size is None else layer(x, output_size=size)
        dy = s.tensor(z+"G", torch.randn_like(y)*.25, False)
        grads = torch.autograd.grad(y, (x,layer.weight,layer.bias), dy)
        p = "Padding.Same" if pad == "same" else str(pad)
        s.line(f"var {z} = nn.{name}({ci}, {co}, {k}, padding:{p}, stride:{st}, "
               f"dilation:{dil}, groups:{groups}, padding_mode:PaddingModes.{mode.capitalize()});")
        s.line(f"{z}.weight = nn.Parameter({z}W); {z}.bias = nn.Parameter({z}B);")
        output = "" if size is None else ", new long[] { " + ", ".join(map(str,size)) + " }"
        s.line(f"var {z}Y = {z}.forward({z}X{output}); {z}Y.backward({z}G);")
        s.check(z+"Y", z+"Y", y)
        for suffix, g in zip(["X",".weight",".bias"], grads):
            s.check(z+suffix, z+suffix+".grad", g)


def int8_projection(s):
    for i,(shape,n,dtype) in enumerate([
        ((7,9),5,torch.float32), ((2,3,19),4,torch.float32),
        ((13,),3,torch.float32), ((2,5),4,torch.float16), ((2,5),4,torch.bfloat16),
        ((0,3),4,torch.float32), ((2,0),4,torch.float32), ((2,5),0,torch.float32),
    ]):
        prefix = f"pack{i}"
        k = shape[-1]
        def sample(shape):
            if dtype == torch.float32:
                return torch.randn(*shape)*.25
            return torch.randint(-3,4,shape)*.125
        x = s.tensor(prefix+"X",sample(shape),dtype=dtype)
        wdata = sample((n,k))
        if k and n:
            wdata[0].zero_()
        if k > 8:
            wdata[1,0:7] = torch.tensor([127.,-.5,.5,-1.5,1.5,-2.5,2.5]) / 32
        if k and n and dtype != torch.float32:
            wdata[1:,0] = 127./32
        weight = s.tensor(prefix+"W",wdata,False,dtype).float()
        peak = weight.abs().amax(1,True) if k else torch.zeros((n,1))
        scales = torch.where(peak==0,1.,peak/127.).requires_grad_(True)
        codes = torch.round(weight/scales.detach()).clamp(-127,127).to(torch.int8)
        bias = s.tensor(prefix+"B",sample((n,)),dtype=dtype)
        y = F.linear(x.float(),codes.float()*scales,bias.float()).to(dtype)
        dy = s.tensor(prefix+"G",sample(y.shape),False,dtype)
        grads = torch.autograd.grad(y,(x,scales,bias),dy)
        s.line(f"var {prefix} = nn.functional.quantize_weights({prefix}W);")
        s.line(f"{prefix}.scales.requires_grad_();")
        s.line(f"var {prefix}Y = nn.functional.dequant_linear({prefix}X, {prefix}.weights, {prefix}.scales, {prefix}B);")
        s.line(f"{prefix}Y.backward({prefix}G);")
        s.check(prefix+"Q",prefix+".weights",codes)
        s.check(prefix+"S",prefix+".scales",scales)
        s.check(prefix+"Y",prefix+"Y",y)
        for suffix,dx in zip(["X",".scales","B"],grads):
            s.check(prefix+suffix,prefix+suffix+".grad",dx)


def rounding_ops(s):
    for t, dtype in enumerate((torch.float32, torch.float16, torch.bfloat16, torch.float64)):
        z = f"rounding{t}"
        x = s.tensor(z + "X", [[-2.5,-.5,.5,1.5,2.5],[125.,-135.,2.125,1.235,-.01]], True, dtype)
        for op in ("ceil","floor","trunc","fix","frac","round"):
            s.check(z+op, f"{op}({z}X.t())", getattr(x.t(), op)())
        for i, d in enumerate((-1, 2)):
            s.check(z+"D"+str(i), f"{z}X.round(decimals: {d})", x.round(decimals=d))
        y = x.round() + x.frac()*2 + x.trunc() + x.ceil() + x.floor()
        s.line(f"var {z}Y = {z}X.round().add({z}X.frac().mul(2.0f)).add({z}X.trunc()).add({z}X.ceil()).add({z}X.floor());")
        s.line(f"{z}Y.sum().backward();")
        y.sum().backward()
        s.check(z+"Grad", z+"X.grad", x.grad)
        s.check(z+"Inplace", f"round_({z}X.detach().clone().t(), -1)", x.t().detach().clone().round_(decimals=-1))
    v = s.tensor("roundInts", [0, 39, -9223372036854775807], False, torch.int64)
    s.check("roundIntExact", "round(roundInts)", v.round())


def affine_quantization(s):
    matrix = torch.tensor([[-9., -3.75, -.25, .25, 1.25, 3.75, 24.5],
                           [-110.0, 1.55, 3.55, 6.45, 7.5, 12.75, 110.0]])
    x = s.tensor("affineX", matrix, False)
    for i, (dtype, step, zero) in enumerate((
        (torch.qint8,.5,3), (torch.quint8,.1,141), (torch.qint32,.125,-153),
    )):
        z = f"affine{i}"
        kind = dtype_name(dtype)
        q = torch.quantize_per_tensor(x.t(),step,zero,dtype)
        s.line(f"var {z} = quantize_per_tensor(affineX.t(), {step}, {zero}, {kind});")
        s.line(f'if (!{z}.is_quantized() || {z}.dtype != {kind} || {z}.q_zero_point() != {zero} || '
               f'{z}.q_scale() != {step}) throw new Exception("{z} metadata");')
        s.check(z+"Raw", z+".int_repr()", q.int_repr())
        s.check(z+"Deq", f"dequantize({z})", q.dequantize())
        s.check(z+"Copy", z+".t().clone().dequantize()", q.dequantize().t())
        s.check(z+"View", z+".narrow(0,1,4).int_repr()", q.int_repr()[1:5])
    for i,(kind,zeroes,axis,zero_type) in enumerate((
        (torch.qint8,[5,-1],1,torch.int64),
        (torch.quint8,[171,2],0,torch.int32),
        (torch.qint32,[-7,5],1,torch.int64),
        (torch.qint8,[1.5,-.5],0,torch.float32),
    )):
        z = f"channelQ{i}"
        scales = s.tensor(z+"S",[.5,.125],False,torch.float64)
        offsets = s.tensor(z+"Z",zeroes,False,zero_type)
        a = x.t() if axis else x
        q = torch.quantize_per_channel(a,scales,offsets,axis,kind)
        expr = "affineX.t()" if axis else "affineX"
        s.line(f"var {z} = quantize_per_channel({expr}, {z}S, {z}Z, {axis}, {dtype_name(kind)});")
        s.line(f'if ({z}.q_per_channel_axis() != {axis}) throw new Exception("{z} axis");')
        s.check(z+"Scales", z+".q_per_channel_scales()", q.q_per_channel_scales())
        s.check(z+"Zeros", z+".q_per_channel_zero_points()", q.q_per_channel_zero_points())
        s.check(z+"Raw", z+".int_repr()", q.int_repr())
        d = q.dequantize()
        s.check(z+"Float", z+".dequantize()", d)
        s.check(z+"View", z+".t().clone().dequantize()", d.t())
        s.check(z+"Slice", z+f".narrow({axis},1,1).dequantize()", d.narrow(axis,1,1))
        s.check(z+"Permute", z+".t().clone().int_repr()", q.int_repr().t())
    for i, dtype in enumerate((torch.float32,torch.float16,torch.bfloat16,torch.float64)):
        z = f"fakeTensor{i}"
        a = s.tensor(z+"A",matrix,dtype=dtype)
        b = torch.fake_quantize_per_tensor_affine(a,.5,3,-8,7)
        s.line(f"var {z}Y = fake_quantize_per_tensor_affine({z}A, 0.5, 3, -8, 7);")
        s.check(z+"Y",z+"Y",b)
        s.line(f"{z}Y.sum().backward();")
        b.sum().backward()
        s.check(z+"G", z+"A.grad", a.grad)
    for i, zd in enumerate((torch.int32,torch.float32)):
        z = f"fakeAxis{i}"
        a = s.tensor(z+"A",matrix)
        scale = s.tensor(z+"S",[.5,.25],False)
        zero = s.tensor(z+"Z",[3,-1] if i == 0 else [3.,-1.5],False,zd)
        b = torch.fake_quantize_per_channel_affine(a.t(),scale,zero,1,-8,7)
        s.line(f"var {z}Y = fake_quantize_per_channel_affine({z}A.t(), {z}S, {z}Z, 1, -8, 7);")
        s.check(z+"Y", z+"Y", b)
        b.square().sum().backward()
        s.line(f"{z}Y.square().sum().backward();")
        s.check(z+"G",z+"A.grad",a.grad)
    w = torch.quantize_per_channel(x,torch.tensor([.5,.25]),torch.tensor([0,0]),0,torch.qint8)
    a = s.tensor("affineInput",torch.randn(4,7))
    y = F.linear(a,w.dequantize())
    s.line("var affineW = quantize_per_channel(affineX, tensor(new float[] { .5f,.25f }), tensor(new long[] {0,0}), 0, qint8);")
    s.line("var affineLinear = nn.functional.linear(affineInput, affineW);")
    s.check("affineLinear","affineLinear",y)
    s.line("affineLinear.sum().backward();")
    y.sum().backward()
    s.check("affineGrad","affineInput.grad",a.grad)


def generator_sequences(s):
    g = torch.Generator().manual_seed(42)
    s.line("using var drawEngine = new Generator(42);")
    s.check("mtInitial","drawEngine.get_state()",g.get_state())
    for i, (kind, shape) in enumerate((
        (torch.float32,(1,)),(torch.float32,(2,)),(torch.float64,(3,5)),(torch.float32,(4,4)),
        (torch.float32,(17,)),(torch.float16,(17,)),(torch.bfloat16,(3,7)),
        (torch.float64,(19,)),(torch.float32,(3,207)),(torch.float32,(33,19)),
    )):
        dims = ", ".join(str(x) for x in shape)
        z = f"mtDraw{i}"
        for op in ("randn","rand"):
            expected = getattr(torch,op)(*shape,dtype=kind,generator=g)
            s.check(z+op, f"{op}({dims}, dtype: {dtype_name(kind)}, {s.device}generator: drawEngine)", expected)
        if i == 0:
            s.check("mtSpare","drawEngine.get_state()",g.get_state())
    for i, (a,b,dtype) in enumerate((
        (0,7,torch.int64),(-25,50,torch.int32),(-99,100,torch.int8),
        (0,256,torch.uint8),(0,2,torch.bool),(-7,3,torch.float32),
        (0,268435456,torch.int64),(-1827364,1099511627776,torch.int64),
    )):
        y = torch.randint(a,b,(2,5),dtype=dtype,generator=g)
        s.check(f"mtInteger{i}",f"randint({a}L,{b}L,new long[] {{ 2,5 }},dtype:{dtype_name(dtype)}, {s.device}generator: drawEngine)", y)
    for n in (0,1,5,31,257):
        expected = torch.randperm(n,generator=g)
        s.check(f"mtPerm{n}",f"randperm({n}, {s.device}generator: drawEngine)",expected)
    for i,op in enumerate(("normal_","uniform_","random_")):
        t = torch.empty((5,11))
        args = ((1.0,.125),(-.3,.2),(-12,21))[i]
        y = getattr(t,op)(*args,generator=g)
        s.check("mtFill"+str(i),f"empty(5,11).{op}({args[0]}, {args[1]}, drawEngine)",y)
    s.check("mtAffine","normal(1.25, 0.75, new long[] { 3,7 }, generator:drawEngine)",
            torch.normal(1.25,0.75,(3,7),generator=g))
    s.check("mtBroadcast","normal(ones(2,1),ones(1,2),drawEngine)",
            torch.normal(torch.ones(2,1),torch.ones(1,2),generator=g))
    s.check("mtFinal","drawEngine.get_state()",g.get_state())
    u = torch.Generator().manual_seed(-123)
    s.line("using var aliasEngine = manual_seed(-123);")
    s.check("mtGlobal","randn(3,5)",torch.randn(3,5,generator=u))
    s.check("mtGlobalMore","rand(3,5)",torch.rand(3,5,generator=u))
    s.check("mtGlobalState","torch.random.get_rng_state()",u.get_state())


def decoding_samples(s):
    # Stable vocabulary order and explicit uniforms make the inverse CDF
    # independent of the native backend's implementation of multinomial.
    for i, width in enumerate((1, 7, 31, 32, 33, 63, 65, 127, 129, 255, 256, 257, 513, 1025)):
        z = f"nucleus{i}"
        count = 2 if width < 400 else 1
        kind = (torch.float32,torch.float16,torch.bfloat16)[i % 3]
        scores = (torch.arange(count*width).reshape(count,width) * 13 % 47 - 23).float() / 12
        if width > 8:
            scores[:,::7] = -torch.inf
        x = s.tensor(z+"X",scores,False,kind).float()
        draws = s.tensor(z+"U",torch.tensor([0.67441,0.12345])[:count],False)
        t = (0.2,0.7,2.0)[i % 3]
        p = (0.9,1.0,0.07,0.371)[i % 4]
        values, ids = torch.sort(x,dim=-1,descending=True,stable=True)
        cdf = torch.softmax(values/t,-1).cumsum(-1)
        last = (cdf < p).sum(-1,keepdim=True).clamp(max=width-1)
        target = cdf.gather(-1,last)*draws[:,None]
        chosen = ids.gather(-1,(cdf <= target).sum(-1,keepdim=True).minimum(last))
        s.check(z+"Ids",f"nn.functional.sample_top_p({z}X,{z}U,{t},{p})",chosen)

        draft = s.tensor(z+"Draft",torch.tensor([width-1,-1])[:count],False,torch.int64)
        good = draft >= 0
        prob = torch.softmax(x,-1).gather(-1,draft[:,None].clamp(min=0)) * good[:,None]
        keep = good[:,None] & (prob >= .01)
        tokens = torch.where(keep,draft[:,None],x.argmax(-1,keepdim=True))
        s.line(f"var {z}Verify = nn.functional.draft_verify({z}Draft,{z}X,0.01);")
        s.check(z+"Out",z+"Verify.tokens",tokens)
        s.check(z+"Prob",z+"Verify.probabilities",prob)
        s.check(z+"Keep",z+"Verify.accepted",keep)

    h = s.tensor("mtpHidden",torch.arange(30).reshape(5,6)/32)
    w = s.tensor("mtpWeights",torch.sin(torch.arange(4*6*13).reshape(4,6,13)))
    logits = h @ w
    s.line("var mtpScores = nn.functional.mtp_draft_head(mtpHidden,mtpWeights);")
    s.check("mtpScores","mtpScores",logits)
    s.line("mtpScores.square().sum().backward();")
    logits.square().sum().backward()
    s.check("mtpDx","mtpHidden.grad",h.grad)
    s.check("mtpDw","mtpWeights.grad",w.grad)


def shapes_and_grids(s):
    a = s.tensor("gridA", [[0.25, 0.5], [1.25, -4], [2.75, 3.5]])
    b = s.tensor("gridB", [2., -3.])
    c = s.tensor("gridC", [9., 8., 7., 6.])
    s.line("var gridCol = gridA.select(1,1);")
    s.line("var gridAxes = new Tensor[]{gridCol, gridB, gridC};")
    s.line("var gridBC = broadcast_tensors(gridCol.unsqueeze(1), gridB);")
    col = a[:, 1]
    for i, v in enumerate(torch.broadcast_tensors(col[:, None], b)):
        s.check(f"grid-broadcast-{i}", f"gridBC[{i}]", v)
    for mode in ("ij", "xy"):
        s.line(f'var grid{mode} = meshgrid(gridAxes, "{mode}");')
        axes = torch.meshgrid(col, b, c, indexing=mode)
        for i, t in enumerate(axes):
            s.check(f"grid-{mode}-{i}", f"grid{mode}[{i}]", t)
            for d, step in enumerate(t.stride()):
                s.line(f'if (grid{mode}[{i}].stride({d}) != {step}) throw new Exception("grid strides");')
    s.line("var gridProd = cartesian_prod(gridAxes);")
    prod = torch.cartesian_prod(col, b, c)
    s.check("grid-prod", "gridProd", prod)
    s.check("grid-first", "cartesian_prod(gridCol)", torch.cartesian_prod(col))
    s.check("grid-empty", "cartesian_prod(gridCol,gridB.narrow(0,0,0))", torch.cartesian_prod(col, b[:0]))
    s.check("grid-scalar", "meshgrid(new Tensor[]{gridB, gridC.select(0,2)})[1]",
            torch.meshgrid(b, c[2], indexing="ij")[1])
    loss = (axes[0] * axes[1] + axes[2]).sum() + (prod * prod).sum()
    s.line("((gridxy[0]*gridxy[1]+gridxy[2]).sum() + (gridProd*gridProd).sum()).backward();")
    loss.backward()
    for v, t in zip("ABC", (a, b, c)):
        s.check("grid-grad-" + v, "grid" + v + ".grad", t.grad)
    big = s.tensor("gridBig", [9007199254740993, -80000000000000001], False, torch.int64)
    s.check("grid-int64", "cartesian_prod(gridBig,gridBig)", torch.cartesian_prod(big, big))
    x = s.tensor("gridChannels", torch.arange(72.).reshape(2, 12, 3))
    y = x.transpose(0, 2).unflatten(1, (-1, 3))
    s.line("var gridSplit = gridChannels.transpose(0,2).unflatten(1,(-1,3));")
    s.check("grid-split", "gridSplit", y)
    s.line("gridSplit.select(2,1).sum().backward();")
    y[:, :, 1, :].sum().backward()
    s.check("grid-split-grad", "gridChannels.grad", x.grad)
    s.check("grid-zero", "gridChannels.narrow(0,0,0).unflatten(1,(2,-1,3))",
            x[:0].unflatten(1, (2, -1, 3)))


def random_distributions(s):
    g = torch.Generator().manual_seed(7283)
    s.line("using var rdGen = new Generator(7283);")
    for i, dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z = f"draw{i}"
        p = s.tensor(z+"P",torch.linspace(0,1,15).reshape(3,5),True,dtype)
        y = torch.bernoulli(p,generator=g)
        s.line(f"var {z}B = bernoulli({z}P,rdGen);")
        s.check(z+"B",z+"B",y)
        y.sum().backward()
        s.line(f"{z}B.sum().backward();")
        s.check(z+"DP",z+"P.grad",p.grad)
        p = s.tensor(z+"Rates",torch.tensor([[0.0,0.125,1.0,2.75,9.75,10.0,10.5,23.0,300.0]]).repeat(7,1),True,dtype)
        y = torch.poisson(p,generator=g)
        s.line(f"var {z}Y = {z}Rates.poisson(rdGen);")
        s.check(z+"Y",z+"Y",y)
        y.sum().backward()
        s.line(f"{z}Y.sum().backward();")
        s.check(z+"DRates",z+"Rates.grad",p.grad)
        for op,args in (("bernoulli_","0.37"),("cauchy_","0.25,1.5"),("exponential_","0.375"),
                        ("log_normal_","0.15,0.7"),("geometric_","0.61")):
            val = torch.empty((3,7),dtype=dtype).t()
            expected = getattr(val,op)(*map(float,args.split(",")),generator=g)
            s.check(z+op,f"empty(3,7,dtype:{dtype_name(dtype)}).t().{op}({args},rdGen)",expected)
        weights = s.tensor(z+"W", torch.tensor([[0.5,0.25,1,3,2],[4,3,1,0,0.5]]), dtype=dtype)
        for j,(k,replace) in enumerate(((1,True),(1,False),(3,False),(17,True))):
            s.check(z+"M"+str(j),f"multinomial({z}W,{k},{str(replace).lower()},rdGen)",
                    torch.multinomial(weights,k,replace,generator=g))
        s.check(z+"MT",f"{z}W.t().multinomial(1,generator:rdGen)",
                torch.multinomial(weights.t(),1,generator=g))
    p = s.tensor("drawBroadcast",torch.tensor([1.0,0.0,0.35,0.65]))
    for i, dtype in enumerate((torch.int32,torch.bool,torch.int64)):
        s.check("drawBroadcast"+str(i),f"empty(6,4,dtype:{dtype_name(dtype)}).bernoulli_(drawBroadcast,rdGen)",
                torch.empty((6,4),dtype=dtype).bernoulli_(p,generator=g))
    for op,args in (("normal_","2.1,0.25"),("uniform_","-1.0,2.0"),("random_","5,21")):
        val = torch.empty(3,7).t()
        expected = getattr(val,op)(*map(int if op == "random_" else float,args.split(",")),generator=g)
        s.check("drawView"+op,f"empty(3,7).t().{op}({args},rdGen)",expected)
    rates = s.tensor("drawStress", torch.linspace(0,500,1234,dtype=torch.float64), dtype=torch.float64)
    s.check("drawPoisson","poisson(drawStress,rdGen)",torch.poisson(rates,generator=g))
    s.check("drawState","rdGen.get_state()",g.get_state())


def initializers(s):
    init = torch.nn.init
    torch.manual_seed(119)
    s.line("using var initDefault = manual_seed(119);")
    for i, dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z = f"initLinear{i}"
        m = torch.nn.Linear(9, 11, dtype=dtype)
        s.line(f"var {z} = nn.Linear(9,11,{s.device}dtype:{dtype_name(dtype)});")
        s.check(z+"W",z+".weight",m.weight)
        s.check(z+"B",z+".bias",m.bias)
        m.reset_parameters()
        s.line(f"{z}.reset_parameters();")
        s.check(z+"Reset",z+".weight",m.weight)
    conv = torch.nn.Conv2d(4,6,(3,3),groups=2)
    s.line(f"var initConv = nn.Conv2d(4,6,3,{s.device}groups:2);")
    s.check("initConvWeight","initConv.weight",conv.weight)
    s.check("initConvBias","initConv.bias",conv.bias)
    for i,(op,shape,args,call) in enumerate((
        ("ones_",(3,4),(),""),
        ("zeros_",(3,4),(),""),
        ("constant_",(3,4),(-1.75,),",-1.75"),
        ("eye_",(7,3),(),""),
        ("dirac_",(5,3,4),(),""),
        ("dirac_",(8,3,3,4),(2,),",2"),
        ("dirac_",(6,2,3,4,5),(3,),",3"),
        ("uniform_",(3,8),(-1.5,2.0),",-1.5,2.0"),
        ("normal_",(3,7),(0.25,0.75),",0.25,0.75"),
        ("trunc_normal_",(12,7),(0.375,0.7,-1.0,1.5),",0.375,0.7,-1.0,1.5"),
        ("sparse_",(9,5),(0.34,0.05),",0.34,0.05"),
        ("kaiming_uniform_",(5,9,3),(0.25,"fan_out","leaky_relu"),",0.25,nn.init.FanInOut.FanOut"),
        ("kaiming_normal_",(5,3,2,4),(0.0,"fan_in","relu"),",nonlinearity:nn.init.NonlinearityType.ReLU"),
        ("xavier_uniform_",(7,9,3),(1.25,),",1.25"),
        ("xavier_normal_",(9,7,2),(0.875,),",0.875"),
        ("orthogonal_",(8,3),(1.25,),",1.25"),
        ("orthogonal_",(4,7),(),""),
        ("orthogonal_",(4,3,2),(),""),
        ("orthogonal_",(1,6),(),""),
    )):
        z = f"init{i}"
        kind = torch.float64 if i in (7,11,13,16,17) else torch.float32
        t = torch.empty(shape,requires_grad=True,dtype=kind)
        ref = getattr(init,op)(t,*args)
        dest = f"empty(new long[] {{ {','.join(map(str,shape))} }}, {s.device}dtype:{dtype_name(kind)},requires_grad:true)"
        s.check(z+op,f"nn.init.{op}({dest}{call})",ref)
    g = torch.Generator().manual_seed(347)
    s.line("using var initGen = new Generator(347);")
    for i, op in enumerate(("uniform_", "normal_", "trunc_normal_")):
        val = torch.empty(7,5,dtype=torch.float64).t()
        ref = getattr(init,op)(val,generator=g)
        s.check(f"initIndependent{i}",f"nn.init.{op}(empty(7,5,dtype:float64).t(),generator:initGen)",ref)
    for i, (a,b) in enumerate(((1.1,1.5),(-3.25,-1.5),(-0.04,0.32))):
        val = torch.empty(25,12)
        y = init.trunc_normal_(val,a=a,b=b,generator=g)
        s.check(f"initTail{i}",f"nn.init.trunc_normal_(empty(25,12),a:{a},b:{b},generator:initGen)",y)
    s.check("initDefaultState","initDefault.get_state()",torch.get_rng_state())
    s.check("initLocalState","initGen.get_state()",g.get_state())


def dropout_masks(s):
    g = torch.manual_seed(431)
    s.line("using var dropGenerator = manual_seed(431);")
    for i,(name,shape,kind) in enumerate((
        ("Dropout",(5,7),torch.float32),
        ("Dropout",(3,5),torch.float64),
        ("Dropout1d",(3,7,5),torch.float32),
        ("Dropout2d",(3,5,2,7),torch.float16),
        ("Dropout2d",(3,4,5),torch.bfloat16),
        ("Dropout3d",(2,4,3,5,2),torch.float32),
        ("Dropout3d",(3,5,2,4),torch.float64),
        ("AlphaDropout",(4,9),torch.float32),
        ("AlphaDropout",(5,3),torch.float64),
        ("FeatureAlphaDropout",(3,4,2,5),torch.float32),
        ("AlphaDropout",(3,4),torch.float16),
        ("FeatureAlphaDropout",(2,3,4),torch.bfloat16),
    )):
        z = f"dmask{i}"
        data = torch.linspace(-1,1,math.prod(shape)).reshape(shape)
        x = s.tensor(z+"X",data,True,kind)
        model = getattr(torch.nn,name)(0.375)
        s.line(f"var {z}Layer = nn.{name}(0.375);")
        with warnings.catch_warnings():
            # 2.14 still treats a rank-three Dropout2d input as N,C,L.
            warnings.filterwarnings("ignore", message=r"dropout2d: Received a 3D input")
            y = model(x)
        s.line(f"var {z}Y = {z}Layer.forward({z}X);")
        s.check(z+"Y",z+"Y",y)
        y.sum().backward()
        s.line(f"{z}Y.sum().backward();")
        s.check(z+"GX",z+"X.grad",x.grad)
        s.line(f"{z}Layer.eval();")
        s.check(z+"Eval",z+"Layer.forward("+z+"X)",x)
    x = s.tensor("dmaskView",torch.arange(49).float().reshape(7,7),False)
    s.check("dmaskInplace","nn.functional.dropout(dmaskView.t(),0.2,inplace:true)",
            torch.nn.functional.dropout(x.t(),0.2,inplace=True))
    s.check("dmaskBase","dmaskView",x)
    s.check("dmaskZero","nn.functional.alpha_dropout(dmaskView,1.0,true)",torch.zeros_like(x))
    s.check("dmaskState","dropGenerator.get_state()",g.get_state())


def diagonal_ops(s):
    for i,(shape,offset,a,b) in enumerate((
        ((4,6),-1,0,1), ((2,3,5),2,1,-1), ((2,4,3,5),-2,3,1),
        ((3,5,4),0,2,0), ((3,5),5,0,1), ((0,3,4),0,1,2),
    )):
        z = f"diag{i}"
        x = s.tensor(z+"X",torch.arange(math.prod(shape),dtype=torch.float32).reshape(shape)*0.125)
        d = x.diagonal(offset,a,b)
        v = s.tensor(z+"V",torch.arange(d.numel()).reshape(d.shape)*-0.5)
        args = f"{offset},{a},{b}"
        s.line(f"var {z}D = {z}X.diagonal({args}); var {z}E = {z}V.diag_embed({args}); "
               f"var {z}Y = diagonal_scatter({z}X,{z}V,{args});")
        e = torch.diag_embed(v,offset,a,b)
        y = torch.diagonal_scatter(x,v,offset,a,b)
        s.check(z+"D",z+"D",d)
        s.check(z+"E",z+"E",e)
        s.check(z+"Y",z+"Y",y)
        s.check(z+"B",f"linalg.diagonal({z}X)",torch.linalg.diagonal(x))
        (y.square().sum() + d.sum() + e.sum()).backward()
        s.line(f"{z}Y.square().sum().add({z}D.sum()).add({z}E.sum()).backward();")
        s.check(z+"DX",z+"X.grad",x.grad)
        s.check(z+"DV",z+"V.grad",v.grad)
    for i,dt in enumerate((torch.bool,torch.int8,torch.int16,torch.int32,torch.int64,
                           torch.float64,torch.float16,torch.bfloat16,torch.float32)):
        z = f"tri{i}"
        data = torch.arange(-30,30).reshape(2,5,6)
        if dt == torch.int64:
            data += 2**55
        x = s.tensor(z+"X",data,dt.is_floating_point,dt)
        a,b = x.mT.triu(-2), x.mT.tril(1)
        s.line(f"var {z}A = {z}X.mT.triu(-2); var {z}B = tril({z}X.mT,1);")
        s.check(z+"A",z+"A",a)
        s.check(z+"B",z+"B",b)
        if x.is_floating_point():
            scores = x.masked_fill(torch.ones(5,6,dtype=torch.bool).triu(2),float('-inf'))
            s.line(f"var {z}C = nn.functional.causal_mask({z}X,1);")
            s.check(z+"C",z+"C",scores)
            (a.sum()+b.sum()+scores.sum()).backward()
            s.line(f"{z}A.sum().add({z}B.sum()).add({z}C.sum()).backward();")
            s.check(z+"DX",z+"X.grad",x.grad)
    for i,(m,n,d) in enumerate(((3,7,2),(5,4,-2),(4,3,0),(5,3,10),(3,6,-10),(0,7,0),(7,0,0))):
        for op in ("tril_indices","triu_indices"):
            dt = torch.int32 if i%2 else torch.int64
            s.check(f"{op}{i}",f"{op}({m},{n},{d},{s.device}dtype:{dtype_name(dt)})",
                    getattr(torch,op)(m,n,d,dtype=dt))
    z = s.tensor("traceInput",torch.linspace(-1,1,24).reshape(4,6),False)
    s.check("trace","trace(traceInput)",z.trace())
    s.check("diagflat","diagflat(traceInput.t(),-2)",torch.diagflat(z.t(),-2))
    s.check("diag","traceInput.diag(-1)",z.diag(-1))
    s.check("diag1","diag(traceInput.flatten(),1)",z.flatten().diag(1))


def paired_rotary(s):
    # The tile-rs layout rotates adjacent pairs. Odd content width ensures
    # positions are relative to the suffix, even when it starts on an odd channel.
    for i,(rows,width,kind) in enumerate(((1,128,torch.float32),(5,14,torch.float64),
                                         (3,10,torch.float16),(4,6,torch.bfloat16))):
        z = "paired"+str(i)
        x = s.tensor(z+"X",torch.randn(2,rows,width+5)*.25,True,kind)
        angles = torch.randn(rows+3,width//2)
        c = s.tensor(z+"C",angles.cos())
        sn = s.tensor(z+"S",angles.sin())
        suffix = x[...,5:]
        a,b = suffix[...,0::2],suffix[...,1::2]
        dtype = torch.float64 if kind == torch.float64 else torch.float32
        a,b = a.to(dtype),b.to(dtype)
        pairs = torch.stack((a*c[3:]-b*sn[3:],a*sn[3:]+b*c[3:]),-1)
        rotated = pairs.flatten(-2).to(kind)
        args = f"{z}C,{z}S,offset:3,interleaved:true"
        s.line(f"var {z}Input = {z}X.narrow(-1,5,{width});")
        s.line(f"var {z}Y = nn.functional.rotary_embedding({z}Input,{args});")
        s.check(z+"Y",z+"Y",rotated)
        rotated.sum().backward()
        s.line(z+"Y.sum().backward();")
        for var,ref in (("X",x),("C",c),("S",sn)):
            s.check(z+"d"+var,z+var+".grad",ref.grad)
        s.line("using (no_grad()) {")
        s.check(z+"Tile",f"nn.functional.rotary_embedding({z}Input,{args})",rotated)
        s.check(z+"Packed",f"nn.functional.mla_prepare({z}X,{z}C,{z}S,false,3,interleaved:true)",
                torch.cat((x[...,:5],rotated),-1))
        if kind == torch.float32:
            norm = F.rms_norm(x[...,:5],(5,),eps=1e-6)
            s.check(z+"Norm",f"nn.functional.mla_prepare({z}X,{z}C,{z}S,true,3,interleaved:true)",
                    torch.cat((norm,rotated),-1))
        s.line("}")


def classification(s):
    for i,(shape,kind,weighted,smooth) in enumerate((
        ((7,),torch.float32,False,0.0), ((5,11),torch.float32,False,0.0),
        ((6,4),torch.float64,True,0.0), ((2,5,3,2),torch.float32,False,0.0),
        ((3,4,3),torch.float64,True,0.2), ((1,5),torch.float32,False,1.0),
        ((0,5),torch.float32,False,0.0), ((3,7),torch.float16,False,0.0),
        ((3,7),torch.bfloat16,False,0.0),
    )):
        z = f"classes{i}"
        axis = int(len(shape)>1)
        c = shape[axis]
        data = torch.arange(math.prod(shape)).remainder(13).reshape(shape)/4
        if i == 1:
            data += 1e6
        x = s.tensor(z+"X",data,True,kind)
        k = shape[:axis]+shape[axis+1:]
        labels = torch.arange(math.prod(k)).reshape(k).long()%c
        if labels.numel() > 1:
            labels.flatten()[1] = -100
        t = s.tensor(z+"T",labels,False,torch.int64)
        w = s.tensor(z+"W",torch.arange(1,c+1)/4,False,kind) if weighted else None
        weight = z+"W" if weighted else "null"
        args = f"{z}X,{z}T,{weight}"
        for reduce in (("none","sum","mean") if i<7 else ("none",)):
            y = F.cross_entropy(x,t,w,reduction=reduce,label_smoothing=smooth)
            s.line(f"var {z}{reduce} = nn.functional.cross_entropy({args},reduction:nn.Reduction.{reduce.title()},"
                   f"label_smoothing:{smooth});")
            s.check(z+reduce,z+reduce,y)
            if reduce == "none":
                y.sum().backward()
                s.line(f"{z}none.sum().backward();")
                s.check(z+"dx",z+"X.grad",x.grad)
        if i < 7:
            score = s.tensor(z+"Score",data.neg(),True,kind)
            nll = F.nll_loss(score,t,w,reduction="none")
            nll.sum().backward()
            s.line(f"var {z}NLL = nn.NLLLoss({weight},nn.Reduction.None).forward({z}Score,{z}T);")
            s.check(z+"nll",z+"NLL",nll)
            s.line(f"{z}NLL.sum().backward();")
            s.check(z+"nllDx",z+"Score.grad",score.grad)
    for i,(shape,dims,keep) in enumerate((((7,5),(1,),False), ((2,3,4),(0,2),True),
                                        ((2,0,3),(1,),True), ((2,3,5,7),(-3,-1),False))):
        z = f"lse{i}"
        x = s.tensor(z+"X",torch.linspace(-4,3,math.prod(shape)).reshape(shape))
        y = torch.logsumexp(x,dims,keep)
        d = str(dims[0]) if len(dims)==1 else "new long[] {"+",".join(map(str,dims))+"}"
        s.line(f"var {z}Y = logsumexp({z}X,{d},{str(keep).lower()});")
        s.check(z+"y",z+"Y",y)
        y.sum().backward()
        s.line(f"{z}Y.sum().backward();")
        s.check(z+"g",z+"X.grad",x.grad)
    x = s.tensor("lseInteger",[[1,3,-4],[26,27,28]],False,torch.int64)
    s.check("lseInt","lseInteger.logsumexp(-1)",x.logsumexp(-1))
    x = s.tensor("lseExtreme",[[math.inf,0.],[-math.inf,-math.inf],[math.nan,1]],False)
    s.check("lseExt","lseExtreme.logsumexp(1)",x.logsumexp(1))
    x = s.tensor("ceCurve",torch.linspace(-2,2,21).reshape(3,7))
    labels = s.tensor("ceClasses",[4,-100,1],False,torch.int64)
    f = F.cross_entropy(x,labels) + x.logsumexp(1).mean()
    dx = torch.autograd.grad(f,x,retain_graph=True,create_graph=True)[0]
    hvp = torch.autograd.grad(dx.square().sum(),x)[0]
    s.line("var ceObj = nn.functional.cross_entropy(ceCurve,ceClasses) + ceCurve.logsumexp(1).mean();")
    s.line("var ceD = autograd.grad(new Tensor[] {ceObj},new Tensor[] {ceCurve},retain_graph:true,create_graph:true)[0];")
    s.line("var ceH = autograd.grad(new Tensor[] {ceD.square().sum()},new Tensor[] {ceCurve})[0];")
    s.check("ceDx","ceD",dx)
    s.check("ceHvp","ceH",hvp)
    x = s.tensor("ceProbX",torch.arange(15).reshape(3,5)*.2)
    t = s.tensor("ceProbT",torch.arange(15).reshape(3,5).flip(0).float().softmax(1))
    y = F.cross_entropy(x,t,label_smoothing=.15)
    y.backward()
    s.line("var ceProbY = nn.functional.cross_entropy(ceProbX,ceProbT,label_smoothing:0.15); ceProbY.backward();")
    s.check("ceProb","ceProbY",y)
    s.check("ceProbX","ceProbX.grad",x.grad)
    s.check("ceProbT","ceProbT.grad",t.grad)


def pooling(s):
    # Include fractional last windows, dilation, repeated maxima, NaNs,
    # empty batches and adaptive upsampling with overlapping intervals.
    configs = [
        (1, (2,3,10), 3,2,1,1,True),
        (1, (2,7), 2,1,1,2,False),
        (2, (1,3,6,8), (3,2),(2,3),(1,1),(2,1),True),
        (2, (2,5,4), (2,3),(1,2),(0,1),(1,1),False),
        (3, (2,2,4,5,6), (2,2,3),(2,1,2),(1,0,1),(1,2,1),True),
        (3, (1,3,4,5), (2,3,2),(2,2,1),(1,1,0),(1,1,1),True),
        (2, (0,3,7,8), (3,3),(2,2),(1,1),(1,1),False),
        (2, (1,1,3,6), (3,2),(1,2),(1,1),(1,2),False),
        (1, (1,5), 3,1,1,1,False),
        (2, (2,3,6,7), (2,2),(1,2),(1,0),(1,2),True),
        (3, (2,4,4,6), (2,2,2),(2,2,1),(0,0,0),(1,1,1),False),
    ]
    def arg(x):
        if isinstance(x, tuple):
            return "new long[] { " + ", ".join(map(str,x)) + " }"
        return str(x).lower()
    for i,(rank,shape,kernel,stride,pad,dilation,ceil) in enumerate(configs):
        for maximum in [False, True]:
            z = f"pool{i}{int(maximum)}"
            dtype = {3: torch.float64, 9: torch.float16, 10: torch.bfloat16}.get(i,torch.float32)
            # CPU PyTorch has no reduced avg_pool3d kernel.
            if i == 10 and not maximum:
                dtype = torch.float32
            if i == 7:
                dtype = torch.bfloat16
            data = torch.randint(-3,4,shape) * .25
            if i == 8 and maximum:
                data = torch.tensor([[float('nan'),float('nan'),1.,float('nan'),1.]])
            x = s.tensor(z+"X",data,True,dtype)
            t = x.transpose(-2,-1) if i in (3,7) else x
            src = z+"X" + (".transpose(-2,-1)" if t is not x else "")
            fn = ("max" if maximum else "avg") + f"_pool{rank}d"
            opts = [kernel,stride,pad,dilation,ceil] if maximum else [kernel,stride,pad,ceil,i%2==0]
            if not maximum and i in (3,4):
                opts.append(5)
            call = f"nn.functional.{fn}" + ("_with_indices" if maximum else "")
            s.line(f"var {z}P = {call}({src}, {', '.join(map(arg,opts))});")
            if maximum:
                y,indices = getattr(F,fn)(t,*opts,return_indices=True)
                s.check(z+"I",z+"P.indices",indices)
                s.line(f"var {z}Y = {z}P.output;")
            else:
                y = getattr(F,fn)(t,*opts)
                s.line(f"var {z}Y = {z}P;")
            g = s.tensor(z+"G",torch.randint(-3,4,y.shape)*.25,False,dtype)
            dx, = torch.autograd.grad(y,x,g)
            s.line(f"{z}Y.backward({z}G);")
            s.check(z+"Y",z+"Y",y)
            s.check(z+"X",z+"X.grad",dx)
            if not maximum and i in (2,4):
                s.check(z+"explicit",f"nn.functional.{fn}_backward({z}G,{src},{', '.join(map(arg,opts))})",dx)


def adaptive_pools(s):
    for i,(shape,bins,dtype) in enumerate([
            ((2,3,13),5,torch.float32), ((2,6),9,torch.float64),
            ((2,3,5,7),(3,4),torch.float32), ((1,3,4),(7,5),torch.float32),
            ((2,1,4,3,6),(2,4,3),torch.float32), ((3,3,5,4),(1,2,2),torch.float64),
            ((1,1,5,7),(3,2),torch.float16), ((1,1,6,5),(4,3),torch.bfloat16),
            ((0,3,2,5),(1,1),torch.float32),
            ((1,1,7,9),(0,3),torch.float32)]):
        rank = len(bins) if isinstance(bins, tuple) else 1
        param = str(bins)
        for maximum in [False,True]:
            z = f"apool{i}{int(maximum)}"
            x = s.tensor(z+"X",torch.randint(-4,5,shape)*.25,True,dtype)
            layer = ("AdaptiveMax" if maximum else "AdaptiveAvg") + f"Pool{rank}d"
            s.line(f"var {z}L = nn.{layer}({param});")
            if maximum:
                y,ids = getattr(F,f"adaptive_max_pool{rank}d")(x,bins,True)
                s.line(f"var {z}P = {z}L.forward_with_indices({z}X);")
                s.line(f"var {z}Y = {z}P.Item1;")
                s.check(z+"I",z+"P.Item2",ids)
                s.check(z+"M",f"{z}L.call({z}X)",y)
            else:
                y = getattr(F,f"adaptive_avg_pool{rank}d")(x,bins)
                s.line(f"var {z}Y = {z}L.call({z}X);")
            s.check(z+"Y",z+"Y",y)
            if y.numel() == 0:
                continue
            g = s.tensor(z+"G",torch.randint(-3,4,y.shape)*.25,False,dtype)
            dx, = torch.autograd.grad(y,x,g)
            s.line(f"{z}Y.backward({z}G);")
            s.check(z+"X",z+"X.grad",dx)
            if rank == 3 and not maximum:
                s.check(z+"explicit",f"nn.functional.adaptive_avg_pool3d_backward(zeros_like({z}X),{z}G,{z}X)",dx)

    # Grad-grad for a nonuniform probe exercises the transpose of the
    # max pool scatter. This must re-use the original winner coordinates.
    for i,maximum in enumerate([False,True]):
        z = f"poold{i}"
        x = s.tensor(z+"X",torch.randn(1,2,5,6))
        fn = "max_pool2d" if maximum else "avg_pool2d"
        y = getattr(F,fn)(x,3,1,1)
        g = s.tensor(z+"G",torch.randn_like(y))
        v = s.tensor(z+"V",torch.randn_like(x),False)
        first, = torch.autograd.grad(y,x,g,create_graph=True)
        second, = torch.autograd.grad(first,g,v)
        s.line(f"var {z}Y = nn.functional.{fn}({z}X,3,1,1);")
        s.line(f"var {z}D = autograd.grad(new Tensor[] {{ {z}Y }}, new Tensor[] {{ {z}X }}, "
               f"new Tensor[] {{ {z}G }}, retain_graph:true, create_graph:true)[0];")
        s.check(z+"DD",f"autograd.grad(new Tensor[] {{ {z}D }}, new Tensor[] {{ {z}G }}, "
                f"new Tensor[] {{ {z}V }})[0]",second)


def unpool_and_lp(s):
    for rank,shape,kernel in [(1,(2,3,9),2), (2,(3,5,6),(2,3)), (3,(1,2,5,4,6),(2,2,3))]:
        z = f"unpool{rank}"
        x = s.tensor(z+"X",torch.randn(shape))
        y,i = getattr(F,f"max_pool{rank}d")(x,kernel,return_indices=True)
        out = getattr(F,f"max_unpool{rank}d")(y,i,kernel,output_size=shape[-rank:])
        s.line(f"var {z}L = nn.MaxPool{rank}d({kernel});")
        s.line(f"var {z}P = {z}L.forward_with_indices({z}X);")
        s.line(f"var {z}U = nn.MaxUnpool{rank}d({kernel});")
        source = f"{z}P.Values,{z}P.Indices"
        size = "new long[] { " + ", ".join(map(str,shape[-rank:])) + " }"
        s.line(f"var {z}Y = {z}U.call({source},{size});")
        s.check(z+"Y",z+"Y",out)
        default = getattr(F,f"max_unpool{rank}d")(y,i,kernel)
        s.check(z+"Default",f"{z}U.call({source})",default)
        g = s.tensor(z+"G",torch.randn_like(out),False)
        out.backward(g)
        s.line(f"{z}Y.backward({z}G);")
        s.check(z+"DX",z+"X.grad",x.grad)
    for i,(rank,kernel,p,steps) in enumerate([
            (1,3,2.,2), (1,2,3.,1), (2,(2,3),2.,(2,2)),
            (2,2,1.5,1), (1,3,float("inf"),1), (2,2,-float("inf"),1)]):
        z = f"lp{i}"
        shape = (2,3,9) if rank==1 else (2,2,6,7)
        data = torch.rand(shape)+.2
        if p == 2.:
            data.flatten()[:9] = 0
        x = s.tensor(z+"X",data)
        y = getattr(F,f"lp_pool{rank}d")(x,p,kernel,steps,True)
        exponent = ("double.PositiveInfinity" if p>0 else "double.NegativeInfinity") if math.isinf(p) else str(p)
        s.line(f"var {z}L = nn.LPPool{rank}d({exponent},{kernel},{steps},true);")
        s.line(f"var {z}Y = {z}L.call({z}X);")
        s.check(z+"Y",z+"Y",y)
        y.sum().backward()
        s.line(f"{z}Y.sum().backward();")
        s.check(z+"DX",z+"X.grad",x.grad)


def activation_samples(x):
    return [
        ("nn.CELU(0.8)", F.celu(x, .8)),
        ("nn.ELU(1.3)", F.elu(x, 1.3)),
        ("nn.SELU()", F.selu(x)),
        ("nn.Hardshrink()", F.hardshrink(x)),
        ("nn.Hardsigmoid()", F.hardsigmoid(x)),
        ("nn.Hardswish()", F.hardswish(x)),
        ("nn.Hardtanh(-1,2)", F.hardtanh(x, -1, 2)),
        ("nn.LeakyReLU(0.125)", F.leaky_relu(x, .125)),
        ("nn.RReLU()", F.rrelu(x)),
        ("nn.ReLU6()", F.relu6(x)),
        ("nn.Softplus(1.25,2.5)", F.softplus(x, 1.25, 2.5)),
        ("nn.Softshrink(1.0)", F.softshrink(x, 1.0)),
        ("nn.Softsign()", F.softsign(x)),
        ("nn.Tanhshrink()", F.tanhshrink(x)),
        ("nn.Threshold(0.5,-0.25)", F.threshold(x, .5, -.25)),
        ("nn.Mish()", F.mish(x)),
    ]


def piecewise_activations(s):
    for i, dtype in enumerate([torch.float32, torch.float64]):
        a = "pieces" + str(i)
        data = [-math.inf, -30., -10., -6., -3., -1., -.5, -.1, -.00001, -0., 0.,
                .000001, .5, 1., 1.25, 2., 3., 6., 30., math.inf, math.nan]
        x = s.tensor(a, torch.tensor(data, dtype=dtype).view(3,7), True, dtype)
        for j, (call, out) in enumerate(activation_samples(x)):
            name = f"{a}M{j}"
            s.line(f"var {name} = {call}.forward({a});")
            s.check(name, name, out)
            grad, = torch.autograd.grad(out.sum(), x)
            s.check(name+"D", f"autograd.grad(new Tensor[] {{ {name}.sum() }}, new Tensor[] {{ {a} }})[0]", grad)


def activation_derivatives(s):
    x = s.tensor("act2", [-5., -3., -2., -1., -.6, -.5, -.1, 0., .1, 1., 2., 3., 4.])
    for j, (call, out) in enumerate(activation_samples(x)):
        name = f"act2F{j}"
        d, = torch.autograd.grad(out.sum(), x, create_graph=True)
        s.line(f"var {name} = {call}.forward(act2);")
        s.line(f"var {name}D = autograd.grad(new Tensor[] {{ {name}.sum() }}, new Tensor[] {{ act2 }}, "
               "retain_graph:true, create_graph:true)[0];")
        s.check(name+"D", name+"D", d)
        if call == "nn.Hardsigmoid()":
            try:
                torch.autograd.grad(d.sum(), x)
            except RuntimeError as error:
                assert "hardsigmoid_backward" in str(error)
            else:
                raise AssertionError("Update expected Hardsigmoid second derivative")
            s.line("bool rejectedTwice = false;")
            s.line(f"try {{ autograd.grad(new Tensor[] {{ {name}D.sum() }}, new Tensor[] {{ act2 }}); }}"
                   " catch (InvalidOperationException) { rejectedTwice = true; }")
            s.line('if (!rejectedTwice) throw new Exception("Hardsigmoid second derivative");')
            continue
        dd, = torch.autograd.grad(d.sum(), x)
        s.check(name+"DD", f"autograd.grad(new Tensor[] {{ {name}D.sum() }}, new Tensor[] {{ act2 }})[0]", dd)
    x = s.tensor("act4", torch.linspace(-2, 3, 60).reshape(2,3,2,5))
    for j, (name, out) in enumerate([("nn.Softmax2d()", F.softmax(x,1)), ("nn.Softmin(-1)", F.softmin(x,-1))]):
        key = "act4F" + str(j)
        s.line(f"var {key} = {name}.forward(act4);")
        s.check(key,key,out)
        g, = torch.autograd.grad(out.square().sum(),x)
        s.check(key+"D", f"autograd.grad(new Tensor[] {{ {key}.square().sum() }}, new Tensor[] {{ act4 }})[0]", g)
    for j, (size, slopes) in enumerate([((2,3,2,5), [0.2, -0.5, 1.5]), ((7,), [.2]), ((), [.9]), ((2,3), [.7])]):
        key = f"pact{j}"
        x = s.tensor(key+"X", torch.arange(math.prod(size)).reshape(size).float()-2)
        w = s.tensor(key+"W", slopes)
        y = F.prelu(x,w)
        if not j:
            s.line(f"var {key}Module = nn.PReLU(3);")
            s.line(f"{key}Module.weight = nn.Parameter({key}W);")
            s.line(f"var {key}Y = {key}Module.forward({key}X);")
            weight = key+"Module.weight"
        else:
            s.line(f"var {key}Y = nn.functional.prelu({key}X,{key}W);")
            weight = key+"W"
        s.check(key+"Y", key+"Y", y)
        y.sum().backward()
        s.line(f"{key}Y.sum().backward();")
        s.check(key+"DX",key+"X.grad",x.grad)
        s.check(key+"DW",weight+".grad",w.grad)


def clamp_bounds(s):
    data = [-math.inf,-2.,-1.,0.,1.,2.,math.inf,math.nan]
    x = s.tensor("boundedX",data)
    cases = [("boundedX.clamp(-1,1)", -1, 1), ("clamp_min(boundedX,-1.0)", -1., None),
             ("clamp(boundedX,max:1)", None, 1), ("clip(boundedX,1,-1)", 1, -1),
             ("boundedX.clamp_max(1)", None, 1), ("boundedX.clamp_min(double.NaN)", math.nan, None)]
    for j, (call, a, b) in enumerate(cases):
        y = x.clamp(a,b)
        d, = torch.autograd.grad(y.sum(),x)
        name = "boundedY" + str(j)
        s.line(f"var {name} = {call};")
        s.check(name,name,y)
        s.check(name+"D",f"autograd.grad(new Tensor[] {{ {name}.sum() }},new Tensor[] {{ boundedX }})[0]",d)
    for j, (lower,upper) in enumerate([([[-1.],[0.]],[[1.]]), ([[1.],[-1.]],[[1.],[-2.]]),
                                        ([[math.nan],[0.]],[[0.],[math.nan]]), (None,[[1.],[0.]]),
                                        ([[-1.],[1.]], None)]):
        key = f"boundedT{j}"
        x = s.tensor(key+"X",data)
        a = None if lower is None else s.tensor(key+"A",lower)
        b = None if upper is None else s.tensor(key+"B",upper)
        args = ([f"min:{key}A"] if a is not None else []) + ([f"max:{key}B"] if b is not None else [])
        y = torch.clamp(x,a,b)
        s.line(f"var {key}Y = {key}X.clamp({','.join(args)});")
        s.check(key,key+"Y",y)
        y.sum().backward()
        s.line(f"{key}Y.sum().backward();")
        for suffix, tensor in [("X",x),("A",a),("B",b)]:
            if tensor is not None:
                s.check(key+suffix,key+suffix+".grad",tensor.grad)
    large = 2**55
    values = s.tensor("boundedLong",[-large,1,2,large,large+1,large+3],False,torch.int64)
    s.check("boundedLongY",f"clamp(boundedLong,2L,{large+1}L)",values.clamp(2,large+1))
    s.check("boundedFrac","boundedLong.clamp(0.25,2.0)",values.clamp(.25,2.))
    s.check("boundedInt","boundedLong.relu6()",F.relu6(values))
    s.check("boundedCut",f"boundedLong.threshold({large}L,-1L)",F.threshold(values,large,-1))
    s.check("boundedInplace","clamp_(boundedLong,max:2)",values.clamp_max(2))


def activation_reduced(s):
    for i,dtype in enumerate([torch.float16,torch.bfloat16]):
        key = "actLow" + str(i)
        raw = torch.tensor([-7.5,-3.,-2.,-1.,-.7,-.5,-.02,0.,.001,.5,.7,1.,1.5,2.,3.,6.])
        x = s.tensor(key,raw.view(4,4),True,dtype)
        u = x.T
        for j,(call,y) in enumerate(activation_samples(u)):
            z = f"{key}F{j}"
            s.line(f"var {z} = {call}.forward({key}.T);")
            s.check(z,z,y)
            d, = torch.autograd.grad(y.sum(),x)
            s.check(z+"D",f"autograd.grad(new Tensor[] {{ {z}.sum() }},new Tensor[] {{ {key} }})[0]",d)
        values = s.tensor(key+"In",raw,False,dtype)
        s.line(f"var {key}Alias = nn.functional.hardswish({key}In,inplace:true);")
        s.check(key+"Original",key+"In",F.hardswish(values))
        s.check(key+"Alias",key+"Alias",F.hardswish(values))


def channel_norm_stats(s):
    rng = torch.Generator().manual_seed(821)
    for i, (fn, shape, dtype) in enumerate((
        (F.batch_norm, (5,3), torch.float32),
        (F.batch_norm, (3,4,5), torch.float64),
        (F.batch_norm, (2,3,3,2,4), torch.float32),
        (F.instance_norm, (2,3,17), torch.float32),
        (F.instance_norm, (3,4,2,5), torch.float64),
    )):
        z = f"cstats{i}"
        c = shape[1]
        x = s.tensor(z+"X", torch.randn(shape,generator=rng,dtype=dtype), True, dtype)
        g = s.tensor(z+"G", torch.randn(shape,generator=rng,dtype=dtype), False, dtype)
        w = s.tensor(z+"W", torch.randn(c,generator=rng,dtype=dtype), True, dtype)
        b = s.tensor(z+"B", torch.randn(c,generator=rng,dtype=dtype), True, dtype)
        m = s.tensor(z+"M", torch.randn(c,generator=rng,dtype=dtype), False, dtype)
        v = s.tensor(z+"V", torch.rand(c,generator=rng,dtype=dtype) + .25, False, dtype)
        args = f"{z}X,{z}M,{z}V,{z}W,{z}B"
        for train in (True,False):
            p = z + ("Train" if train else "Eval")
            y = fn(x,m,v,w,b,train,.31,.0023)
            s.line(f"var {p} = nn.functional.{fn.__name__}({args},{str(train).lower()},0.31,0.0023);")
            s.check(p,p,y)
            s.check(p+"mean",z+"M",m)
            s.check(p+"var",z+"V",v)
            (y*g).sum().backward()
            s.line(f"({p}*{z}G).sum().backward();")
            for suffix, t in zip("XWB",(x,w,b)):
                s.check(p+suffix,z+suffix+".grad",t.grad)


def channel_norm_groups(s):
    rng = torch.Generator().manual_seed(174)
    for i, (shape, groups) in enumerate((((3,6),2),((2,6,7),1),((2,6,3,5),3),((3,4,2,1,3),4))):
        z = f"cgroups{i}"
        x = s.tensor(z+"X",torch.randn(shape,generator=rng))
        g = s.tensor(z+"G",torch.randn(shape,generator=rng),False)
        w = s.tensor(z+"W",torch.randn(shape[1],generator=rng))
        b = s.tensor(z+"B",torch.randn(shape[1],generator=rng))
        y = F.group_norm(x,groups,w,b,.0002)
        s.line(f"var {z}Y = nn.functional.group_norm({z}X,{groups},{z}W,{z}B,eps:0.0002);")
        s.check(z+"Y",z+"Y",y)
        (y*g).sum().backward()
        s.line(f"({z}Y*{z}G).sum().backward();")
        for suffix, t in zip("XWB",(x,w,b)):
            s.check(z+suffix,z+suffix+".grad",t.grad)
    for i, (shape, size) in enumerate((((2,5,3),3),((2,3,5,2),4),((1,4,2,3,1),7))):
        z = f"cresponse{i}"
        x = s.tensor(z+"X",torch.randn(shape,generator=rng))
        g = s.tensor(z+"G",torch.randn(shape,generator=rng),False)
        y = F.local_response_norm(x,size,.21,.6,1.3)
        expr = (f"nn.LocalResponseNorm({size},0.21,0.6,1.3).forward({z}X)" if i == 0 else
                f"nn.functional.local_response_norm({z}X,{size},0.21,0.6,1.3)")
        s.line(f"var {z}Y = {expr};")
        s.check(z+"Y",z+"Y",y)
        (y*g).sum().backward()
        s.line(f"({z}Y*{z}G).sum().backward();")
        s.check(z+"X",z+"X.grad",x.grad)


def channel_norm_modules(s):
    rng = torch.Generator().manual_seed(899)
    for i, layer in enumerate((torch.nn.BatchNorm1d,torch.nn.BatchNorm2d,torch.nn.BatchNorm3d,
                               torch.nn.InstanceNorm1d,torch.nn.InstanceNorm2d,torch.nn.InstanceNorm3d)):
        z = f"clayer{i}"
        shape = ((2,3) if i < 3 else (3,)) + (3,)*(1+i%3)
        x = s.tensor(z+"X",torch.randn(shape,generator=rng),False)
        m = layer(3,affine=True,track_running_stats=True)
        s.line(f"var {z} = nn.{layer.__name__}(3, affine:true, track_running_stats:true, {s.device}eps:1e-5);")
        if i < 3:
            m.momentum = None
            s.line(f"{z}.momentum = null;")
        for step in range(2):
            y = m(x + step)
            s.check(z+str(step),f"{z}.forward({z}X.add({step}.0f))",y)
        for attr in ("running_mean","running_var","num_batches_tracked"):
            s.check(z+attr,z+"."+attr,getattr(m,attr))
        m.eval()
        s.line(f"var {z}Copy = nn.{layer.__name__}(3, affine:true, track_running_stats:true, {s.device}eps:1e-5);")
        s.line(f"{z}Copy.load_state_dict({z}.state_dict()); {z}Copy.eval();")
        s.check(z+"Restored",f"{z}Copy.forward({z}X)",m(x))
        m.reset_parameters()
        s.line(f"{z}Copy.reset_parameters();")
        s.check(z+"Reset",f"{z}Copy.forward({z}X)",m(x))
        if i == 3:
            s.check(z+"Untracked",f"nn.InstanceNorm1d(3).forward({z}X)",layer(3)(x))
    x = s.tensor("cgModuleX",torch.randn(2,6,3,4,generator=rng),False)
    s.check("cgModule",f"nn.GroupNorm(2,6,{s.device}eps:0.01).forward(cgModuleX)",torch.nn.GroupNorm(2,6,eps=.01)(x))
    s.line("var cnUntracked = nn.BatchNorm2d(6,affine:false,track_running_stats:false); cnUntracked.eval();")
    s.check("cgUntracked","cnUntracked.forward(cgModuleX)",torch.nn.BatchNorm2d(6,affine=False,track_running_stats=False).eval()(x))


def channel_norm_reduced(s):
    rng = torch.Generator().manual_seed(773)
    for i, dtype in enumerate((torch.float16,torch.bfloat16)):
        z = f"cmixed{i}"
        x = s.tensor(z+"X",torch.randn(3,4,9,generator=rng),True,dtype)
        w = s.tensor(z+"W",torch.randn(4,generator=rng))
        b = s.tensor(z+"B",torch.randn(4,generator=rng))
        m = s.tensor(z+"M",torch.randn(4,generator=rng),False)
        v = s.tensor(z+"V",torch.rand(4,generator=rng),False)
        y = F.batch_norm(x,m,v,w,b,True)
        s.line(f"var {z}Y = nn.functional.batch_norm({z}X,{z}M,{z}V,{z}W,{z}B,training:true);")
        s.check(z+"group", f"nn.functional.group_norm({z}X,2,{z}W,{z}B)",F.group_norm(x,2,w,b))
        s.check(z+"train",z+"Y",y)
        s.check(z+"mean",z+"M",m)
        s.check(z+"var",z+"V",v)
        s.check(z+"infer",f"nn.functional.batch_norm({z}X,{z}M,{z}V,{z}W,{z}B)",F.batch_norm(x,m,v,w,b))
        g = s.tensor(z+"G",torch.randn(x.shape,generator=rng),False,dtype)
        (y*g).sum().backward()
        s.line(f"({z}Y*{z}G).sum().backward();")
        for suffix, t in zip("XWB",(x,w,b)):
            s.check(z+suffix,z+suffix+".grad",t.grad)
    constant = s.tensor("cconstant",torch.ones(3,4,2))
    s.check("cconstant0","nn.functional.instance_norm(cconstant,eps:0.0)",F.instance_norm(constant,eps=0))
    for i, shape in enumerate(((0,4,3),(2,4,0))):
        z = f"cempty{i}"
        x = s.tensor(z+"X",torch.empty(shape))
        w = s.tensor(z+"W",torch.ones(4))
        y = F.batch_norm(x,None,None,w,training=True)
        s.line(f"var {z}Y = nn.functional.batch_norm({z}X,null,null,{z}W,training:true);")
        y.sum().backward()
        s.line(f"{z}Y.sum().backward();")
        s.check(z+"out",z+"Y",y)
        s.check(z+"dx",z+"X.grad",x.grad)
        s.check(z+"dw",z+"W.grad",w.grad)


def channel_norm_higher(s):
    rng = torch.Generator().manual_seed(824)
    for i, kind in enumerate(("batch_norm","instance_norm","group_norm","batch_norm")):
        z = f"chigh{i}"
        x = s.tensor(z+"X",torch.randn(2,4,3,5,generator=rng))
        w = s.tensor(z+"W",torch.randn(4,generator=rng))
        g = s.tensor(z+"G",torch.randn(2,4,3,5,generator=rng),False)
        v = s.tensor(z+"V",torch.randn(2,4,3,5,generator=rng),False)
        if i == 3:
            m = s.tensor(z+"M",torch.randn(4,generator=rng),False)
            a = s.tensor(z+"A",torch.rand(4,generator=rng)+.5,False)
            y = F.batch_norm(x,m,a,w,w,False,eps=.03)
            args = f"{z}X,{z}M,{z}A,{z}W,{z}W,false"
        elif i == 2:
            y = F.group_norm(x,2,w,w,eps=.03)
            args = f"{z}X,2,{z}W,{z}W"
        else:
            y = getattr(F,kind)(x,None,None,w,w,True,eps=.03)
            args = f"{z}X,null,null,{z}W,{z}W,true"
        s.line(f"var {z}Y = nn.functional.{kind}({args},eps:0.03);")
        # Use one leaf for both affine arguments. Filtered backward exercises
        # separate routing of the data and both parameter edges.
        fast_w, = torch.autograd.grad(y,w,g,retain_graph=True)
        s.line(f"var {z}FW = autograd.grad(new Tensor[] {{ {z}Y }},new Tensor[] {{ {z}W }},"
               f"new Tensor[] {{ {z}G }},retain_graph:true)[0];")
        s.check(z+"FW",z+"FW",fast_w)
        dx,dw = torch.autograd.grad(y,(x,w),g,create_graph=True,retain_graph=True)
        s.line(f"var {z}D = autograd.grad(new Tensor[] {{ {z}Y }},new Tensor[] {{ {z}X,{z}W }},"
               f"new Tensor[] {{ {z}G }},create_graph:true,retain_graph:true);")
        s.check(z+"DX",z+"D[0]",dx)
        s.check(z+"DW",z+"D[1]",dw)
        hx,hw = torch.autograd.grad((dx*v).sum()+dw.sum(),(x,w))
        s.line(f"var {z}H = autograd.grad(new Tensor[] {{ ({z}D[0]*{z}V).sum()+{z}D[1].sum() }},"
               f"new Tensor[] {{ {z}X,{z}W }});")
        s.check(z+"HX",z+"H[0]",hx)
        s.check(z+"HW",z+"H[1]",hw)


def stable_unary(s):
    for i, dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z = f"stableU{i}"
        sample = torch.tensor([-1e-28,1e-28,-1e-8,1e-8,-.0,0.,-.12499999,.125,
                               -1.0,-1.25,-.75,-.25,.03125,.25,2.,6.],dtype=dtype)
        x = s.tensor(z, sample.view(2,8),True,dtype)
        for fn in ("log1p","expm1"):
            y = getattr(torch,fn)(x.t())
            name = z+fn
            s.line(f"var {name} = {fn}({z}.t());")
            s.check(name,name,y)
            d, = torch.autograd.grad(y.sum(),x)
            s.check(name+"D",f"autograd.grad(new Tensor[] {{ {name}.sum() }}, new Tensor[] {{ {z} }})[0]",d)
    a = s.tensor("stableInts",[0,1,2,3],False,torch.int64)
    s.check("stableCast","special.expm1(stableInts).log1p()",torch.special.expm1(a).log1p())
    b = s.tensor("stableView",torch.arange(12.).view(3,4)*.0625,False)
    b.t().log1p_()
    s.line("log1p_(stableView.t());")
    s.check("stableWrite1","stableView",b)
    b.expm1_()
    s.check("stableWrite2","stableView.expm1_()",b)
    x = s.tensor("stableHigher",[-.1,.0,.25,1.5],True,torch.float64)
    y = torch.log1p(x)+torch.expm1(x)
    d, = torch.autograd.grad(y.sum(),x,create_graph=True)
    d2, = torch.autograd.grad(d.sum(),x)
    s.line("var stableL = (stableHigher.log1p()+stableHigher.expm1()).sum();")
    s.line("var stableD = autograd.grad(new Tensor[] {stableL}, new Tensor[] {stableHigher}, "
           "retain_graph:true,create_graph:true)[0];")
    s.check("stable2","autograd.grad(new Tensor[] {stableD.sum()}, new Tensor[] {stableHigher})[0]",d2)


def compare_vjp(s, name, expression, output, inputs):
    """A fresh sum seed per invocation keeps broadcasted reverse edges observable."""
    s.line(f"var {name} = {expression};")
    s.check(name, name, output)
    if not inputs:
        return
    adjoints = torch.autograd.grad(output.sum(),tuple(inputs.values()))
    s.line(f"var {name}G = autograd.grad(new Tensor[] {{ {name}.sum() }}, "
           f"new Tensor[] {{ {', '.join(inputs)} }});")
    for i,dx in enumerate(adjoints):
        s.check(f"{name}G{i}",f"{name}G[{i}]",dx)


def binary_probability_losses(s):
    for i,dtype in enumerate((torch.float32,torch.float64)):
        z = f"probLoss{i}"
        p = s.tensor(z+"P",[[.0,1.,.1,.25],[.75,.99,1e-15,1.]],True,dtype)
        y = s.tensor(z+"T",[[1.,0.,.25,.5],[1.,.5,0.,1.]],True,dtype)
        x = s.tensor(z+"X",[[-98.,-8.,-.1,.0],[1.,.4,8.,100.]],True,dtype)
        w = s.tensor(z+"W",[[.25],[1.5]],False,dtype)
        pos = s.tensor(z+"Pos",[.2,1.,2.,3.],False,dtype)
        for j,r in enumerate(("none","sum","mean")):
            red = "nn.Reduction."+r.title()
            pred = f"{z}P" if j != 2 else f"{z}P.t().t()"
            compare_vjp(s,z+f"B{j}",f"nn.BCELoss({z}W,{red}).call({pred},{z}T)",
                        F.binary_cross_entropy(p,y,w,reduction=r),{z+"P":p,z+"T":y})
            pw = pos if j else None
            cp = z+"Pos" if j else "null"
            compare_vjp(s,z+f"L{j}",f"nn.BCEWithLogitsLoss({z}W,{red},pos_weights:{cp}).call({z}X,{z}T)",
                        F.binary_cross_entropy_with_logits(x,y,w,pos_weight=pw,reduction=r),
                        {z+"X":x,z+"T":y})
        compare_vjp(s,z+"ML",f"nn.MultiLabelSoftMarginLoss({z}Pos,nn.Reduction.None).call({z}X,{z}T)",
                    F.multilabel_soft_margin_loss(x,y,pos,reduction="none"),{z+"X":x,z+"T":y})
        compare_vjp(s,z+"KL",f"nn.KLDivLoss(log_target:false,reduction:nn.Reduction.None).call({z}X,{z}T)",
                    F.kl_div(x,y,reduction="none"),{z+"X":x,z+"T":y})
        compare_vjp(s,z+"KLLog",f"nn.functional.kl_div({z}X,{z}T)",
                    F.kl_div(x,y,log_target=True,reduction="none").mean(),{z+"X":x,z+"T":y})
    a = s.tensor("xlogA",[[0.],[1.],[-3.]])
    b = s.tensor("xlogB",[-2.,-1.,-.5,0.,1e-16,2.,math.nan])
    compare_vjp(s,"xlogP","special.xlog1py(xlogA,xlogB)",torch.special.xlog1py(a,b),{"xlogA":a,"xlogB":b})
    compare_vjp(s,"xlogY","xlogy(xlogA,xlogB)",torch.xlogy(a,b),{"xlogA":a,"xlogB":b})
    s.check("xlogScalar","xlogA.xlogy(0.25)",torch.xlogy(a,.25))
    s.check("xlogWrite","xlogy_(xlogA.detach().clone(),3.0)",a.detach().clone().xlogy_(3.))


def regression_margin_losses(s):
    for i,dt in enumerate((torch.float32,torch.float64)):
        z = f"margin{i}"
        a = s.tensor(z+"A",[[-3.,-.5,0.,.25],[.75,1.,1.5,4.]],True,dt)
        b = s.tensor(z+"B",[[.0,.5,-.25,1.],[.5,2.,-.5,-.75]],True,dt)
        t = s.tensor(z+"T",[[1.,-1.,1.,0.],[-1.,0.,1.,-1.]],False,dt)
        q = s.tensor(z+"Q",[-1.,1.],False,torch.int64)
        ab = {z+"A":a,z+"B":b}
        for j,(call,out) in enumerate([
                ("HuberLoss(delta:0.25,reduction:nn.Reduction.None)",F.huber_loss(a,b,delta=.25,reduction="none")),
                ("SmoothL1Loss(beta:0.75)",F.smooth_l1_loss(a,b,beta=.75)),
                ("SmoothL1Loss(beta:0.0)",F.smooth_l1_loss(a,b,beta=0.)),
                ("L1Loss(nn.Reduction.Sum)",F.l1_loss(a,b,reduction="sum")),
                ("MSELoss()",F.mse_loss(a,b))]):
            compare_vjp(s,z+f"M{j}",f"nn.{call}.call({z}A,{z}B)",out,ab)
        compare_vjp(s,z+"HubB",f"nn.functional.huber_loss({z}A,{z}B.select(0,1))",
                    F.huber_loss(a,b[1].expand_as(a)),ab)
        compare_vjp(s,z+"Rank",f"nn.MarginRankingLoss(0.5,nn.Reduction.None).call({z}A,{z}B,{z}T)",
                    F.margin_ranking_loss(a,b,t,margin=.5,reduction="none"),ab)
        compare_vjp(s,z+"Cos",f"nn.CosineEmbeddingLoss(-0.25).call({z}A,{z}B,{z}Q)",
                    F.cosine_embedding_loss(a,b,q,margin=-.25),ab)
        compare_vjp(s,z+"Soft",f"nn.SoftMarginLoss(nn.Reduction.None).call({z}A,{z}T)",
                    F.soft_margin_loss(a,t,reduction="none"),{z+"A":a})
        compare_vjp(s,z+"Hinge",f"nn.HingeEmbeddingLoss().call({z}A,{z}T)",
                    F.hinge_embedding_loss(a,t,margin=1.),{z+"A":a})
        compare_vjp(s,z+"HingeZero",f"nn.functional.hinge_embedding_loss({z}A,{z}T,reduction:nn.Reduction.None)",
                    F.hinge_embedding_loss(a,t,margin=0.,reduction="none"),{z+"A":a})
        c = s.tensor(z+"C",[[.4,.1,-.8,.1],[1.,.3,-1.,.1]],True,dt)
        abc = {z+"A":a,z+"B":b,z+"C":c}
        compare_vjp(s,z+"Tri",f"nn.TripletMarginLoss(margin:1.7,p:1,swap:true).call({z}A,{z}B,{z}C)",
                    F.triplet_margin_loss(a,b,c,margin=1.7,p=1,swap=True),abc)
        compare_vjp(s,z+"Distance",f"nn.TripletMarginWithDistanceLoss((u,v) => (u-v).square().sum(-1),"
                    f"margin:0.25,swap:true,reduction:nn.Reduction.None).call({z}A,{z}B,{z}C)",
                    F.triplet_margin_with_distance_loss(a,b,c,distance_function=lambda u,v: (u-v).square().sum(-1),
                                                        margin=.25,swap=True,reduction="none"),abc)
        compare_vjp(s,z+"Default",f"nn.functional.triplet_margin_with_distance_loss({z}A,{z}B,{z}C)",
                    F.triplet_margin_with_distance_loss(a,b,c),abc)


def likelihood_losses(s):
    for i,dtype in enumerate((torch.float32,torch.float64)):
        z = f"nll{i}"
        x = s.tensor(z+"X",[[.25,.125,.875],[.35,2.,4.]],True,dtype)
        t = s.tensor(z+"T",[[.25,1.,3.],[2.,5.,0.]],True,dtype)
        inputs = {z+"X":x,z+"T":t}
        for j,(log_input,full) in enumerate(((True,False),(False,False),(False,True),(True,True))):
            flags = f"log_input:{str(log_input).lower()}, full:{str(full).lower()}"
            compare_vjp(s,z+f"P{j}",f"nn.PoissonNLLLoss({flags},reduction:nn.Reduction.None).call({z}X,{z}T)",
                        F.poisson_nll_loss(x,t,log_input=log_input,full=full,reduction="none"),inputs)
        for j,data in enumerate(([.2,1.5], [[.8,1.,.1]], [[.125,.5,1.],[0.,2.,.05]])):
            v = z+f"V{j}"
            var = s.tensor(v,data,True,dtype)
            compare_vjp(s,z+f"G{j}",f"nn.GaussianNLLLoss(true,0.125f,nn.Reduction.None).call({z}X,{z}T,{v})",
                        F.gaussian_nll_loss(x,t,var,full=True,eps=.125,reduction="none"),{**inputs,v:var})


def class_margins(s):
    for i,dt in enumerate((torch.float32,torch.float64)):
        z = f"cm{i}"
        x = s.tensor(z+"X", [[-1.,0.,1.,1.5], [.5,-.7,-3.,2.], [-.1,.8,.125,.625]],True,dt)
        t = s.tensor(z+"T",[1,0,3],False,torch.int64)
        w = s.tensor(z+"W",[.2,3.,.1,.5],False,dt)
        labels = s.tensor(z+"L",[[1,2,-1,0],[3,3,0,-1],[-1,3,-1,1]],False,torch.int64)
        for j,r in enumerate(("none","sum","mean")):
            red = "nn.Reduction."+r.title()
            for p in (1,2):
                weight = w if p == 2 else None
                wc = z+"W" if p == 2 else "null"
                out = F.multi_margin_loss(x,t,p=p,margin=.875,weight=weight,reduction=r)
                compare_vjp(s,z+f"U{j}{p}",f"nn.MultiMarginLoss({p},0.875,{wc},{red}).call({z}X,{z}T)",
                            out,{z+"X":x})
            compare_vjp(s,z+f"M{j}",f"nn.MultiLabelMarginLoss({red}).call({z}X,{z}L)",
                        F.multilabel_margin_loss(x,labels,reduction=r),{z+"X":x})
        compare_vjp(s,z+"Row",f"nn.functional.multi_margin_loss({z}X.select(0,0),{z}T.select(0,0),"
                    f"reduction:nn.Reduction.None)",F.multi_margin_loss(x[0],t[0],reduction="none"),{z+"X":x})
        compare_vjp(s,z+"Flat",f"nn.functional.multi_label_margin_loss({z}X.select(0,1),{z}L.select(0,1),"
                    f"nn.Reduction.None)",F.multilabel_margin_loss(x[1],labels[1],reduction="none"),{z+"X":x})
    x = s.tensor("cmWide",torch.cos(torch.arange(3*257,dtype=torch.float32)).reshape(257,3))
    labels = torch.full((3,257),-1,dtype=torch.int64)
    labels[0,:6] = torch.tensor([256,0,13,13,19,255])
    labels[1,:] = torch.arange(257)
    t = s.tensor("cmWideT",labels,False,torch.int64)
    compare_vjp(s,"cmStrided","nn.MultiLabelMarginLoss(nn.Reduction.None).call(cmWide.t(),cmWideT)",
                F.multilabel_margin_loss(x.t(),t,reduction="none"),{"cmWide":x})


def ctc_sequences(s):
    # Includes repeated symbols, a zero-length sequence, an impossible
    # alignment, and unused padding containing deliberately invalid IDs.
    for i,dt in enumerate((torch.float32,torch.float64)):
        z = f"ctc{i}"
        a = torch.arange(7*5*4,dtype=dt).sin().view(5,7,4).log_softmax(-1)
        x = s.tensor(z+"X",a,True,dt)
        l = s.tensor(z+"L",[7,5,4,2,0],False,torch.int64)
        k = s.tensor(z+"K",[3,3,0,2,0],False,torch.int32)
        y = s.tensor(z+"Y",[[0,1,1,90],[3,3,0,91],[99,99,99,99],[1,1,70,71],[99,90,91,92]],False,torch.int64)
        t = s.tensor(z+"T",[0,1,1,3,3,0,1,1],False,torch.int32)
        for j,(red,zero,pad) in enumerate((("none",True,True),("mean",True,False),
                                          ("sum",True,True),("none",False,False))):
            val = F.ctc_loss(x.transpose(0,1),y if pad else t,l,k,blank=2,reduction=red,zero_infinity=zero)
            call = f"nn.CTCLoss(2,{str(zero).lower()},nn.Reduction.{red.title()})"
            compare_vjp(s,z+f"V{j}",f"{call}.call({z}X.transpose(0,1),{z}{'Y' if pad else 'T'},{z}L,{z}K)",
                        val,{z+"X":x})
    u = s.tensor("ctcSingle",torch.tensor([[-.4,-1.],[-1.2,-.2],[-.8,-.3],[-1.2,-.2]]))
    il = s.tensor("ctcSingleI",4,False,torch.int32)
    tl = s.tensor("ctcSingleL",2,False,torch.int64)
    ids = s.tensor("ctcSingleIds",[1,1],False,torch.int64)
    compare_vjp(s,"ctcS","nn.functional.ctc_loss(ctcSingle,ctcSingleIds,ctcSingleI,ctcSingleL,"
                "reduction:nn.Reduction.None)",F.ctc_loss(u,ids,il,tl,reduction="none"),{"ctcSingle":u})
    v = s.tensor("ctcZero",torch.zeros(1,2,2).log_softmax(-1))
    ti = s.tensor("ctcZeroT",[1],False,torch.int64)
    il = s.tensor("ctcZeroI",[0,0],False,torch.int64)
    tl = s.tensor("ctcZeroL",[1,0],False,torch.int64)
    compare_vjp(s,"ctcImpossible","nn.functional.ctc_loss(ctcZero,ctcZeroT,ctcZeroI,ctcZeroL,"
                "reduction:nn.Reduction.None)", F.ctc_loss(v,ti,il,tl,reduction="none"),{"ctcZero":v})


def ctc_long_targets(s):
    # Check both sides of the 129-state scan/step boundary. Reverse
    # initialization depends on each row's own final frame, not T - 1.
    for n in (64,65):
        z = f"ctcEdge{n}"
        t = n + 4
        labels = (torch.arange(n) % 2) + 1
        ids = s.tensor(z+"Ids",torch.stack([labels,3-labels]),False,torch.int64)
        il = s.tensor(z+"In",[t,t-3],False,torch.int32)
        tl = s.tensor(z+"Len",[n,n-2],False,torch.int32)
        logits = torch.arange(t*2*3).float().cos().view(t,2,3)
        logits[:n].scatter_add_(2,ids.T.unsqueeze(-1),torch.full((n,2,1),2.8))
        p = s.tensor(z+"X",logits.log_softmax(-1))
        val = F.ctc_loss(p,ids,il,tl,reduction="none")
        compare_vjp(s,z+"V",f"nn.functional.ctc_loss({z}X,{z}Ids,{z}In,{z}Len,reduction:nn.Reduction.None)",
                    val,{z+"X":p})
        if n == 65:
            loss = F.ctc_loss(p[:,0],ids[0],il[0],tl[0],reduction="sum")
            compare_vjp(s,z+"S",f"nn.CTCLoss(reduction:nn.Reduction.Sum).call("
                        f"{z}X.select(1,0),{z}Ids.select(0,0),{z}In.select(0,0),{z}Len.select(0,0))",
                        loss,{z+"X":p})


def reduced_losses(s):
    for i,dt in enumerate((torch.float16,torch.bfloat16)):
        z = f"smallLoss{i}"
        x = s.tensor(z+"X",[-8.,-.8,.25,2.,6.,.3,0.],True,dt)
        p = s.tensor(z+"P",[.0,.1,.25,.5,.79,.995,1.],True,dt)
        t = s.tensor(z+"T",[.0,1.,.7,.1,.5,.25,.0],True,dt)
        for j,(fun,op,inp,left,kwargs) in enumerate((
            (F.binary_cross_entropy,"binary_cross_entropy",p,"P",{}),
            (F.binary_cross_entropy_with_logits,"binary_cross_entropy_with_logits",x,"X",{}),
            (F.kl_div,"kl_div",x,"X",dict(log_target=False)),
            (F.kl_div,"kl_div",x,"X",dict(log_target=True)),
            (F.huber_loss,"huber_loss",x,"X",dict(delta=.5)),
            (F.smooth_l1_loss,"smooth_l1_loss",x,"X",dict(beta=.5)),
        )):
            opts = "".join(f"{k}:{str(v).lower()}," for k,v in kwargs.items())
            expr = f"nn.functional.{op}({z}{left},{z}T,{opts}reduction:nn.Reduction.None)"
            compare_vjp(s,z+f"L{j}",expr,fun(inp,t,reduction="none",**kwargs),{z+left:inp,z+"T":t})


def ctc_window_edges(s):
    # Targets cross state 64 in both directions. A repeated pair spans
    # the boundary, preventing a skip. Final frames straddle time windows.
    frames = 97
    labels = torch.arange(70).repeat(4,1) % 3 + 1
    labels[:,32] = labels[:,31]
    labels[:,64] = labels[:,63]
    ids = s.tensor("windowIds",labels,False,torch.int32)
    il = s.tensor("windowIn",[97,65,32,0],False,torch.int64)
    tl = s.tensor("windowLengths",[70,62,22,0],False,torch.int64)
    data = torch.arange(frames*4*4).reshape(frames,4,4).float().sin()
    p = s.tensor("windowX",data.log_softmax(-1))
    value = F.ctc_loss(p,ids,il,tl,reduction="none")
    compare_vjp(s,"windowCTC","nn.CTCLoss(reduction:nn.Reduction.None).call("
                "windowX,windowIds,windowIn,windowLengths)",value,{"windowX":p})


def logits(s):
    for i,dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z = f"logit{i}"
        x = s.tensor(z+"X",[-.1,0.,.1,.125,.25,.5,.875,.9,1.,1.1],True,dtype)
        for j,eps in enumerate((None,-.01,.0,.1,.875)):
            expr = f"special.logit({z}X)" if eps is None else f"logit({z}X,eps:{eps})"
            compare_vjp(s,z+f"P{j}",expr,torch.logit(x,eps),{z+"X":x})
        s.check(z+"Mut",f"logit_({z}X.detach().clone(),0.125)",x.detach().clone().logit_(.125))
    a = s.tensor("logitInt",[-1,0,1,2],False,torch.int32)
    s.check("logitCast","logitInt.logit(0.125)",a.logit(.125))
    p = s.tensor("logitSecond",[.1,.25,.375,.5,.8,.9])
    grad = torch.autograd.grad(p.logit(.125).sum(),p,create_graph=True)[0]
    s.line("var lFirst = autograd.grad(new Tensor[] {logitSecond.logit(.125).sum()}, "
           "new Tensor[] {logitSecond}, create_graph:true, retain_graph:true)[0];")
    compare_vjp(s,"lCurvature","lFirst",grad,{"logitSecond":p})


def check_optimizers(s, prefix, cases, steps=9):
    # Reuse resident gradients, then vary signs, magnitudes and zero entries.
    # Deliberately leave one parameter without a gradient on some iterations.
    for k, (name, reference, lr, options) in enumerate(cases):
        for dtype in (torch.float32, torch.float64):
            z = f"{prefix}{k}{'f' if dtype == torch.float32 else 'd'}"
            s.line("{")
            p = s.tensor(z+"P", [[1.01, -2.3, 0], [-.125, .03, 2**-16]], True, dtype)
            q = s.tensor(z+"Q", [.8125, -.0625, 1.25], True, dtype)
            gradients = [
                s.tensor(z+f"G{i}", samples, False, dtype)
                for i, samples in enumerate((
                    [[.1, -.25, 0], [.0001, 0, -.3125]],
                    [[-.15, 0, 0], [.25, -.875, .004]],
                    [[.0625, -.03, 1.5], [0, -.75, 0]],
                ))
            ]
            dq = s.tensor(z+"D", [-.125, -.0075, 0], False, dtype)
            opt = reference([p, q], lr=lr, **options)
            def option(key, value):
                if key == "etas":
                    return f"etaminus: {value[0]}, etaplus: {value[1]}"
                if key == "step_sizes":
                    return f"min_step: {value[0]}, max_step: {value[1]}"
                return f"{key}: {str(value).lower()}"
            kwargs = "".join(", " + option(k, v) for k, v in options.items())
            s.line(f"using var {z}O = optim.{name}(new Tensor[] {{ {z}P, {z}Q }}, {lr}{kwargs});")
            for step in range(steps):
                if step == 4:
                    opt.param_groups[0]["lr"] = lr / 3
                    s.line(f"{z}O.LearningRate = {lr / 3};")
                opt.zero_grad(set_to_none=True)
                s.line(f"{z}O.zero_grad();")
                index = (step // 2 + step // 5) % 3
                p.grad = gradients[index]
                s.line(f"{z}P.grad = {z}G{index};")
                if step % 3 != 1:
                    q.grad = dq
                    s.line(f"{z}Q.grad = {z}D;")
                opt.step()
                s.line(f"{z}O.step();")
                if step in (0, 1, 5, steps - 1):
                    # .values exposes a mutable array and drops the mirror.
                    s.check(f"{z}p{step}", z+"P.clone()", p)
                    s.check(f"{z}q{step}", z+"Q.clone()", q)
            s.check(z+"grad", z+"D", dq)
            s.line("}")


def adaptive_steps(s):
    check_optimizers(s, "adapt", [
        ("SGD", torch.optim.SGD, .015, dict(maximize=True, weight_decay=.07)),
        ("SGD", torch.optim.SGD, .03, dict(momentum=.9, dampening=.25, weight_decay=.01)),
        ("SGD", torch.optim.SGD, .01, dict(momentum=.5, nesterov=True, maximize=True)),
        ("Adagrad", torch.optim.Adagrad, .02, dict(lr_decay=.3, weight_decay=.025,
                                                 initial_accumulator_value=.02, eps=.001)),
        ("Adagrad", torch.optim.Adagrad, .02, {}),
        ("Adadelta", torch.optim.Adadelta, .75, dict(rho=.8, weight_decay=.007, maximize=True)),
        ("RMSProp", torch.optim.RMSprop, .01, {}),
        ("RMSProp", torch.optim.RMSprop, .01, dict(momentum=.75, maximize=True)),
        ("RMSProp", torch.optim.RMSprop, .01, dict(centered=True, alpha=.85)),
        ("RMSProp", torch.optim.RMSprop, .01, dict(centered=True, momentum=.8, alpha=.92, weight_decay=.01)),
        ("Adam", torch.optim.Adam, .003, dict(amsgrad=True, weight_decay=.003, maximize=True)),
        ("AdamW", torch.optim.AdamW, .006, dict(weight_decay=.13)),
    ])


def schedule_steps(s):
    check_optimizers(s, "scheduled", [
        ("Rprop", torch.optim.Rprop, .02, dict(etas=(.45, 1.25), step_sizes=(.004, .025))),
        ("Rprop", torch.optim.Rprop, .015, dict(maximize=True)),
        ("ASGD", torch.optim.ASGD, .13, dict(lambd=.08, t0=1.5, weight_decay=.07, maximize=True)),
        ("Adamax", torch.optim.Adamax, .007, dict(eps=.0003, weight_decay=.125)),
    ], steps=12)


def moment_steps(s):
    check_optimizers(s, "moment", [
        ("RAdam", torch.optim.RAdam, .013, dict(eps=.001, weight_decay=.005)),
        ("NAdam", torch.optim.NAdam, .007, dict(momentum_decay=.3, eps=.0002, weight_decay=.013)),
    ], steps=15)


def lbfgs_steps(s):
    for i, (dtype, iters, evaluations, history) in enumerate((
        (torch.float32, 4, 5, 2),
        (torch.float64, 5, 3, 1),
        (torch.float64, 1, 2, 4),
    )):
        s.line("{")
        z = f"lb{i}"
        x = s.tensor(z+"X", [[2.5, -1.25], [0.5, -0.125]], True, dtype)
        w = s.tensor(z+"W", [[2, .5], [.25, -1]], False, dtype)
        b = s.tensor(z+"B", [-.5, .125], True, dtype)
        idle = s.tensor(z+"I", [19, -21], True, dtype)
        opt = torch.optim.LBFGS([x, b, idle], lr=.5, max_iter=iters, max_eval=evaluations,
                                tolerance_grad=1e-7, tolerance_change=1e-12, history_size=history)
        s.line(f"using var {z}O = optim.LBFGS(new Tensor[] {{ {z}X, {z}B, {z}I }}, lr: .5, "
               f"max_iter: {iters}, max_eval: {evaluations}, tolerange_grad: 1e-7, "
               f"tolerance_change: 1e-12, history_size: {history});")
        s.line(f"int {z}Count = 0;")
        s.line(f"Func<Tensor> {z}Closure = () => {{ {z}Count++; {z}O.zero_grad(); "
               f"var f = ({z}X * {z}W).square().sum() + {z}B.square().sum(); f.backward(); return f; }};")
        calls = 0
        def closure():
            nonlocal calls
            calls += 1
            opt.zero_grad()
            loss = (x * w).square().sum() + b.square().sum()
            loss.backward()
            return loss
        for j in range(3):
            loss = opt.step(closure)
            s.check(z+f"loss{j}", z+"O.step("+z+"Closure)", loss)
            s.line(f'if ({z}Count != {calls}) throw new Exception("LBFGS closure calls {z} step {j}");')
            s.check(z+f"x{j}", z+"X.clone()", x)
            s.check(z+f"b{j}", z+"B.clone()", b)
            s.check(z+f"grad{j}", z+"X.grad", x.grad)
        s.check(z+"idle", z+"I", idle)
        s.line("}")


def interpolation(s):
    modes = dict(nearest="Nearest", linear="Linear", bilinear="Bilinear", bicubic="Bicubic",
                 trilinear="Trilinear", area="Area", **{"nearest-exact": "NearestExact"})
    cases = [
        ("nearest", (2,2,5), (9,), None, False, False),
        ("nearest", (1,2,4), (1.23,), None, False, False),
        ("nearest", (1,1,4), (2.23,), None, False, False),
        ("nearest-exact", (1,2,4), (1.23,), None, False, False),
        ("nearest", (1,2,5,7), (1.43,0.8), None, False, False),
        ("nearest-exact", (2,2,4,5), (7,2), None, False, False),
        ("nearest", (2,1,3,2,5), (5,1,8), None, False, False),
        ("nearest-exact", (1,2,2,3,4), (0.9,1.8,1.4), None, True, False),
        ("linear", (2,3,7), (11,), True, False, False),
        ("linear", (1,2,9), (0.47,), False, False, False),
        ("linear", (1,2,9), (0.47,), False, True, False),
        ("bilinear", (1,2,5,7), (8,3), False, False, False),
        ("bilinear", (1,2,4,1), (1,8), True, False, False),
        ("bicubic", (2,1,3,4), (9,7), False, False, False),
        ("bicubic", (2,1,1,6), (2,1), True, False, False),
        ("bicubic", (1,1,6,5), (1.34,1.9), False, False, False),
        ("bicubic", (1,1,4,4), (1.23,1.23), False, False, False),
        ("bicubic", (1,1,4,4), (1.23,1.5), False, False, False),
        ("bilinear", (1,1,4,4), (1.23,1.5), False, False, True),
        ("bicubic", (1,1,4,4), (1.23,1.23), False, False, True),
        ("trilinear", (1,2,3,4,5), (6,2,7), False, False, False),
        ("trilinear", (1,1,5,2,3), (1,3,4), True, False, False),
        ("area", (2,1,4), (7,), None, False, False),
        ("area", (1,2,3,6), (1.7,0.61), None, False, False),
        ("area", (2,1,4,3,2), (1,2,3), None, False, False),
        ("bilinear", (1,2,8,13), (3,5), False, False, True),
        ("bicubic", (1,2,9,11), (3,5), False, False, True),
        ("bilinear", (1,2,7,5), (2,9), True, False, True),
        ("bicubic", (2,2,7,3), (12,2), True, False, True),
        ("bicubic", (1,1,3,4), (1,1), True, False, True),
        ("bilinear", (0,3,5,4), (8,7), False, False, False),
        ("bilinear", (1,2,7,5), (5,11), False, False, False, torch.float64),
        ("bicubic", (2,1,5,4), (3,7), False, False, True, torch.float64),
        ("nearest-exact", (2,2,5,6), (3,7), None, False, False, torch.float16),
        ("nearest", (1,1,4,3,5), (5,4,3), None, False, False, torch.bfloat16),
        ("bilinear", (1,2,2,4), (4,8), False, False, False, torch.float16),
        ("trilinear", (1,1,2,3,4), (4,6,8), False, False, False, torch.bfloat16),
    ]
    for mode in ["nearest","nearest-exact","bilinear","bicubic"]:
        for aa in ([False,True] if mode in ("bilinear","bicubic") else [False]):
            cases.append((mode,(1,2,5,8),(9,3),None if "nearest" in mode else False,False,aa,torch.uint8))
    for i,(mode,shape,arg,align,recompute,aa,*types) in enumerate(cases):
        dtype = types[0] if types else torch.float32
        z = f"resize{i}"
        grad = dtype != torch.uint8
        data = torch.randint(-12,13,shape)/8 if grad else torch.randint(0,256,shape)
        x = s.tensor(z+"X",data,grad,dtype)
        scaled = isinstance(arg[0],float)
        opt = "scale_factor" if scaled else "size"
        kind = "double" if scaled else "long"
        ac = str(align).lower() if align is not None else "null"
        config = f"{opt}: new {kind}[] {{ {', '.join(map(str,arg))} }}, mode: InterpolationMode.{modes[mode]}"
        config += f", align_corners: {ac}, recompute_scale_factor: {str(recompute).lower()}, antialias: {str(aa).lower()}"
        reverse = i in (5,11,15,24,28)
        inp = x.transpose(-1,-2) if reverse else x
        src = z+"X"+(".transpose(-1,-2)" if reverse else "")
        y = F.interpolate(inp,mode=mode,align_corners=align,recompute_scale_factor=recompute,
                          antialias=aa,**{opt:arg})
        s.line(f"var {z}Y = nn.functional.interpolate({src},{config});")
        s.check(z+"Y",z+"Y",y)
        if not grad:
            continue
        second = i in (0,5,8,13,16,19,21,22)
        v = s.tensor(z+"V",torch.randint(-7,8,y.shape)/4,second,dtype)
        dx = torch.autograd.grad(y,x,v,create_graph=second)[0]
        s.line(f"var {z}G = autograd.grad(new Tensor[] {{ {z}Y }}, new Tensor[] {{ {z}X }}, "
               f"new Tensor[] {{ {z}V }}, create_graph:{str(second).lower()})[0];")
        s.check(z+"D",z+"G",dx)
        if second:
            dd = torch.autograd.grad(dx.sum(),v)[0]
            s.check(z+"H",f"autograd.grad(new Tensor[] {{ {z}G.sum() }},new Tensor[] {{ {z}V }})[0]",dd)
        if i in (0,4,6):
            rank = len(shape)-2
            if rank == 1:
                args = "9,null"
                back = "9,5,null"
            else:
                args = f"null,new double[] {{ {', '.join(map(str,arg))} }}" if scaled else f"new long[] {{ {', '.join(map(str,arg))} }}"
                back = f"{z}X.shape,"+args
            s.check(z+"F",f"nn.functional.upsample_nearest{rank}d({z}X,{args})",y)
            s.check(z+"B",f"nn.functional.upsample_nearest{rank}d_backward({z}V,{back})",dx)
    x = s.tensor("usX",torch.randn(2,1,3,7),False)
    s.line("var usSize = new long[] { 6,4 };")
    s.line("var usL = nn.Upsample(usSize, mode:UpsampleMode.Bilinear, align_corners:true);")
    expected = F.interpolate(x,(6,4),mode="bilinear",align_corners=True)
    s.check("usM","usL.call(usX)",expected)
    s.check("usBF","nn.functional.upsample_bilinear(usX,usSize,align_corners:true)",expected)
    s.check("usN","nn.functional.upsample_nearest(usX,usSize)",F.interpolate(x,(6,4)))
    s.check("usF","nn.functional.upsample(usX,usSize)",F.interpolate(x,(6,4)))


def shuffle_and_bilinear(s):
    for i,(name,shape,k,dtype) in enumerate([
        ("pixel_shuffle",(12,3,7),2,torch.float32),
        ("pixel_shuffle",(2,1,9,5,2),3,torch.float64),
        ("pixel_shuffle",(1,8,2,3),2,torch.float16),
        ("pixel_shuffle",(0,8,2,4),2,torch.float32),
        ("pixel_shuffle",(2,4,3,2),2,torch.uint8),
        ("pixel_unshuffle",(2,3,10,6),2,torch.float32),
        ("pixel_unshuffle",(1,2,3,6,9),3,torch.float64),
        ("pixel_unshuffle",(2,3,4,6),2,torch.bfloat16),
        ("pixel_unshuffle",(0,4,2,2),2,torch.float32),
        ("pixel_unshuffle",(2,4,2,6),2,torch.int64),
        ("channel_shuffle",(2,6,7),2,torch.float32),
        ("channel_shuffle",(1,9,3,2,5),3,torch.float64),
        ("channel_shuffle",(1,4,2,3),2,torch.int32),
    ]):
        z = f"shuffle{i}"
        grad = dtype.is_floating_point
        x = s.tensor(z+"X",torch.randint(0,17,shape),grad,dtype)
        expr = z+"X"
        a = x
        if len(shape)>3 and shape[0] != 0:
            a = a.transpose(-1,-2)
            expr += ".transpose(-1,-2)"
        if name == "channel_shuffle":
            y = torch.channel_shuffle(a,k)
            call = f"{expr}.channel_shuffle({k})"
        else:
            y = getattr(F,name)(a,k)
            call = f"nn.functional.{name}({expr},{k})"
        s.line(f"var {z}Y = {call};")
        s.check(z+"Y",z+"Y",y)
        # ATen 2.14 cannot form the inverse shuffle for empty batches.
        # Check those output shapes here and the empty VJP in TorchShuffle.
        if grad and y.numel():
            v = s.tensor(z+"V",torch.randint(-4,8,y.shape),False,dtype)
            dx = torch.autograd.grad(y,x,v)[0]
            s.check(z+"G",f"autograd.grad(new Tensor[] {{ {z}Y }},new Tensor[] {{ {z}X }},new Tensor[] {{ {z}V }})[0]",dx)

    for i,(shape,classes) in enumerate([((2,3),7),((6,7),-1),((),-1),((0,3),11),((1,3,2),5)]):
        z = f"labels{i}"
        x = s.tensor(z,torch.randint(0,5,shape),False,torch.int64)
        arg = z
        if i == 1:
            arg += ".t()"
            x = x.t()
        s.check(z+"Hot",f"nn.functional.one_hot({arg},{classes})",F.one_hot(x,classes))

    for i,(batch,a,b,m,dtype,bias) in enumerate([
        ((),5,3,4,torch.float32,False), ((2,4),3,7,5,torch.float32,True),
        ((3,),3,5,2,torch.float64,True), ((2,1,2),7,3,2,torch.float16,False),
        ((4,),3,2,5,torch.bfloat16,True), ((0,),3,2,4,torch.float32,False),
    ]):
        z = f"bilinear{i}"
        args = {}
        for suffix,dims in [("X",batch+(a,)),("Y",batch+(b,)),("W",(m,a,b)),("B",(m,))]:
            if suffix != "B" or bias:
                args[z+suffix] = s.tensor(z+suffix,torch.randint(-4,5,dims)/8,True,dtype)
        ref = F.bilinear(*args.values())
        compare_vjp(s,z+"Out",f"nn.functional.bilinear({', '.join(args)})",ref,args)


def fractional_pooling(s):
    cases = [
        ((2,3,8,13),(3,2),(4,6),torch.float32),
        ((3,9,7),(2,3),(4,5),torch.float32),
        ((1,3,13,10),(3,4),(.65,.48),torch.float64),
        ((2,3,10,11),(3,3),(1,4),torch.float16),
        ((1,2,18,17),(2,4),(9,8),torch.bfloat16),
        ((0,3,7,8),(2,2),(2,3),torch.float32),
        ((1,2,7,8),(2,2),(0,2),torch.float32),
        ((2,3,7,5,9),(2,3,2),(5,2,4),torch.float32),
        ((2,6,8,5),(3,3,2),(3,2,4),torch.float32),
        ((1,2,5,6,9),(2,3,3),(.6,.35,.6),torch.float64),
        ((1,2,5,8,7),(2,2,2),(3,4,1),torch.float16),
        ((2,3,6,8,9),(2,3,4),(3,4,3),torch.bfloat16),
    ]
    for i,(shape,kernel,arg,dtype) in enumerate(cases):
        r = len(kernel)
        z = f"fractional{i}"
        data = torch.randint(-8,9,shape)/4
        x = s.tensor(z+"X",data,True,dtype)
        ratio = isinstance(arg[0],float)
        option = "output_ratio" if ratio else "output_size"
        kind = "double" if ratio else "long"
        call = f"nn.functional.fractional_max_pool{r}d_with_indices"
        spatial = ", ".join(map(str,kernel))
        extent = ", ".join(map(str,arg))
        torch.manual_seed(76358+i)
        s.line(f"manual_seed({76358+i});")
        view = i in (1,8)
        src = z+"X"+(".transpose(-2,-1)" if view else "")
        y,ids = getattr(F,f"fractional_max_pool{r}d")(x.transpose(-2,-1) if view else x,kernel,
                                                       return_indices=True,**{option:arg})
        s.line(f"var {z} = {call}({src}, new long[] {{ {spatial} }}, {option}:new {kind}[] {{ {extent} }});")
        s.check(z+"Y",z+".Values",y)
        s.check(z+"Ids",z+".Indices",ids)
        v = s.tensor(z+"V",torch.randint(-9,9,y.shape,generator=torch.Generator().manual_seed(i+3))/8,True,dtype)
        double = i in (0,1,7)
        dx = torch.autograd.grad(y,x,v,create_graph=double)[0]
        s.line(f"var {z}G = autograd.grad(new Tensor[] {{ {z}.Values }}, new Tensor[] {{ {z}X }}, "
               f"new Tensor[] {{ {z}V }}, create_graph:{str(double).lower()})[0];")
        s.check(z+"D",z+"G",dx)
        if double:
            dd = torch.autograd.grad(dx.sum(),v)[0]
            s.check(z+"H",f"autograd.grad(new Tensor[] {{ {z}G.sum() }},new Tensor[] {{ {z}V }})[0]",dd)
        s.check(z+"Rng","rand(4)",torch.rand(4))


def affine_grids(s):
    for i,(size,align,dtype) in enumerate([
        ((2,3,4,7),False,torch.float32), ((3,2,6,1),True,torch.float32),
        ((2,1,5,4,3),True,torch.float64), ((1,2,1,3,8),False,torch.float32),
        ((2,3,2,4),False,torch.float16), ((2,1,4,2,2),True,torch.bfloat16),
    ]):
        rank = len(size)-2
        z = f"affine{i}"
        theta = s.tensor(z+"T",torch.randint(-8,9,(size[0],rank+1,rank))/8,True,dtype)
        with warnings.catch_warnings():
            warnings.filterwarnings("ignore",message="Since version 1.3.0, affine_grid")
            y = F.affine_grid(theta.transpose(-1,-2),size,align_corners=align)
        v = s.tensor(z+"Seed",torch.randint(-4,5,y.shape)/4,False,dtype)
        shape = ", ".join(map(str,size))
        s.line(f"var {z}Y = nn.functional.affine_grid({z}T.transpose(-1,-2),new long[] {{ {shape} }},"
               f"align_corners:{str(align).lower()});")
        s.check(z+"Y",z+"Y",y)
        dt = torch.autograd.grad(y,theta,v)[0]
        s.check(z+"G",f"autograd.grad(new Tensor[] {{ {z}Y }},new Tensor[] {{ {z}T }},"
                      f"new Tensor[] {{ {z}Seed }})[0]",dt)


def grid_sampling(s):
    cases = []
    for mode in ["bilinear","nearest","bicubic"]:
        for padding in ["zeros","border","reflection"]:
            for corners in [False,True]:
                for r in ([2] if mode=="bicubic" else [2,3]):
                    dims = (2,3,5,4) if r==2 else (1,2,3,2,5)
                    target = (3,7) if r==2 else (4,2,3)
                    cases.append((mode,padding,corners,dims,target,torch.float32))
    cases += [
        ("bilinear","reflection",True,(1,3,1,4),(2,5),torch.float64),
        ("bilinear","reflection",False,(2,1,1,3,1),(2,3,4),torch.float64),
        ("bicubic","border",True,(1,2,4,6),(7,5),torch.float64),
        ("bilinear","zeros",False,(1,2,4,4),(3,5),torch.float16),
        ("nearest","reflection",True,(1,2,2,4,4),(4,2,3),torch.bfloat16),
        ("bilinear","zeros",False,(1,3,5,6),(0,2),torch.float32),
        ("bilinear","zeros",False,(1,0,3,4),(1,2),torch.float32),
        ("bilinear","zeros",False,(0,2,3,4),(1,2),torch.float32),
    ]
    for i,(mode,padding,align,shape,out,dtype) in enumerate(cases):
        r = len(out)
        z = f"grid{i}"
        x = s.tensor(z+"X",torch.randint(-8,9,shape)/8,True,dtype)
        coords = torch.randint(-27,28,(shape[0],)+out+(r,))/8
        if coords.numel() >= 21:
            coords.reshape(-1,r)[:7] = torch.tensor([-1.,-.5,0.,.5,1.,1.25,-2.])[:,None]
        g = s.tensor(z+"Q",coords,True,dtype)
        image = x.transpose(-1,-2) if i%3==1 else x
        points = g.transpose(1,2) if i%3==0 else g
        a = z+"X"+(".transpose(-1,-2)" if i%3==1 else "")
        b = z+"Q"+(".transpose(1,2)" if i%3==0 else "")
        y = F.grid_sample(image,points,mode=mode,padding_mode=padding,align_corners=align)
        v = s.tensor(z+"Seed",torch.randint(-4,5,y.shape)/4,False,dtype)
        dx,dg = torch.autograd.grad(y,(x,g),v)
        s.line(f"var {z}Y = nn.functional.grid_sample({a},{b},GridSampleMode.{mode.title()},"
               f"GridSamplePaddingMode.{padding.title()},{str(align).lower()});")
        s.check(z+"Y",z+"Y",y)
        s.line(f"var {z}Grad = autograd.grad(new Tensor[] {{ {z}Y }},"
               f"new Tensor[] {{ {z}X,{z}Q }},new Tensor[] {{ {z}Seed }});")
        s.check(z+"DX",z+"Grad[0]",dx)
        s.check(z+"DQ",z+"Grad[1]",dg)


def embedding_bags(s):
    # Repeated tokens, all-negative columns, tied maxima and a padding row
    # whose values are nonzero exercise both scatter and winner selection.
    table = [[3., -4., 2.], [6., 5., -2.], [3., -2., 0.], [-2., -6., 3.], [-1., -5., 3.]]
    for i, (mode, weighted, scale, last, dense, dtype) in enumerate([
            ("sum", False, False, False, False, torch.float32),
            ("mean", False, True, True, False, torch.float32),
            ("max", False, False, False, False, torch.float32),
            ("sum", True, True, True, False, torch.float32),
            ("sum", True, False, False, True, torch.float32),
            ("mean", False, True, False, True, torch.float32),
            ("max", False, False, True, True, torch.float32),
            ("sum", True, False, True, False, torch.float64),
            ("max", False, False, False, False, torch.float64),
            ("mean", False, False, False, True, torch.float64),
            ("sum", True, False, False, False, torch.float16),
            ("max", False, False, True, False, torch.float16),
            ("sum", True, False, True, False, torch.bfloat16),
            ("max", False, False, False, True, torch.bfloat16)]):
        tag = f"eb{i}"
        kind = torch.int32 if not dense and i%2==0 else torch.int64
        data = [[0,2,3,4], [1,1,1,1], [2,0,2,1], [4,3,4,4]]
        x = s.tensor(tag+"I",torch.tensor(data) if dense else torch.tensor(data).flatten(),False,kind)
        w = s.tensor(tag+"W",table,False,dtype)
        offsets = None
        if not dense:
            offsets = s.tensor(tag+"O",[0,0,4,8,12,12]+([16] if last else []),False,kind)
        samples = None
        if weighted:
            samples = s.tensor(tag+"S",(torch.arange(16)%7-3).reshape(x.shape)*0.25,True,dtype)
        module = torch.nn.EmbeddingBag.from_pretrained(w,freeze=False,mode=mode,padding_idx=1,
                   include_last_offset=last,scale_grad_by_freq=scale)
        y = module(x,offsets,per_sample_weights=samples)
        seed = s.tensor(tag+"G",torch.arange(y.numel()).reshape(y.shape)%5-2,False,dtype)
        y.backward(seed)
        s.line(f"var {tag} = nn.EmbeddingBag_from_pretrained({tag}W,freeze:false,"
               f"mode:EmbeddingBagMode.{mode.title()},padding_index:1,"
               f"include_last_offset:{str(last).lower()},scale_grad_by_freq:{str(scale).lower()});")
        args = [tag+"I"]
        if not dense or weighted:
            args.append(tag+"O" if not dense else "null")
        if weighted:
            args.append(tag+"S")
        s.line(f"var {tag}Y = {tag}.call({', '.join(args)});")
        s.line(f"{tag}Y.backward({tag}G);")
        s.check(tag,tag+"Y",y)
        s.check(tag+"DW",tag+".weight.grad",module.weight.grad)
        if weighted:
            s.check(tag+"DS",tag+"S.grad",samples.grad)

    # Both the table and token order are strided. Renorm mutates the source.
    ids = s.tensor("ebFlat", [[0,2],[2,3],[4,3]], False, torch.int64)
    w = s.tensor("ebStrided",torch.tensor(table).t(),True)
    y = F.embedding_bag(ids.t(),w.t(),mode="mean",max_norm=1.5,norm_type=1.0,padding_idx=-1)
    compare_vjp(s,"ebStridedOut","nn.functional.embedding_bag(ebFlat.t(),ebStrided.t(),"
                "max_norm:1.5,norm_type:1.0,padding_idx:-1)",y,{"ebStrided":w})
    s.check("ebRenorm","ebStrided",w)
    flat = s.tensor("ebNone",torch.empty(0),False,torch.int64)
    offsets = s.tensor("ebStops",[0,0,0],False,torch.int64)
    w = s.tensor("ebZeroW",table,True)
    y = F.embedding_bag(flat,w,offsets,mode="max")
    compare_vjp(s,"ebEmpty","nn.functional.embedding_bag(ebNone,ebZeroW,ebStops,mode:EmbeddingBagMode.Max)",
                y,{"ebZeroW":w})


def module_parameters(s, tag, module):
    """Use named, deterministic parameters and check every gradient by name."""
    s.line(f"var {tag}P = {tag}.named_parameters();")
    s.line(f"if ({tag}P.Length != {len(list(module.parameters()))}) throw new Exception(\"{tag} count\");")
    inputs = {}
    for j, (name, value) in enumerate(module.named_parameters()):
        expr = f"{tag}P[{j}].parameter"
        s.line(f'if ({tag}P[{j}].name != "{name}") throw new Exception("{tag} expected {name}");')
        weights = s.tensor(f"{tag}W{j}", ((torch.arange(value.numel())*11+j*7)%29-14).reshape(value.shape)/32,
                           False, value.dtype)
        with torch.no_grad():
            value.copy_(weights)
        s.line(f"using (no_grad()) {{ {expr}.copy_({tag}W{j}); }}")
        inputs[expr] = value
    return inputs


def recurrent_cells(s):
    for i,(kind,nonlin,batch,bias,init,dtype) in enumerate([
            ("RNNCell","tanh",3,True,True,torch.float32),
            ("RNNCell","relu",0,False,False,torch.float64),
            ("GRUCell",None,3,True,True,torch.float32),
            ("GRUCell",None,0,False,False,torch.float64),
            ("LSTMCell",None,3,True,True,torch.float32),
            ("LSTMCell",None,0,False,False,torch.float64),
            ("GRUCell",None,0,True,True,torch.float32),
            ("LSTMCell",None,0,True,True,torch.float32)]):
        z = f"cell{i}"
        kwargs = {"nonlinearity":nonlin} if nonlin else {}
        mod = getattr(torch.nn,kind)(4,5,bias=bias,dtype=dtype,**kwargs)
        opt = "nonLinearity:nn.NonLinearities.ReLU," if nonlin=="relu" else ""
        s.line(f"var {z} = nn.{kind}(4,5,{opt}bias:{str(bias).lower()},{s.device}dtype:{dtype_name(dtype)});")
        inputs = module_parameters(s,z,mod)
        def vector(name,n):
            vals = torch.linspace(-.8,.7,(batch or 1)*n,dtype=dtype)
            mat = s.tensor(z+name,vals.view(batch,n) if batch else vals,True,dtype)
            inputs[z+name] = mat
            return mat
        x = vector("X",4)
        h = vector("H",5) if init else None
        state = ",h0:"+z+"H" if init else ""
        if kind=="LSTMCell" and init:
            h = (h,vector("C",5))
            state = f",h0_c0:({z}H,{z}C)"
        y = mod(x,h)
        method = "call" if init else "forward"
        source = f"{z}.{method}(input:{z}X{state})"
        if kind=="LSTMCell":
            s.line(f"var {z}Pair = {source};")
            source = f"stack(new Tensor[] {{ {z}Pair.Item1,{z}Pair.Item2 }})"
            y = torch.stack(y)
        compare_vjp(s,z+"Y",source,y,inputs)


def check_recurrent(s, tag, kind, layers, batch_first, bidirectional, use_bias, init, dtype,
                    packed=False, unbatched=False, drop=0.0, training=False):
    z = tag
    nonlin = {"nonlinearity":"relu"} if kind=="RNN" and layers>1 else {}
    mod = getattr(torch.nn,kind)(3,2,layers,bias=use_bias,batch_first=batch_first,
                                dropout=drop,bidirectional=bidirectional,dtype=dtype,**nonlin)
    mod.train(training)
    opt = "nonLinearity:nn.NonLinearities.ReLU," if nonlin else ""
    s.line(f"var {z} = nn.{kind}(3,2,{layers},{opt}bias:{str(use_bias).lower()},"
           f"batchFirst:{str(batch_first).lower()},dropout:{drop},bidirectional:{str(bidirectional).lower()},"
           f"{s.device}dtype:{dtype_name(dtype)});")
    if not training:
        s.line(f"{z}.eval();")
    params = module_parameters(s,z,mod)
    def source(label,shape):
        values = ((torch.arange(math.prod(shape))*7+len(params))%23-11).reshape(shape)/16
        data = s.tensor(z+label,values,True,dtype)
        params[z+label] = data
        return data
    shape = (4,3) if unbatched else (3,4,3) if batch_first else (4,3,3)
    hidden_shape = (layers*(2 if bidirectional else 1),) + (() if unbatched else (3,)) + (2,)
    x = source("X",shape)
    h = source("H",hidden_shape) if init else None
    state = f",h0:{z}H" if init else ""
    if kind=="LSTM" and init:
        h = (h,source("C",hidden_shape))
        state = f",h0_c0:({z}H,{z}C)"
    first = str(batch_first).lower()
    if packed:
        lengths = torch.tensor([2,4,2])
        x = torch.nn.utils.rnn.pack_padded_sequence(x,lengths,batch_first,False)
        s.line(f"var {z}I = nn.utils.rnn.pack_padded_sequence({z}X,"
               f"tensor(new long[] {{2,4,2}},device:CPU),{first},enforce_sorted:false);")
        for name in ("data","sorted_indices","unsorted_indices","batch_sizes"):
            s.check(z+"In"+name,f"{z}I.{name}",getattr(x,name))
    expr = z+("I" if packed else "X")
    s.line(f"{z}.flatten_parameters();")
    s.line(f"var {z}Result = {z}.call(input:{expr}{state});")
    out,hid = mod(x,h)
    if use_bias and kind!="RNN" and not training:
        member = ".Item1.data" if packed else ".Item1"
        s.line(f"using (no_grad()) {{ var {z}Frozen = {z}.call(input:{expr}{state});")
        s.check(z+"Frozen",z+"Frozen"+member,out.data if packed else out)
        s.line("}")
    result = z+"Result.Item1"
    if packed:
        s.check(z+"Data",result+".data",out.data)
        out,lens = torch.nn.utils.rnn.pad_packed_sequence(out,batch_first,-1.25,6)
        s.line(f"var {z}Pad = nn.utils.rnn.pad_packed_sequence({result},{first},-1.25,total_length:6);")
        s.check(z+"Lengths",z+"Pad.Item2",lens)
        result = z+"Pad.Item1"
    tensors = [out,*hid] if kind=="LSTM" else [out,hid]
    outputs = [result]+[z+f"Result.Item{i+2}" for i in range(len(tensors)-1)]
    for j,(value,ref) in enumerate(zip(outputs,tensors)):
        s.check(z+f"Output{j}",value,ref)
    combined = torch.cat([t.flatten() for t in tensors])
    seed = s.tensor(z+"G",((torch.arange(combined.numel())*11)%17-8)/16,False,dtype)
    compare_vjp(s,z+"Y","cat(new Tensor[] {"+",".join(v+".flatten()" for v in outputs)+"})*"+z+"G",
                combined*seed,params)


def recurrent_layers(s):
    for i,args in enumerate([
            ("RNN",1,False,False,True,False,torch.float32),
            ("RNN",2,True,True,False,True,torch.float64),
            ("GRU",1,True,False,True,True,torch.float32),
            ("GRU",2,False,True,True,False,torch.float32),
            ("LSTM",1,False,True,True,True,torch.float32),
            ("LSTM",2,True,False,False,False,torch.float64),
            ("LSTM",2,True,True,True,True,torch.float32)]):
        check_recurrent(s,f"sequence{i}",*args,unbatched=i==5,drop=0.4 if i in (1,6) else 0.0)


def packed_sequences(s):
    for i,args in enumerate([
            ("RNN",1,True,True,True,False,torch.float32),
            ("GRU",2,False,True,True,True,torch.float32),
            ("LSTM",2,True,True,True,True,torch.float32),
            ("LSTM",1,False,False,False,False,torch.float64)]):
        check_recurrent(s,f"packed{i}",*args,packed=True)
    for i,first in enumerate([True,False]):
        z = f"packList{i}"
        xs = {z+str(j):s.tensor(z+str(j),torch.arange(n*4).reshape(n,2,2)/4-j)
              for j,n in enumerate((1,3,2,3))}
        items = list(xs.values())
        seq = torch.nn.utils.rnn.pack_sequence(items,enforce_sorted=False)
        s.line(f"var {z} = new Tensor[] {{" + ",".join(xs) + "};")
        s.line(f"var {z}Seq = nn.utils.rnn.pack_sequence({z},enforce_sorted:false);")
        s.check(z+"Values",z+"Seq.data",seq.data)
        pad = torch.nn.utils.rnn.pad_sequence(items,batch_first=first,padding_value=-2.5)
        order = str(first).lower()
        s.check(z+"Raw",f"nn.utils.rnn.pad_sequence({z},{order},-2.5)",pad)
        compare_vjp(s,z+"Round",f"nn.utils.rnn.pad_packed_sequence({z}Seq,{order},-2.5).Item1",
                    pad,xs)


def recurrent_higher(s):
    for j,kind in enumerate(["GRUCell","LSTMCell"]):
        z = "cellHigher"+str(j)
        m = getattr(torch.nn,kind)(3,2)
        s.line(f"var {z} = nn.{kind}(3,2,{s.device}dtype:float32);")
        module_parameters(s,z,m)
        x = s.tensor(z+"X",[[.5,.75,-.7],[-.1,.7,-.2]])
        h = s.tensor(z+"H",[[.3,.7],[-.1,.4]])
        v = s.tensor(z+"V",[[.3,-.7,.2],[.1,.4,-.5]],False)
        # Reusing the same h for hidden and cell tests two distinct edges.
        if kind=="GRUCell":
            y = m(x,h)
            s.line(f"var {z}Y = {z}.call({z}X,{z}H);")
        else:
            hot,c = m(x,(h,h))
            y = hot+c*0.25
            s.line(f"var {z}Pair = {z}.call({z}X,({z}H,{z}H));")
            s.line(f"var {z}Y = {z}Pair.Item1+{z}Pair.Item2*0.25;")
        s.check(z+"OnlyH",f"autograd.grad(new Tensor[] {{ {z}Y.sum() }},"
                f"new Tensor[] {{ {z}H }},retain_graph:true)[0]",
                torch.autograd.grad(y.sum(),h,retain_graph=True)[0])
        di,dj = torch.autograd.grad(y.sum(),(m.bias_ih,m.bias_hh),create_graph=True,retain_graph=True)
        s.line(f"var {z}DB = autograd.grad(new Tensor[] {{ {z}Y.sum() }},"
               f"new Tensor[] {{ {z}.bias_ih,{z}.bias_hh }},create_graph:true,retain_graph:true);")
        s.check(z+"DBI",z+"DB[0]",di)
        s.check(z+"DBH",z+"DB[1]",dj)
        ddi,ddj = torch.autograd.grad(di.square().sum()+dj.sum(),(m.bias_ih,m.bias_hh),retain_graph=True)
        s.line(f"var {z}DDB = autograd.grad(new Tensor[] {{ {z}DB[0].square().sum()+{z}DB[1].sum() }},"
               f"new Tensor[] {{ {z}.bias_ih,{z}.bias_hh }},retain_graph:true);")
        s.check(z+"DDBI",z+"DDB[0]",ddi)
        s.check(z+"DDBH",z+"DDB[1]",ddj)
        dx,dh = torch.autograd.grad(y.sum(),(x,h),create_graph=True)
        s.line(f"var {z}D = autograd.grad(new Tensor[] {{ {z}Y.sum() }},"
               f"new Tensor[] {{ {z}X,{z}H }},create_graph:true,retain_graph:true);")
        s.check(z+"DX",z+"D[0]",dx)
        s.check(z+"DH",z+"D[1]",dh)
        compare_vjp(s,z+"Second",f"({z}D[0]*{z}V).sum()+{z}D[1].sum()",(dx*v).sum()+dh.sum(),
                    {z+"X":x,z+"H":h})


def device_slice_gradients(s):
    for i,(axis,start,stop,step) in enumerate([(0,1,7,2),(1,1,4,1),(1,1,6,2),(2,0,4,1)]):
        z = f"sliceGrad{i}"
        x = s.tensor(z+"X",torch.arange(7*6*5).reshape(7,6,5)/32)
        indices = [slice(None)]*3
        indices[axis] = slice(start,stop,step)
        a = x[tuple(indices)]
        v = s.tensor(z+"V",torch.linspace(-1,2,a.numel()).reshape(a.shape).transpose(0,2),False)
        seed = v.transpose(0,2)
        compare_vjp(s,z+"Y",f"{z}X.slice({axis},{start},{stop},{step})*{z}V.transpose(0,2)",
                    a*seed,{z+"X":x})


def multihead_attention(s):
    # Self-attention, shared KV, independent projections, learned/zero
    # tokens, additive masks and blocked boolean positions.
    for i,(layout,weights,extra,zero,bias,mode,single,dtype) in enumerate([
            ("self",True,False,False,True,"none",False,torch.float32),
            ("self",False,False,False,True,"bool",False,torch.float32),
            ("shared",True,False,False,True,"heads",False,torch.float64),
            ("shared",False,True,True,True,"heads",False,torch.float32),
            ("separate",True,True,False,False,"bool",False,torch.float32),
            ("separate",True,False,True,True,"heads",True,torch.float64),
            ("cross",False,False,False,True,"blocked",False,torch.float32),
            ("cross",True,False,False,True,"bool",True,torch.float32),
            ("self",False,False,False,False,"none",False,torch.float32)]):
        z = f"mha{i}"
        kd,vd = (3,5) if layout=="separate" else (4,4)
        m = torch.nn.MultiheadAttention(4,2,dropout=.25,bias=bias,add_bias_kv=extra,add_zero_attn=zero,
                                        kdim=kd,vdim=vd,dtype=dtype).eval()
        s.line(f"var {z} = nn.MultiheadAttention(4,2,0.25,{str(bias).lower()},{str(extra).lower()},"
               f"{str(zero).lower()},{kd},{vd}).to({s.device}type:{dtype_name(dtype)});")
        s.line(f"{z}.eval();")
        inputs = module_parameters(s,z,m)
        b,l,t = (1 if single else 2),3,(3 if layout=="self" else 5)
        def source(tag,n,d):
            shape = (n,d) if single else (n,b,d)
            data = ((torch.arange(n*b*d)*11+len(inputs))%31-15).reshape(shape)/16
            a = s.tensor(z+tag,data,True,dtype)
            inputs[z+tag] = a
            return a
        q = source("Q",l,4)
        k = q if layout=="self" else source("K",t,kd)
        v = k if layout in ("self","shared") else source("V",t,vd)
        args = [z+"Q",z+("Q" if k is q else "K"),z+("Q" if v is q else "K" if v is k else "V")]
        mask,pad = None,None
        if mode!="none":
            if mode=="heads":
                shape = (b*2,l,t)
                mask = s.tensor(z+"Mask",((torch.arange(math.prod(shape))%7-3)/8).reshape(shape),True,dtype)
                pad = s.tensor(z+"Pad",torch.arange(b*t).reshape(b,t)/8,True,dtype)
                inputs[z+"Mask"] = mask
                inputs[z+"Pad"] = pad
            else:
                block = torch.arange(l*t).reshape(l,t)%5==3
                if mode=="blocked":
                    block[1,:]=True
                mask = s.tensor(z+"Mask",block,False,torch.bool)
                pad = s.tensor(z+"Pad",torch.arange(b*t).reshape(b,t)%7==1,False,torch.bool)
            if single:
                pad = pad[0]
            args.append("key_padding_mask:"+z+"Pad"+("[0]" if single else ""))
            args.append("attn_mask:"+z+"Mask")
        if not weights:
            args.append("need_weights:false")
        out,attn = m(q,k,v,key_padding_mask=pad,need_weights=weights,attn_mask=mask)
        s.line(f"var {z}Pair = {z}.call({', '.join(args)});")
        s.check(z+"Out",z+"Pair.Item1",out)
        obj = out.square().sum()
        expr = z+"Pair.Item1.square().sum()"
        if weights:
            s.check(z+"Weights",z+"Pair.Item2",attn)
            obj = obj + attn.square().sum()
            expr += "+"+z+"Pair.Item2.square().sum()"
        else:
            s.line(f'if (!{z}Pair.Item2.IsInvalid) throw new Exception("{z} expected invalid weights");')
        compare_vjp(s,z+"Loss",expr,obj,inputs)


def transformer_layers(s):
    for i,kind in enumerate(["EncoderLayer","DecoderLayer","Encoder","Decoder","Transformer","Transformer"]):
        z = f"trans{i}"
        dtype = torch.float64 if i in (0,3,5) else torch.float32
        activation = "gelu" if i%2 else "relu"
        layer = "DecoderLayer" if "Decoder" in kind else "EncoderLayer"
        base = f"(4,2,7,0.2,nn.Activations.{('GELU' if i%2 else 'ReLU')})"
        if kind=="Transformer":
            module = torch.nn.Transformer(4,2,1,1,7,0.2,activation=activation,dtype=dtype)
            expression = "nn.Transformer(4,2,1,1,7,0.2,nn.Activations."+("GELU" if i%2 else "ReLU")+")"
        else:
            module = getattr(torch.nn,"Transformer"+layer)(4,2,7,0.2,activation=activation,dtype=dtype)
            expression = "nn.Transformer"+layer+base
            if not kind.endswith("Layer"):
                module = getattr(torch.nn,"Transformer"+kind)(module,2)
                expression = "nn.Transformer"+kind+"("+expression+",2)"
        module.eval()
        s.line(f"var {z} = {expression}.to({s.device}type:{dtype_name(dtype)});")
        s.line(f"{z}.eval();")
        params = module_parameters(s,z,module)
        def make(tag,n):
            x = s.tensor(z+tag,((torch.arange(n*8)*7+i)%23-11).reshape(n,2,4)/16,True,dtype)
            params[z+tag] = x
            return x
        x = make("X",4)
        src_mask = s.tensor(z+"SM",torch.ones(4,4).triu(1),False,torch.bool)
        src_pad = s.tensor(z+"SP",[[0,0,0,1],[0,1,0,0]],False,torch.bool)
        if "Encoder" in kind:
            y = module(x,src_mask,src_pad)
            args = [z+"X",z+"SM",z+"SP"]
        else:
            t = make("T",3)
            tgt_mask = s.tensor(z+"TM",torch.ones(3,3).triu(1),False,torch.bool)
            tgt_pad = s.tensor(z+"TP",[[0,0,1],[0,1,0]],False,torch.bool)
            cross = s.tensor(z+"MM",[[0,0,0,1],[1,0,0,0],[0,0,1,0]],False,torch.bool)
            if "Decoder" in kind:
                y = module(t,x,tgt_mask,cross,tgt_pad,src_pad)
                args = [z+k for k in ("T","X","TM","MM","TP","SP")]
            elif i==4:
                y = module(x,t,src_mask,tgt_mask,cross,src_pad,tgt_pad,src_pad)
                args = [z+k for k in ("X","T","SM","TM","MM","SP","TP","SP")]
            else:
                y = module(x,t)
                args = [z+"X",z+"T"]
        s.line(f"var {z}Y = {z}.call({', '.join(args)});")
        s.check(z+"Out",z+"Y",y)
        seed = s.tensor(z+"Seed",torch.linspace(-.8,.7,y.numel()).reshape(y.shape),False,dtype)
        compare_vjp(s,z+"Loss",f"{z}Y*{z}Seed",y*seed,params)


def safe_attention(s):
    # A strided Boolean mask must retain the whole row exclusion convention
    # through the head dimension. Use Dv != D so the reference uses math SDPA.
    q = s.tensor("safeQ", torch.randn(2, 2, 4, 5))
    k = s.tensor("safeK", torch.randn(2, 2, 33, 5))
    v = s.tensor("safeV", torch.randn(2, 2, 33, 3))
    mask = torch.arange(33).unsqueeze(1) <= torch.tensor([-1, 0, 31, 32])
    m = s.tensor("safeM", mask, False, torch.bool)
    y = F.scaled_dot_product_attention(q, k, v, m.T)
    s.line("var safeOut = nn.functional.scaled_dot_product_attention(safeQ,safeK,safeV,attn_mask:safeM.T);")
    compare_vjp(s,"safeBackward","safeOut",y,{"safeQ":q, "safeK":k, "safeV":v})


def range_factories(s):
    device = s.device
    for j,(args,cs) in enumerate((
        ((12,),"12"), ((1,16,3),"1,16,3"), ((57,-11,-7),"57,-11,-7"),
        ((3,3),"3,3"), ((-1.3,6.7,1.7),"-1.3,6.7,1.7"), ((0.5,1.1,.1),"0.5,1.1,0.1"),
        ((9007199254740993,9007199254741001),"9007199254740993L,9007199254741001L"))):
        for k,dtype in enumerate((None, torch.int64, torch.int32, torch.float64, torch.float32,
                                  torch.float16, torch.bfloat16, torch.int8, torch.uint8, torch.int16)):
            if j == 6 and dtype not in (None,torch.int64,torch.int32):
                continue
            kwargs = "null" if dtype is None else dtype_name(dtype)
            s.check(f"range{j}T{k}", f"arange({cs},{device}dtype:{kwargs})", torch.arange(*args,dtype=dtype))
    for k,dtype in enumerate((torch.int64,torch.uint8,torch.float64,torch.float32,torch.float16,torch.bfloat16)):
        for n in (0,1,11):
            arg = f"{n},{device}dtype:{dtype_name(dtype)}"
            lower = 0.7 if dtype == torch.uint8 else -3.7
            s.check(f"linear{k}N{n}", f"linspace({lower},4.4,{arg})", torch.linspace(lower,4.4,n,dtype=dtype))
            s.check(f"geometric{k}N{n}", f"logspace(1,4,{arg},@base:2)",torch.logspace(1,4,n,base=2,dtype=dtype))
    s.line(f"var realSequence=arange(0.0,3.0,0.25,{device}requires_grad:true);")
    s.line("realSequence.square().sum().backward();")
    s.check("sequenceG","realSequence.grad",2*torch.arange(0,3,0.25))


def broadcast_rows(s):
    for j, (a,b) in enumerate((((3,2051),(2051,)), ((3,2,5,7),(1,1,5,7)),
        ((2,5,7),(5,1)), ((4,3,2,7),(3,1,7)), ((4,1,65),(1,65)), ((7,3,5),(5,3)))):
        z = f"rowOp{j}"
        x = s.tensor(z+"X",torch.rand(a)+0.5)
        y = s.tensor(z+"Y",torch.rand(b)+0.5)
        rhs, v = (z+"Y.T",y.T) if j==5 else (z+"Y",y)
        prec = f"{z}X"
        # One non-symmetric seed per operation exposes reductions over
        # the leading dimensions of either operand.
        for k,(l,r,t,u) in enumerate(((prec,rhs,x,v),(rhs,prec,v,x))):
            for op in ("add","sub","mul","div"):
                alpha = -0.375 if op in ("add","sub") else None
                extra = "" if alpha is None else ",alpha:-0.375f"
                out = getattr(torch,op)(t,u,**({} if alpha is None else {"alpha":alpha}))
                name = z+op+str(k)
                s.line(f"var {name} = {l}.{op}({r}{extra});")
                s.check(name,name,out)
                out.square().sum().backward()
                s.line(f"{name}.square().sum().backward();")
        s.check(z+"GX",z+"X.grad",x.grad)
        s.check(z+"GY",z+"Y.grad",y.grad)


def column_reductions(s):
    for j,(shape,axis,dtype) in enumerate([
        ((3,65),0,torch.float32),((1,5,3,31),1,torch.float32),
        ((64,37),0,torch.float32),((65,37),0,torch.float32),
        ((4,7,3),1,torch.float32),((2,19),0,torch.float16),
        ((3,7),0,torch.bfloat16),((0,13),0,torch.float32),
    ]):
        name = f"column{j}"
        values = ((torch.arange(math.prod(shape))*13)%43-21).reshape(shape)/32
        x = s.tensor(name+"X",values,True,dtype)
        s.check(name+"Sum",f"{name}X.sum({axis})",x.sum(axis))
        s.check(name+"Mean",f"{name}X.mean({axis},true)",x.mean(axis,keepdim=True))
        if x.numel()>0:
            target = (x.sum(axis).square()+x.mean(axis)).sum()
            compare_vjp(s,name+"V",f"({name}X.sum({axis}).square()+{name}X.mean({axis})).sum()",
                        target,{name+"X":x})


def arithmetic_updates(s):
    for i, dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16,
                               torch.int64,torch.int32,torch.int16,torch.int8,torch.uint8)):
        z = f"axpy{i}"
        x = s.tensor(z+"X",[[2,3,4],[6,7,8]],False,dtype)
        y = s.tensor(z+"Y",[4,2,1],False,dtype)
        s.check(z+"Add",f"add_({z}X.clone(),{z}Y,alpha:3)",x.clone().add_(y,alpha=3))
        s.check(z+"Sub",f"subtract_({z}X.clone(),{z}Y)",x.clone().sub_(y))
        s.check(z+"Mul",f"multiply_({z}X.clone(),{z}Y)",x.clone().mul_(y))
        s.check(z+"Scalar",f"{z}X.clone().add_(2,3).mul_(4).sub_(1)",x.clone().add_(2,alpha=3).mul_(4).sub_(1))
        s.check(z+"Stride",f"{z}X.clone().t().subtract_(1).mul_(2)",x.clone().t().sub_(1).mul_(2))
        s.check(z+"Column",f"{z}X.clone().mul_({z}X.narrow(1,0,1))",x.clone().mul_(x[:,:1]))
    b = s.tensor("axpyBool",[True,False,True],False,torch.bool)
    s.check("BoolUpdate","axpyBool.clone().mul_(false).add_(true)",b.clone().mul_(False).add_(True))
    big = s.tensor("axpyLong",[9007199254740997,-14,7],False,torch.int64)
    s.check("LongUpdate","axpyLong.clone().add_(axpyLong,9007199254740993L)",big.clone().add_(big,alpha=9007199254740993))
    for i, dtype in enumerate((torch.float32,torch.float64)):
        z = f"axgrad{i}"
        x = s.tensor(z+"X",[[0.5,1.5,-3.],[-5.,7.,11.]],True,dtype)
        b = s.tensor(z+"B",[.125,-1.,1.5],True,dtype)
        inputs = {z+"X":x,z+"B":b}
        out = x.mul(2).add_(b,alpha=1.125).mul_(b).sub_(x)
        compare_vjp(s,z+"Chain",f"{z}X.mul(2).add_({z}B,alpha:1.125).mul_({z}B).sub_({z}X)",out,inputs)
        out = x.clone()
        out.add_(out)
        s.line(f"var {z}Self = {z}X.clone();")
        compare_vjp(s,z+"Alias",f"{z}Self.add_({z}Self)",out,{z+"X":x})
        out = x.detach().clone().mul_(b)
        compare_vjp(s,z+"Start",f"{z}X.detach().clone().mul_({z}B)",out,{z+"B":b})


def division_modes(s):
    for i, dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16,
                               torch.int64,torch.int32,torch.int16,torch.int8,torch.uint8)):
        z = f"qr{i}"
        xdata = [[-7,-6,5,9],[13,17,-27,-12]]
        ydata = [-2,4,3,-5]
        if dtype == torch.uint8:
            xdata = [[7,6,5,9],[13,17,27,12]]
            ydata = [2,4,3,5]
        x = s.tensor(z+"X",xdata,False,dtype)
        y = s.tensor(z+"Y",ydata,False,dtype)
        s.check(z+"Div",f"div(left:{z}X,right:{z}Y)",torch.div(x,y))
        s.check(z+"Trunc",f"{z}X.div({z}Y,RoundingMode.trunc)",torch.div(x,y,rounding_mode="trunc"))
        s.check(z+"Floor",f"divide({z}X,{z}Y,rounding_mode:RoundingMode.floor)",torch.div(x,y,rounding_mode="floor"))
        s.check(z+"Reverse",f"floor_divide({z}Y,{z}X)",torch.floor_divide(y,x))
        s.check(z+"Fmod",f"fmod({z}X,{z}Y)",torch.fmod(x,y))
        s.check(z+"Rem",f"{z}X.remainder({z}Y)",torch.remainder(x,y))
        s.check(z+"In",f"div_({z}X.clone(),{z}Y,RoundingMode.floor)",x.clone().div_(y,rounding_mode="floor"))
        s.check(z+"Scalar",f"{z}X.clone().remainder_(-3).fmod_(4)",x.clone().remainder_(-3).fmod_(4))
        s.check(z+"Transpose",f"{z}X.clone().t().floor_divide_(2)",x.clone().T.floor_divide_(2))
        s.check(z+"True",f"true_divide(dividend:{z}X,divisor:{z}Y)",torch.true_divide(x,y))
    for i,dtype in enumerate((torch.float32,torch.float64)):
        z = f"qrgrad{i}"
        x = s.tensor(z+"X",[[-5.25,4.25,6.5],[9.25,-7.5,3.125]],True,dtype)
        y = s.tensor(z+"Y",[1.5,-2.25,0.75],True,dtype)
        inputs = {z+"X":x,z+"Y":y}
        for mode in ("trunc","floor"):
            compare_vjp(s,z+mode,f"{z}X.divide({z}Y,RoundingMode.{mode})",
                        torch.div(x,y,rounding_mode=mode),inputs)
        for op in ("remainder","fmod","true_divide"):
            compare_vjp(s,z+op,f"{z}X.{op}({z}Y)",getattr(torch,op)(x,y),inputs)
            compare_vjp(s,z+op+"In",f"{z}X.clone().{op}_({z}Y)",getattr(x.clone(),op+"_")(y),inputs)
        a = s.tensor(z+"A",[1.,-1.,5.,-5.,0.,-0.,-3.,3.,9.,-5.],False,dtype)
        b = s.tensor(z+"B",[.1,.1,0.,-0.,2.,2.,float("inf"),-float("inf"),2.,0.],False,dtype)
        for op in ("floor_divide","fmod","remainder","true_divide"):
            s.check(z+op+"Edge",f"{op}({z}A,{z}B)",getattr(torch,op)(a,b))
    a = s.tensor("qrBig",[9007199254740997,-9007199254740997,9223372036854775806],False,torch.int64)
    s.check("qrBigRem","remainder(qrBig,-13L)",a.remainder(-13))
    s.check("qrBigFmod","fmod(qrBig,-13L)",a.fmod(-13))
    s.check("qrBigFloor","qrBig.div(-13L,RoundingMode.floor)",a.div(-13,rounding_mode="floor"))
    s.check("qrBigTrunc","qrBig.div(-13L,RoundingMode.trunc)",a.div(-13,rounding_mode="trunc"))


def tensor_powers(s):
    for i,dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16,
                              torch.int64,torch.int32,torch.int16,torch.int8,torch.uint8)):
        z = f"tpow{i}"
        data = [[0,1,-2,3,7,-1],[-1,0,4,-5,-2,3]]
        exponents = [-2,0,3,5,2,-3]
        if dtype == torch.uint8:
            data = [[0,1,2,3,7,255],[1,0,4,5,2,3]]
            exponents = [2,0,3,5,2,3]
        x = s.tensor(z+"X",data,False,dtype)
        y = s.tensor(z+"Y",exponents,False,dtype)
        s.check(z+"Forward",f"pow(left:{z}X,exponent:{z}Y)",x.pow(y))
        s.check(z+"Scalar",f"{z}X.pow(3)",x.pow(3))
        s.check(z+"Real",f"{z}X.pow(0.5)",x.pow(0.5))
        s.check(z+"In",f"pow_({z}X.clone(),{z}Y)",x.clone().pow_(y))
        s.check(z+"InScalar",f"{z}X.clone().t().pow_(2)",x.clone().T.pow_(2))
        s.check(z+"Reverse",f"pow({z}Y,{z}X)",y.pow(x))
    for i,dtype in enumerate((torch.float32,torch.float64)):
        z = f"dpow{i}"
        x = s.tensor(z+"X",[[0.25,3.5,4.25],[1.25,2.75,3.0]],True,dtype)
        y = s.tensor(z+"Y",[0.25,-2.5,1.75],True,dtype)
        inputs = {z+"X":x,z+"Y":y}
        compare_vjp(s,z+"XY",f"{z}X.pow({z}Y)",x.pow(y),inputs)
        compare_vjp(s,z+"YX",f"{z}Y.abs().pow({z}X)",y.abs().pow(x),inputs)
        compare_vjp(s,z+"Update",f"{z}X.clone().pow_({z}Y)",x.clone().pow_(y),inputs)
        compare_vjp(s,z+"C",f"pow_({z}X.clone(),2.125)",x.clone().pow_(2.125),{z+"X":x})
        a = s.tensor(z+"A",[0,0,0,0,0,-1,-2,2,-0.0],True,dtype)
        b = s.tensor(z+"B",[0,1,2,.5,-1,0,3,2,-3],True,dtype)
        compare_vjp(s,z+"Edge",f"pow({z}A,{z}B)",a.pow(b),{z+"A":a,z+"B":b})


def compound_pointwise(s):
    for i,dtype in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z = f"comp{i}"
        grad = i < 2
        x = s.tensor(z+"X",[[2.,-3.,.5],[4.,6.,-8.]],grad,dtype)
        a = s.tensor(z+"A",[[1.5],[-2.25]],grad,dtype)
        b = s.tensor(z+"B",[.25,-1.,.75],grad,dtype)
        inputs = {z+"X":x,z+"A":a,z+"B":b} if grad else {}
        for m in ("addcmul","addcdiv","lerp"):
            tail = "" if m=="lerp" else ",-1.125"
            kw = {} if m=="lerp" else {"value":-1.125}
            expr = f"{m}({z}X,{z}A,{z}B{tail})"
            compare_vjp(s,z+m,expr,getattr(torch,m)(x,a,b,**kw),inputs)
            expr = f"{z}X.clone().{m}_({z}A,{z}B{tail})"
            compare_vjp(s,z+m+"In",expr,getattr(x.clone(),m+"_")(a,b,**kw),inputs)
            compare_vjp(s,z+m+"Same",f"{z}X.{m}({z}X,{z}X{tail})",
                        getattr(x,m)(x,x,**kw),{z+"X":x} if grad else {})
        s.check(z+"Default",f"{z}X.addcdiv({z}A,{z}B)",x.addcdiv(a,b))
        s.check(z+"Row",f"{z}X.lerp({z}X.neg(),{z}B)",x.lerp(-x,b))
        s.check(z+"Scalar",f"{z}X.lerp({z}X.neg(),tensor(0.125))",x.lerp(-x,torch.tensor(.125)))
        s.check(z+"Perm",f"{z}X.clone().t().addcmul_({z}B.reshape(3,1),{z}A.t(),1)",
                x.clone().T.addcmul_(b.reshape(3,1),a.T))
    for i,dtype in enumerate((torch.int64,torch.int32,torch.int16,torch.int8,torch.uint8)):
        z = f"intcomb{i}"
        data = [[2,9,240],[37,127,255]] if dtype == torch.uint8 else [[2,9,-78],[37,127,-113]]
        if dtype == torch.int64:
            data[0][1] = 9007199254740997
        x = s.tensor(z+"X",data,False,dtype)
        a = s.tensor(z+"A",[2,3,10],False,dtype)
        for j,value in enumerate((1,-2,1.875)):
            s.check(z+str(j),f"addcmul({z}X,{z}A,{z}X,{value})",x.addcmul(a,x,value=value))
        s.check(z+"Update",f"{z}X.clone().addcmul_({z}A,{z}A,4)",x.clone().addcmul_(a,a,value=4))
    x = s.tensor("mixcombX",[[2.,1.],[4.,6.]],True,torch.float64)
    a = s.tensor("mixcombA",[2,-3],False,torch.int32)
    b = s.tensor("mixcombB",[1.5,0.75],True,torch.float32)
    compare_vjp(s,"mixcombReal","mixcombX.addcdiv(mixcombA,mixcombB,0.123456789012345)",
                x.addcdiv(a,b,value=.123456789012345),{"mixcombX":x,"mixcombB":b})
    compare_vjp(s,"mixcombMult","mixcombX.addcmul(mixcombA,mixcombB,0.123456789012345)",
                x.addcmul(a,b,value=.123456789012345),{"mixcombX":x,"mixcombB":b})


def tracked_view_updates(s):
    # A sibling alias created before the write should see the updated base
    # and the derivative of the entire update, including untouched elements.
    for i,dtype in enumerate((torch.float32,torch.float64)):
        for j in range(7):
            z = f"rebased{i}x{j}"
            x = s.tensor(z+"X",torch.arange(1,13).reshape(3,4)/8,True,dtype)
            a = s.tensor(z+"A",1.75,True,dtype)
            b = s.tensor(z+"B",-.25,True,dtype)
            base = x.clone()
            sibling = base[:,1:]
            s.line(f"var {z}Base = {z}X.clone();")
            s.line(f"var {z}Sibling = {z}Base.narrow(1,1,3);")
            expr = ["t()","slice(1,0,4,2)","narrow(0,1,2)","t().select(0,2)",
                    "diagonal()","view(2,2,3).permute(1,2,0).select(1,1)","narrow(0,1,0)"][j]
            view = [base.T,base[:,::2],base[1:],base.T[2],base.diagonal(),
                    base.view(2,2,3).permute(1,2,0)[:,1],base[1:1]][j]
            s.line(f"var {z}View = {z}Base.{expr};")
            if j==0:
                view.addcmul_(a,b,value=2.25)
                op = f"addcmul_({z}A,{z}B,2.25)"
            elif j==1:
                view.lerp_(a,b)
                op = f"lerp_({z}A,{z}B)"
            elif j==2:
                view.mul_(b.neg()).pow_(a)
                op = f"mul_({z}B.neg()).pow_({z}A)"
            elif j==3:
                view.addcdiv_(a,b)
                op = f"addcdiv_({z}A,{z}B)"
            else:
                view.mul_(a).add_(b)
                op = f"mul_({z}A).add_({z}B)"
            s.line(f"{z}View.{op};")
            s.check(z+"base",z+"Base",base)
            s.check(z+"view",z+"View",view)
            s.check(z+"sibling",z+"Sibling",sibling)
            compare_vjp(s,z+"loss",f"{z}Base.square().sum().add({z}View.sum()).add({z}Sibling.sum())",
                        base.square().sum()+view.sum()+sibling.sum(),{z+"X":x,z+"A":a,z+"B":b})


def view_update_higher(s):
    for i,dtype in enumerate((torch.float32,torch.float64)):
        z = f"rebasedHigher{i}"
        x = s.tensor(z+"X",[[.5,1.5,.75],[2.5,2.,1.25]],True,dtype)
        w = s.tensor(z+"W",[[.5],[1.25]],True,dtype)
        base = x.mul(1.25)
        view = base[:,::2]
        view.mul_(w).pow_(2)
        loss = base.square().sum() + view.sum()
        dx,dw = torch.autograd.grad(loss,(x,w),create_graph=True)
        hx,hw = torch.autograd.grad(dx.sum()+dw.sum(),(x,w))
        s.line(f"var {z}Base = {z}X.mul(1.25f);")
        s.line(f"var {z}View = {z}Base.slice(1,0,3,2);")
        s.line(f"{z}View.mul_({z}W).pow_(2);")
        s.line(f"var {z}Loss = {z}Base.square().sum().add({z}View.sum());")
        s.line(f"var {z}D = autograd.grad(new Tensor[] {{ {z}Loss }},new Tensor[] {{ {z}X,{z}W }},"
               f"create_graph:true,retain_graph:true);")
        s.check(z+"DX",z+"D[0]",dx)
        s.check(z+"DW",z+"D[1]",dw)
        s.line(f"var {z}H = autograd.grad(new Tensor[] {{ {z}D[0].sum()+{z}D[1].sum() }},"
               f"new Tensor[] {{ {z}X,{z}W }});")
        s.check(z+"HX",z+"H[0]",hx)
        s.check(z+"HW",z+"H[1]",hw)


def matmul_layouts(s):
    # (left batch, right batch, transpose right) retaining separate axes.
    # Non-constant signed inputs and VJP seeds expose swapped M and K indices.
    for i, dtype in enumerate((torch.float32, torch.float16, torch.bfloat16)):
        for j, (ba, bb, tr) in enumerate((((), (), False), ((), (), True),
                                          ((2,), (), False), ((3,), (), True),
                                          ((1,), (3,), True), ((2,), (2,), False),
                                          ((2,1), (1,3), True))):
            p = f"layouts{i}_{j}"
            def data(batch, h, w, stride):
                shape = (*batch, h, w)
                return ((torch.arange(math.prod(shape))*stride%13-6)/8).reshape(shape)
            a = s.tensor(p+"a", data(ba, 5, 3, 7), True, dtype)
            b = s.tensor(p+"b", data(bb, 7 if tr else 5, 5 if tr else 7, 11), True, dtype)
            y = a.transpose(-2,-1) @ (b.transpose(-2,-1) if tr else b)
            g = s.tensor(p+"g", data(y.shape[:-2], 3, 7, 3), False, dtype)
            right = p+"b" + (".transpose(-2,-1)" if tr else "")
            s.line(f"var {p}y = matmul({p}a.transpose(-2,-1), {right}); {p}y.backward({p}g);")
            y.backward(g)
            s.check(p+"y",p+"y",y)
            s.check(p+"da",p+"a.grad",a.grad)
            s.check(p+"db",p+"b.grad",b.grad)
        p = f"layoutSlice{i}"
        a = s.tensor(p+"a", data((3,), 5, 3, 7), True, dtype)
        b = s.tensor(p+"b", data((2,), 7, 5, 11), True, dtype)
        v = a[1:].transpose(1,2) @ b.transpose(1,2)
        compare_vjp(s,p,f"matmul({p}a.narrow(0,1,2).transpose(1,2), {p}b.transpose(1,2))",
                    v,{p+"a":a,p+"b":b})
        # Swapping the last axes cannot eliminate an interior padded dimension.
        a = s.tensor(p+"c", data((2,), 5, 4, 11), True, dtype)
        b = s.tensor(p+"d", data((), 5, 7, 7), True, dtype)
        v = a[:,:,1:].transpose(1,2) @ b
        compare_vjp(s,p+"pad",f"matmul({p}c.narrow(2,1,3).transpose(1,2), {p}d)",
                    v,{p+"c":a,p+"d":b})


def contractions(s):
    def values(shape, offset=0):
        return ((torch.arange(math.prod(shape))+offset)%9-4).reshape(shape)/4
    cases = [
        ((2,3,4),(3,4,5),2,"tensordot(AX,BX)"),
        ((2,3,4),(4,5,3),([2,1],[0,2]),"AX.tensordot(BX,new (long,long)[] {(-1L,0L),(1L,-1L)})"),
        ((2,1,3),(3,5,2),([1,2,0],[1,0,2]),"tensordot(AX,BX,new long[]{1,2,0},new long[]{1,0,2})"),
        ((3,0),(1,4),1,"AX.tensordot(BX,dims:1L)"),
        ((2,3),(4,),0,"tensordot(AX,BX,0L)"),
        ((),(4,),0,"AX.tensordot(BX,0L)"),
        ((3,4),(3,5),([0],[0]),"tensordot(AX,BX,new long[]{0},new long[]{0})"),
        ((3,4),(5,4),([1],[1]),"tensordot(AX,BX,new (long,long)[]{(1L,1L)})"),
        ((2,3,5),(1,2,4),([2,0],[0,1]),"AX.tensordot(BX,new long[]{2,0},new long[]{0,1})"),
    ]
    for i,(lhs,rhs,dims,expr) in enumerate(cases):
        name = f"contract{i}"
        a = s.tensor(name+"a",values(lhs))
        b = s.tensor(name+"b",values(rhs,2))
        y = torch.tensordot(a,b,dims=dims)
        seed = s.tensor(name+"g",values(y.shape,5),False)
        out = expr.replace("AX",name+"a").replace("BX",name+"b")
        s.line(f"var {name}y = {out}; {name}y.backward({name}g);")
        y.backward(seed)
        s.check(name+"y",name+"y",y)
        s.check(name+"da",name+"a.grad",a.grad)
        s.check(name+"db",name+"b.grad",b.grad)
    for i,(lhs,rhs) in enumerate([((2,3),(4,)),((),(2,)),((2,1,3),(1,2,2)),((2,0),(3,1))]):
        n = f"kronCase{i}"
        a = s.tensor(n+"a",values(lhs))
        b = s.tensor(n+"b",values(rhs,2))
        compare_vjp(s,n,f"kron({n}a,{n}b)",torch.kron(a,b),{n+"a":a,n+"b":b})
    for i,(lhs,rhs,dim) in enumerate([((2,3),(1,3),-1), ((3,1,4),(3,5,1),0)]):
        n = f"crossCase{i}"
        a = s.tensor(n+"a",values(lhs))
        b = s.tensor(n+"b",values(rhs,2))
        compare_vjp(s,n,f"linalg.cross({n}a,{n}b,dim:{dim})",torch.linalg.cross(a,b,dim=dim),
                    {n+"a":a,n+"b":b})
    for i,(lhs,rhs,dim) in enumerate([((2,3),(3,),-1), ((3,1,4),(3,5,1),0), ((),(3,),0), ((5,),(5,),-1)]):
        n = f"vecdotCase{i}"
        a = s.tensor(n+"a",values(lhs))
        b = s.tensor(n+"b",values(rhs,2))
        compare_vjp(s,n,f"linalg.vecdot({n}a,{n}b,dim:{dim})",torch.linalg.vecdot(a,b,dim=dim),
                    {n+"a":a,n+"b":b})
    for i,shape in enumerate([((3,),(3,6),(6,2),(2,)),((4,3),(3,7),(7,2)),((3,),(3,0),(0,4))]):
        n = f"chainCase{i}"
        xs = {n+f"x{k}":s.tensor(n+f"x{k}",values(d,k)) for k,d in enumerate(shape)}
        args = ", ".join(xs)
        expr = "chain_matmul("+args+")" if i==0 else "linalg.multi_dot(new Tensor[] {"+args+"})"
        compare_vjp(s,n,expr,torch.linalg.multi_dot(list(xs.values())),xs)
    a = s.tensor("vandera",values((2,4)))
    compare_vjp(s,"increasingVander","linalg.vander(vandera,N:6)",torch.linalg.vander(a,N=6),{"vandera":a})
    a = s.tensor("vanderints",[-3,0,7,13],False,torch.int32)
    for n in (0,1,4,10):
        s.check(f"vander{n}",f"vanderints.vander({n})",torch.vander(a,N=n))
    a = s.tensor("vanderv",[-2.,0.,0.25,1.25],False)
    s.check("vanderFloat","vander(vanderv)",torch.vander(a))


def product_updates(s):
    shapes = [("addmm", (3,4), (3,5), (5,4)), ("addmv", (3,), (3,5), (5,)),
              ("addr", (3,4), (3,), (4,)), ("addbmm", (3,4), (2,3,5), (2,5,4)),
              ("baddbmm", (2,3,4), (2,3,5), (2,5,4))]
    def data(shape, offset=0):
        return ((torch.arange(math.prod(shape))+offset)%11-5).reshape(shape)/8
    for j,dtype in enumerate((torch.float32,torch.float16,torch.bfloat16,torch.float64)):
        for i,(op, out, left, right) in enumerate(shapes):
            name = f"prodUpdate{j}_{i}"
            a = s.tensor(name+"A",data(left,3),True,dtype)
            b = s.tensor(name+"B",data(right,1),True,dtype)
            x = s.tensor(name+"X",data(out),True,dtype)
            seed = s.tensor(name+"G",data(out,2),False,dtype)
            z = x*1.5
            beta = -0.5 if j%2==0 else 0.0
            alpha = 2.0
            getattr(z,op+"_")(a,b,beta=beta,alpha=alpha)
            args = f"{name}A,{name}B,{beta}f,{alpha}f"
            call = f"{op}_({name}Z,{args})" if j%2==0 else f"{name}Z.{op}_({args})"
            s.line(f"var {name}Z = {name}X.mul(1.5f); var {name}Alias = {name}Z.detach();")
            s.line(f'if (!object.ReferenceEquals({name}Z,{call})) throw new Exception("wrong update identity");')
            s.check(name+"Z",name+"Z",z)
            s.check(name+"Alias",name+"Alias",z)
            z.backward(seed)
            s.line(f"{name}Z.backward({name}G);")
            for suffix,t in [("X",x),("A",a),("B",b)]:
                s.check(name+"d"+suffix,name+suffix+".grad",t.grad)
    a = s.tensor("prodViewA",data((3,5)))
    b = s.tensor("prodViewB",data((5,4),4))
    x = s.tensor("prodViewX",data((6,3),2))
    base = x*2
    base[1:5].t().addmm_(a,b,beta=-1,alpha=0.5)
    s.line("var prodViewBase = prodViewX.mul(2.0f); prodViewBase.narrow(0,1,4).t().addmm_(prodViewA,prodViewB,-1,0.5f);")
    compare_vjp(s,"prodViewLoss","prodViewBase.square()",base.square(),
                {"prodViewX":x,"prodViewA":a,"prodViewB":b})
    for i,(op,out,left,right) in enumerate(shapes):
        name = f"prodInt{i}"
        a = s.tensor(name+"A",data(left,3)*8,False,torch.int32)
        b = s.tensor(name+"B",data(right,1)*8,False,torch.int32)
        x = s.tensor(name+"X",data(out)*8,False,torch.int32)
        getattr(x,op+"_")(a,b,beta=2,alpha=-3)
        s.line(f"{name}X.{op}_({name}A,{name}B,2,-3);")
        s.check(name+"out",name+"X",x)


REAL_UNARY = (
    "asin", "acos", "atan", "asinh", "acosh", "atanh", "sinh", "cosh", "tan",
    "exp2", "log2", "log10", "rsqrt", "reciprocal", "sinc", "deg2rad", "rad2deg", "sign",
)


def real_arguments(op):
    if op == "acosh":
        return [1.25, 1.5, 2.0, 4.0]
    if op in ("log2", "log10", "rsqrt", "reciprocal"):
        return [0.25, 0.75, 1.25, 2.0]
    return [-0.75, -0.375, 0.0, 0.625]


def real_math(s):
    for i, dtype in enumerate((torch.float32, torch.float64, torch.float16, torch.bfloat16)):
        for j, fn in enumerate(REAL_UNARY):
            z = f"real{i}U{j}"
            grad = i < 2
            x = s.tensor(z+"X", real_arguments(fn), grad, dtype)
            compare_vjp(s, z, f"{fn}({z}X)", getattr(torch,fn)(x), {z+"X":x} if grad else {})
        z = f"real{i}B"
        x = s.tensor(z+"X", [[-0.5], [0.0], [0.5]], True, dtype)
        y = s.tensor(z+"Y", [-0.75, 0.25, 2.0], True, dtype)
        compare_vjp(s, z, f"{z}X.arctan2({z}Y)", torch.atan2(x,y), {z+"X":x,z+"Y":y})
        n = s.tensor(z+"N", [-math.inf, -1., -0., 0., 1., math.inf, math.nan], False, dtype)
        for k, op in enumerate(("signbit", "isfinite", "isinf", "isneginf", "isposinf", "isnan",
                                "isreal", "sign", "sinc", "asin", "atanh", "rsqrt", "reciprocal")):
            s.check(f"{z}N{k}", f"{op}({z}N)", getattr(torch,op)(n))
        s.check(z+"Q", f"arctan({z}N,{z}N)", torch.atan2(n,n))
    for i, dtype in enumerate((torch.bool, torch.uint8, torch.int8, torch.int16, torch.int32, torch.int64)):
        z = f"realI{i}"
        a = s.tensor(z+"X", [0, 1, 7] if i < 2 else [torch.iinfo(dtype).min, -1, 0, 1, 5], False, dtype)
        for j, op in enumerate(("sign", "signbit", "reciprocal", "atan", "exp2")):
            s.check(f"{z}J{j}", f"{z}X.{op}()", getattr(a, op)())
        s.check(z+"B", f"atan2({z}X,{z}X)", torch.atan2(a,a))
        s.check(z+"I", f"sign_({z}X)", a.sign_())


def real_updates(s):
    for i, dtype in enumerate((torch.float32, torch.float64)):
        for j, op in enumerate(REAL_UNARY+("exp", "sin", "cos", "log", "sqrt", "tanh", "abs")):
            z = f"rip{i}J{j}"
            tracked = op not in ("asinh", "acosh", "atanh")
            data = real_arguments("log2" if op in ("log", "sqrt") else op)
            x = s.tensor(z+"X", data, tracked, dtype)
            y = x.mul(1)
            s.line(f"var {z}Y = {z}X.mul(1L);")
            out = getattr(y,op+"_")()
            compare_vjp(s, z, f"{z}Y.{op}_()", out, {z+"X":x} if tracked else {})
            s.check(z+"After", z+"Y", y)
        z = f"ripV{i}"
        x = s.tensor(z+"X", [[0.25,0.75,-0.625],[-0.125,0.375,0.5]], True, dtype)
        y = x.mul(2)
        s.line(f"var {z}Y = {z}X.mul(2L);")
        s.line(f"{z}Y.t().select(0,1).atan_();")
        y.t().select(0,1).atan_()
        compare_vjp(s, z, f"{z}Y", y, {z+"X":x})
        for j in range(2):
            z = f"ripA{i}J{j}"
            a = s.tensor(z+"A", [[0.25,-0.75], [-0.5,1.0]], True, dtype)
            b = a.add(0.125)
            s.line(f"var {z}B = {z}A.add(0.125f);")
            c = b if j == 0 else s.tensor(z+"C", [-0.25,0.625], True, dtype)
            rhs = z+("B" if j == 0 else "C")
            # Reusing the output as the saved second argument must fail on backward.
            # TorchReal exercises that diagnostic explicitly.
            inputs = {} if j == 0 else {z+"A":a,z+"C":c}
            compare_vjp(s,z,f"{z}B.atan2_({rhs})",b.atan2_(c),inputs)


def real_derivatives(s):
    for i, dtype in enumerate((torch.float32, torch.float64)):
        for j, op in enumerate(REAL_UNARY[:15]+("atan2",)):
            z = f"rgg{i}J{j}"
            x = s.tensor(z+"X", real_arguments(op), True, dtype)
            if op == "atan2":
                out = torch.atan2(x,x.add(1))
                expr = f"atan2({z}X,{z}X.add(1L))"
            else:
                out = getattr(torch,op)(x)
                expr = f"{op}({z}X)"
            s.line(f"var {z} = {expr};")
            d, = torch.autograd.grad(out.sum(), x, create_graph=True)
            dd, = torch.autograd.grad(d.sum(), x)
            s.line(f"var {z}D = autograd.grad(new Tensor[] {{ {z}.sum() }}, new Tensor[] {{ {z}X }}, "
                   "retain_graph:true, create_graph:true)[0];")
            s.check(z+"D", z+"D", d)
            s.check(z+"DD", f"autograd.grad(new Tensor[] {{ {z}D.sum() }}, new Tensor[] {{ {z}X }})[0]", dd)


def movements(s):
    # A constant sum seed cannot detect a reversed permutation in backward.
    # Use a distinct weight for each output element, including repeated rows.
    for i, dtype in enumerate((torch.float32, torch.float64)):
        z = f"motion{i}"
        data = torch.arange(24).reshape(2,3,4)/8
        x = s.tensor(z+"X", data, True, dtype)
        items = [
            ("flip(@,-1L,0L)", x.flip((-1,0))),
            ("@.transpose(0,2).flip(0L,1L)", x.transpose(0,2).flip((0,1))),
            ("fliplr(@)", x.fliplr()), ("flipud(@)", x.flipud()),
            ("rot90(@,-1L,(2L,0L))", x.rot90(-1,(2,0))),
            ("@.rot90(2,(-1L,1L))", x.rot90(2,(-1,1))),
            ("@.rot90(4)", x.rot90(4)),
            ("moveaxis(@,(2L,0L),(0L,-1L))", x.movedim((2,0),(0,-1))),
            ("movedim(@,1L,-1L)", x.movedim(1,-1)),
            ("@.moveaxis(new long[]{2,0},new long[]{1,-1})", x.moveaxis((2,0),(1,-1))),
            ("@.transpose(1,2).ravel()", x.transpose(1,2).ravel()),
            ("@.slice(1,0,3,2).ravel()", x[:,::2].ravel()),
            ("roll(@,-7L)", x.roll(-7)),
            ("@.roll(new long[]{1})", x.roll(1,0)),
            ("@.roll((-2L,1L),(-1L,0L))", x.roll((-2,1),(-1,0))),
            ("roll(@,(2L,1L,-6L),(1L,0L,1L))", x.roll((2,1,-6),(1,0,1))),
            ("@.roll(long.MinValue,1L)", x.roll(-(2**63)%3,1)),
            ("@.tile(new long[]{2})", x.tile((2,))),
            ("tile(@,new long[]{2,1,2,1})", x.tile((2,1,2,1))),
            ("@.repeat_interleave(2L,dim:-2L,output_size:6L)", x.repeat_interleave(2,-2,output_size=6)),
            ("repeat_interleave(@,0L)", x.repeat_interleave(0)),
            ("@.repeat_interleave(3L)", x.repeat_interleave(3)),
        ]
        for j, repeats in enumerate((torch.tensor([2,0,3]), torch.tensor([2],dtype=torch.int32),
                                      torch.tensor(1), torch.tensor([0,0,0]))):
            v = f"{z}V{j}"
            counts = s.tensor(v,repeats,False,repeats.dtype)
            items.append((f"repeat_interleave(@,{v},1L)",x.repeat_interleave(counts,1)))
        for j, (expr, value) in enumerate(items):
            b = f"{z}B{j}"
            s.line(f"var {b} = {expr.replace('@',z+'X')};")
            s.check(b,b,value)
            weight = torch.arange(value.numel()).reshape(value.shape)%13-4
            w = s.tensor(b+"W",weight,False,dtype)
            grad, = torch.autograd.grad(value,x,w)
            s.check(b+"D", f"autograd.grad(new Tensor[] {{ {b}.mul({b}W).sum() }}, new Tensor[] {{ {z}X }})[0]",grad)


def movement_layouts(s):
    for i, dtype in enumerate((torch.bool,torch.int8,torch.uint8,torch.int16,torch.int32,torch.int64,
                              torch.float16,torch.bfloat16,torch.float32,torch.float64)):
        a = f"motionTyped{i}"
        values = torch.arange(24).reshape(2,3,4)
        if dtype == torch.int64:
            values += 2**55
        x = s.tensor(a,values,False,dtype)
        s.check(a+"F",f"{a}.transpose(1,2).flip(2L,0L)",x.transpose(1,2).flip((2,0)))
        s.check(a+"R",f"{a}.roll(-2,1)",x.roll(-2,1))
        s.check(a+"W",f"{a}.select(1,0).unsqueeze(1).expand(2,5,4).flip(1,2)",
                x[:,0].unsqueeze(1).expand(2,5,4).flip((1,2)))
        s.check(a+"C",f"{a}.repeat_interleave(2,1)",x.repeat_interleave(2,1))
        s.check(a+"S",f"{a}.slice(2,0,4,2).flip(-1)",x[:,:,::2].flip((-1,)))
    for i, shape in enumerate(((),(0,2),(2,1,0),(1,1,4),(2,3,2,2,2,2))):
        z = f"motionShape{i}"
        x = s.tensor(z,torch.arange(math.prod(shape)).reshape(shape),False)
        s.check(z+"F",f"{z}.flip(-1)",x.flip((-1,)))
        s.check(z+"R",f"{z}.roll(1L)",x.roll(1))
        s.check(z+"V",f"ravel({z})",x.ravel())
        s.check(z+"I",f"{z}.repeat_interleave(2L)",x.repeat_interleave(2))
        s.check(z+"M",f"movedim({z},0L,-1L)",x.movedim(0,-1))


def strided_views(s):
    cases = [
        ("", "as_strided(new long[]{3,3},new long[]{1,1})", lambda x:x.as_strided((3,3),(1,1),0)),
        ("", "as_strided(new long[]{3,2},new long[]{2,3},1)", lambda x:x.as_strided((3,2),(2,3),1)),
        (".slice(0,2,8)", "as_strided(new long[]{5},new long[]{2})", lambda x:x[2:8].as_strided((5,),(2,),0)),
        (".slice(0,0,10,2)", "as_strided(new long[]{4},new long[]{1},1)", lambda x:x[::2].as_strided((4,),(1,),1)),
        (".expand(3,10)", "as_strided(new long[]{2,3},new long[]{1,2})", lambda x:x.expand(3,10).as_strided((2,3),(1,2),0)),
        (".as_strided(new long[]{3,3},new long[]{1,1})", "as_strided(new long[]{3},new long[]{1})",
         lambda x:x.as_strided((3,3),(1,1),0).as_strided((3,),(1,),0)),
        ("", "as_strided(new long[]{4,5},new long[]{0,1},1)", lambda x:x.as_strided((4,5),(0,1),1)),
        (".slice(0,2,2)", "as_strided(new long[]{2},new long[]{1},1)", lambda x:x[2:2].as_strided((2,),(1,),1)),
        ("", "unfold(0,4,2)", lambda x:x.unfold(0,4,2)),
        ("", "unfold(-1,0,2)", lambda x:x.unfold(-1,0,2)),
        (".view(2,5).t()", "unfold(0,3,1)", lambda x:x.view(2,5).t().unfold(0,3,1)),
        (".view(2,5).t()", "unfold(-1,2,2)", lambda x:x.view(2,5).t().unfold(-1,2,2)),
        (".expand(3,10)", "unfold(0,2,1)", lambda x:x.expand(3,10).unfold(0,2,1)),
        (".unfold(0,5,2)", "unfold(1,3,2)", lambda x:x.unfold(0,5,2).unfold(1,3,2)),
    ]
    for i, dtype in enumerate((torch.float32, torch.float64)):
        for j,(prefix,expr,fn) in enumerate(cases):
            z = f"stview{i}J{j}"
            x = s.tensor(z+"X",torch.arange(10)/8,True,dtype)
            y = fn(x)
            s.line(f"var {z} = {z}X{prefix}.{expr};")
            s.check(z,z,y)
            w = s.tensor(z+"W",torch.arange(y.numel()).reshape(y.shape)+1,False,dtype)
            d, = torch.autograd.grad(y.square(),x,w,create_graph=True)
            s.line(f"var {z}D = autograd.grad(new Tensor[] {{ {z}.square().mul({z}W).sum() }}, "
                   f"new Tensor[] {{ {z}X }}, retain_graph:true, create_graph:true)[0];")
            s.check(z+"D",z+"D",d)
            if d.requires_grad:
                dd, = torch.autograd.grad(d.sum(),x)
                s.check(z+"DD",f"autograd.grad(new Tensor[] {{ {z}D.sum() }}, new Tensor[] {{ {z}X }})[0]",dd)
        for j in (0,1):
            z = f"stscalar{i}J{j}"
            x = s.tensor(z+"X",3.,True,dtype)
            compare_vjp(s,z,f"{z}X.unfold(-1L,{j}L,2L)",x.unfold(-1,j,2),{z+"X":x})
        z = f"stupdate{i}"
        x = s.tensor(z+"X",torch.arange(10)/4,True,dtype)
        y = x.mul(2)
        y.as_strided((2,3),(1,3),1).mul_(2)
        s.line(f"var {z}Y = {z}X.mul(2L);")
        s.line(f"{z}Y.as_strided(new long[]{{2,3}},new long[]{{1,3}},1L).mul_(2L);")
        compare_vjp(s,z,z+"Y",y,{z+"X":x})


def window_insertions(s):
    examples = [
        ("", (3,), "select_scatter(@,!,1L,-2L)", lambda a,b:a.select_scatter(b,1,-2)),
        (".t()", (3,), "@.select_scatter(!,0L,1L)", lambda a,b:a.t().select_scatter(b,0,1)),
        ("", (3,2), "slice_scatter(@,!,dim:-1L,start:-4L,end:4L,step:2L)", lambda a,b:a.slice_scatter(b,-1,-4,4,2)),
        (".slice(1,1,4)", (2,3), "@.slice_scatter(!,step:2L)", lambda a,b:a[:,1:].slice_scatter(b,step=2)),
        (".slice(1,0,4,2)", (3,1), "@.slice_scatter(!,dim:1L,start:1L)", lambda a,b:a[:,::2].slice_scatter(b,1,1)),
        ("", (0,4), "@.slice_scatter(!,dim:0L,start:2L,end:1L)", lambda a,b:a.slice_scatter(b,0,2,1)),
        (".select(0,0).expand(3,4)", (4,), "@.select_scatter(!,0L,1L)", lambda a,b:a[0].expand(3,4).select_scatter(b,0,1)),
    ]
    for i, dtype in enumerate((torch.float32, torch.float64)):
        for j, (prefix,shape,expr,fn) in enumerate(examples):
            z = f"window{i}J{j}"
            a = s.tensor(z+"A",torch.arange(12).reshape(3,4),True,dtype)
            b = s.tensor(z+"B",-1-torch.arange(math.prod(shape)).reshape(shape),True,dtype)
            out = fn(a,b)
            s.line(f"var {z} = {expr.replace('@',z+'A'+prefix).replace('!',z+'B')};")
            s.check(z,z,out)
            w = s.tensor(z+"W",torch.arange(out.numel()).reshape(out.shape)+1,False,dtype)
            compare_vjp(s,z+"L",z+".square().mul("+z+"W)",out.square().mul(w),{z+"A":a,z+"B":b})
            s.check(z+"After",z+"A",a)
    a = s.tensor("insertMixed",torch.arange(10).reshape(2,5))
    b = s.tensor("insertInt",[2,4],False,torch.int64)
    s.check("insertCast","insertMixed.select_scatter(insertInt,1,3)",a.select_scatter(b,1,3))


def metadata_updates(s):
    for i,dtype in enumerate((torch.float32,torch.float64)):
        for j in range(7):
            z = f"meta{i}U{j}"
            a = s.tensor(z+"A",torch.arange(12).reshape(2,1,3,2)/8,True,dtype)
            b = a.mul(2)
            s.line(f"var {z}B = {z}A.mul(2L);")
            if j == 0:
                b.squeeze_().transpose_(2,0)
                s.line(f"squeeze_({z}B).transpose_(2L,0L);")
            elif j == 1:
                b.unsqueeze_(1).transpose_(1,-1).squeeze_(-1)
                s.line(f"unsqueeze_({z}B,1L).transpose_(1L,-1L).squeeze_(-1L);")
            elif j == 2:
                b.squeeze_(0).unsqueeze_(-1)
                s.line(f"{z}B.squeeze_(0L).unsqueeze_(-1L);")
            elif j == 3:
                b = b.transpose(1,2)
                b.transpose_(0,-1).squeeze_()
                s.line(f"{z}B = {z}B.transpose(1,2);")
                s.line(f"{z}B.transpose_(0L,-1L).squeeze_();")
            elif j == 4:
                b.transpose_(0,2).mul_(3)
                s.line(f"{z}B.transpose_(0L,2L).mul_(3L);")
            elif j == 5:
                b.transpose_(1,1)
                s.line(f"{z}B.transpose_(1L,1L);")
            else:
                b = b.select(0,-1)
                b.squeeze_().transpose_(0,1)
                s.line(f"{z}B = {z}B.select(0,-1);")
                s.line(f"{z}B.squeeze_().transpose_(0L,1L);")
            s.check(z,z+"B",b)
            weight = s.tensor(z+"W",torch.arange(b.numel()).reshape(b.shape)-3,False,dtype)
            compare_vjp(s,z+"J",f"{z}B.square().mul({z}W)",b.square().mul(weight),{z+"A":a})
        z = f"meta{i}Alias"
        u = s.tensor(z+"U",torch.arange(12).reshape(3,4),False,dtype)
        a = s.tensor(z+"A",[1,2],False,dtype)
        old = a.view(2)
        s.line(f"var {z}Old = {z}A.view(2L);")
        a.set_(u[:,1:3].t()).add_(3)
        s.line(f"{z}A.set_({z}U.slice(1,1,3).t()).add_(3L);")
        s.check(z+"Dest",z+"A",a)
        s.check(z+"Prior",z+"Old",old)
        s.check(z+"Source",z+"U",u)


def tensor_factories(s):
    for i,dtype in enumerate((torch.bool,torch.uint8,torch.int8,torch.int16,torch.int32,torch.int64,
                               torch.float16,torch.bfloat16,torch.float32,torch.float64)):
        z = f"factory{i}X"
        d = f"{s.device}dtype:{dtype_name(dtype)}"
        for size,args in [((3,), "3"),((2,3),"2,3"),((1,2,3),"1L,2L,3L"),((2,1,2,3),"2,1,2,3")]:
            fill = -1 if dtype == torch.uint8 else 17
            s.check(z+"Full"+str(len(size)),f"full({args},{fill}L,{d})",torch.full(size,fill,dtype=dtype))
        a = torch.ones((3,4),dtype=dtype)
        s.line(f"var {z} = ones(3,4,{d});")
        s.check(z+"Eye",f"eye(3L,5L,{d})",torch.eye(3,5,dtype=dtype))
        s.check(z+"Like",f"{z}.t().full_like(2L)",torch.full_like(a.T,2))
        s.check(z+"Zero",f"{z}.new_zeros(new long[] {{2,0,5}})",a.new_zeros((2,0,5)))
        s.check(z+"One",f"{z}.new_ones(3L,2L,1L)",a.new_ones((3,2,1)))
        s.check(z+"New",f"{z}.new_full(4L,3L,9L)",a.new_full((4,3),9))
        s.check(z+"Out",f"{z}.eye(3,4)",torch.eye(3,4,out=a))
        s.check(z+"Result",z,a)
        s.check(z+"Grow",f"{z}.full(new long[] {{3,2,3}},7L)",torch.full((3,2,3),7,out=a))
        s.check(z+"Resized",z,a)
        s.check(z+"Smaller",f"{z}.zeros(2,2)",torch.zeros((2,2),out=a))
        s.check(z+"Stored",z,a)
    s.check("scalarFull", "full(new long[0],9007199254740993L)",torch.full((),9007199254740993))
    s.check("scalarFloat", "full(new long[0],0.125)",torch.full((),0.125))


def triangular_solve(s):
    for t,dtype in enumerate((torch.float32,torch.float64)):
        for j in range(8):
            left,upper,unit = bool(j&1),bool(j&2),bool(j&4)
            z = f"triSolve{t}X{j}"
            # Mask both the unused triangle and any implicit diagonal.
            v = torch.arange(2*4*4,dtype=dtype).reshape(2,1,4,4)/64-0.25
            v.diagonal(dim1=-2,dim2=-1).fill_(2)
            mask = torch.ones((4,4),dtype=torch.bool)
            unused = mask.tril(0 if unit else -1) if upper else mask.triu(0 if unit else 1)
            v = v.masked_fill(unused,float("nan"))
            a = s.tensor(z+"A",v if j%3 else v[0,0],True,dtype)
            v = torch.arange(24,dtype=dtype).reshape(1,3,4,2)/16-1
            if not left:
                v = v.mT
            b = s.tensor(z+"B",v[0,0] if j%3 == 2 else v,True,dtype)
            expr = (f"linalg.solve_triangular({z}A,{z}B,upper:{str(upper).lower()},"
                    f"left:{str(left).lower()},unitriangular:{str(unit).lower()})")
            answer = torch.linalg.solve_triangular(a,b,upper=upper,left=left,unitriangular=unit)
            compare_vjp(s,z,expr,answer,{z+"A":a,z+"B":b})
    for i,(n,k) in enumerate(((0,3),(3,0),(1,1),(5,257))):
        z = f"triEdge{i}"
        a = s.tensor(z+"A",torch.eye(n),False)
        b = s.tensor(z+"B",torch.arange(n*k).reshape(n,k),False)
        s.check(z,f"linalg.solve_triangular({z}A,{z}B,false)",torch.linalg.solve_triangular(a,b,upper=False))


def cholesky_solves(s):
    for i,dtype in enumerate((torch.float32,torch.float64)):
        for j,(n,batch,upper) in enumerate(((1,(),False),(4,(2,1),False),(4,(2,1),True),(3,(),True))):
            z = f"chol{i}U{j}"
            scale = torch.arange(n*n*math.prod(batch),dtype=dtype).reshape(*batch,n,n)
            scale = (scale%11-5)/16
            matrix = scale@scale.mT + torch.eye(n)*1.75
            a = s.tensor(z+"A",matrix,True,dtype)
            up = str(upper).lower()
            l = torch.linalg.cholesky(a,upper=upper)
            expr = f"{z}A.cholesky(upper:true)" if upper else f"linalg.cholesky({z}A)"
            compare_vjp(s,z+"Lower",expr,l,{z+"A":a})
            # The solve and inverse use the entire factor adjoint.
            f = s.tensor(z+"F",l.detach(),True,dtype)
            b = s.tensor(z+"B",torch.arange(6*n).reshape(1,3,n,2)/8,True,dtype)
            x = torch.cholesky_solve(b,f,upper=upper)
            compare_vjp(s,z+"Solve",f"cholesky_solve({z}B,{z}F,upper:{up})",x,{z+"F":f,z+"B":b})
            inv = torch.cholesky_inverse(f,upper=upper)
            compare_vjp(s,z+"Inv",f"cholesky_inverse({z}F,{up})",inv,{z+"F":f})
        z = f"cholEx{i}"
        a = s.tensor(z+"A",[[[4,1],[1,1]],[[4,2],[2,0]],[[0,1],[1,1]],[[4,float("nan")],[2,2]]],False,dtype)
        l,info = torch.linalg.cholesky_ex(a)
        s.line(f"var {z}Result = linalg.cholesky_ex({z}A);")
        s.check(z+"L",z+"Result.L",l)
        s.check(z+"Info",z+"Result.info",info)
        empty = s.tensor(z+"Empty",torch.zeros(3,0,0),False,dtype)
        s.check(z+"EmptyInfo",f"linalg.cholesky_ex({z}Empty).info",torch.linalg.cholesky_ex(empty).info)


def lu_factors(s):
    rng = torch.Generator().manual_seed(9284)
    for t,dtype in enumerate((torch.float32,torch.float64)):
        for i,(m,n) in enumerate(((4,4),(5,3),(3,6),(1,1))):
            z = f"luf{t}N{i}"
            data = torch.randn((2,m,n),generator=rng,dtype=dtype)*0.12 + torch.eye(m,n,dtype=dtype)*1.5
            a = s.tensor(z+"A",data.flip(-2),True,dtype)
            lu,piv = torch.linalg.lu_factor(a)
            s.line(f"var {z}Pair = linalg.lu_factor({z}A);")
            s.check(z+"Piv",z+"Pair.Pivots",piv)
            compare_vjp(s,z+"Packed",z+"Pair.LU",lu,{z+"A":a})
            p,l,u = torch.linalg.lu(a)
            s.line(f"var {z}All = linalg.lu({z}A);")
            s.check(z+"P",z+"All.P",p)
            s.check(z+"L",z+"All.L",l)
            s.check(z+"U",z+"All.U",u)
            s.check(z+"Original",f"{z}All.P.matmul({z}All.L).matmul({z}All.U)",a.detach())
        for j in range(4):
            left,adj = bool(j&1),bool(j&2)
            z = f"luSolve{t}N{j}"
            v = torch.eye(3).flip(-2)*2 + torch.arange(9).reshape(3,3)/32
            a = s.tensor(z+"A",v,True,dtype)
            b = s.tensor(z+"B",torch.randn((2,3,2) if left else (2,2,3),dtype=dtype,generator=rng),True,dtype)
            lu,piv = torch.linalg.lu_factor(a)
            s.line(f"var {z}Pair = linalg.lu_factor({z}A);")
            expr = (f"linalg.lu_solve({z}Pair.LU,{z}Pair.Pivots,{z}B,"
                    f"left:{str(left).lower()},adjoint:{str(adj).lower()})")
            x = torch.linalg.lu_solve(lu,piv,b,left=left,adjoint=adj)
            compare_vjp(s,z,expr,x,{z+"A":a,z+"B":b})


def linear_systems(s):
    rng = torch.Generator().manual_seed(5105)
    for t,dtype in enumerate((torch.float32,torch.float64)):
        for i,(batch,shape,left) in enumerate((((),(3,),True),((2,),(2,3),True),
                                               ((2,1),(1,3,3,2),True),((2,1),(1,3,2,3),False),
                                               ((3,),(3,),True),((),(5,3,4),True))):
            z = f"linear{t}S{i}"
            mat = torch.randn((*batch,3,3),generator=rng,dtype=dtype)*0.08 + torch.eye(3,dtype=dtype)
            a = s.tensor(z+"A",mat.flip(-2),True,dtype)
            b = s.tensor(z+"B",torch.randn(shape,generator=rng,dtype=dtype),True,dtype)
            result,info = torch.linalg.solve_ex(a,b,left=left)
            s.line(f"var {z}Pair = linalg.solve_ex({z}A,{z}B,left:{str(left).lower()});")
            s.check(z+"Info",z+"Pair.info",info)
            compare_vjp(s,z,z+"Pair.result",result,{z+"A":a,z+"B":b})
        for j,power in enumerate((-3,-1,0,1,2,5)):
            z = f"linear{t}P{j}"
            v = torch.randn((3,3,3),generator=rng,dtype=dtype)*0.05+torch.eye(3,dtype=dtype)
            a = s.tensor(z+"A",v,True,dtype)
            expr = f"{z}A.inverse()" if power==-1 else f"matrix_power({z}A,{power})"
            compare_vjp(s,z,expr,torch.linalg.matrix_power(a,power),{z+"A":a})
        z = f"tensorSolve{t}"
        v = torch.eye(6,dtype=dtype) + torch.randn((6,6),generator=rng,dtype=dtype)/32
        a = s.tensor(z+"A",v.reshape(2,3,3,2),True,dtype)
        b = s.tensor(z+"B",torch.arange(6).reshape(2,3),True,dtype)
        compare_vjp(s,z,f"linalg.tensorsolve({z}A,{z}B,new long[] {{2,3}})",
                    torch.linalg.tensorsolve(a,b,dims=(2,3)),{z+"A":a,z+"B":b})
        compare_vjp(s,z+"Inv",f"linalg.tensorinv({z}A,2L)",torch.linalg.tensorinv(a,ind=2),{z+"A":a})


def determinants(s):
    rng = torch.Generator().manual_seed(3108)
    for t,dtype in enumerate((torch.float32,torch.float64)):
        for i,(shape,n) in enumerate((((),1),((),4),((2,3),3),((3,),0),((0,2),3))):
            name = f"det{t}B{i}"
            a = torch.randn((*shape,n,n),generator=rng,dtype=dtype)*0.07 + torch.eye(n,dtype=dtype)
            if i==2: a[0] = a[0].flip(-2)
            x = s.tensor(name+"X",a,True,dtype)
            for j,(method,op) in enumerate((("linalg.det",torch.det),("logdet",torch.logdet))):
                compare_vjp(s,name+str(j),f"{method}({name}X.mT)",op(x.mT),{name+"X":x})
            u,v = torch.linalg.slogdet(x)
            s.line(f"var {name}F = slogdet({name}X);")
            s.check(name+"Sign",name+"F.res",u)
            compare_vjp(s,name+"Log",name+"F.logabsdet",v,{name+"X":x})
        for i,a in enumerate(([[0]],[[1,2],[2,4]],[[0,0],[0,1]])):
            name = f"det{t}S{i}"
            x = s.tensor(name+"X",a,True,dtype)
            compare_vjp(s,name,name+"X.det()",torch.det(x),{name+"X":x})
            s.check(name+"NegInf",name+"X.logdet()",torch.logdet(x))
        for i,value in enumerate((1e-24,1e24) if not t else (1e-180,1e180)):
            name = f"det{t}E{i}"
            x = s.tensor(name+"X",torch.eye(3,dtype=dtype)*value,False,dtype)
            sign,logabs = torch.linalg.slogdet(x)
            s.line(f"var {name}F = linalg.slogdet({name}X);")
            s.check(name+"S",name+"F.Item1",sign)
            s.check(name+"L",name+"F.Item2",logabs)


def qr_factors(s):
    rng = torch.Generator().manual_seed(395)
    for t,d in enumerate((torch.float32,torch.float64)):
        for i,(batch,m,n) in enumerate((((),5,3),((2,),3,5),((2,2),3,3),((2,),3,0),
                                        ((0,),3,2),((),0,3),((),4,1))):
            z = f"qr{t}X{i}"
            v = torch.randn((*batch,n,m),dtype=d,generator=rng)*0.25+torch.eye(n,m,dtype=d)
            x = s.tensor(z,v,True,d)
            a,tau = torch.geqrf(x.detach().mT)
            s.line(f"var {z}F = geqrf({z}.detach().mT);")
            s.check(z+"A",z+"F.a",a)
            s.check(z+"Tau",z+"F.tau",tau)
            for j,mode in enumerate(("Reduced","Complete","R")):
                label = z+mode
                q,r = torch.linalg.qr(x.mT,mode=mode.lower())
                s.line(f"var {label} = linalg.qr({z}.mT,linalg.QRMode.{mode});")
                s.check(label+"Q",label+".Q",q)
                s.check(label+"R",label+".R",r)
                if j==0 or (j==1 and m<=n):
                    compare_vjp(s,label+"Loss",f"{label}.Q.sum().add({label}.R.sum())",
                                q.sum()+r.sum(),{z:x})


def qr_products(s):
    rng = torch.Generator().manual_seed(4792)
    for t,d in enumerate((torch.float32,torch.float64)):
        for j,(m,n) in enumerate(((4,3),(3,5))):
            packed,tau = torch.geqrf(torch.randn((2,m,n),dtype=d,generator=rng))
            for i in range(4):
                z = f"orm{t}P{j}X{i}"
                left,transposed = i<2, bool(i%2)
                a = s.tensor(z+"A",packed,True,d)
                b = s.tensor(z+"T",tau,True,d)
                shape = (2,m,2) if left else (2,2,m)
                v = s.tensor(z+"B",torch.randn(shape,dtype=d,generator=rng),True,d)
                expr = f"ormqr({z}A,{z}T,{z}B,{str(left).lower()},{str(transposed).lower()})"
                compare_vjp(s,z,expr,torch.ormqr(a,b,v,left=left,transpose=transposed),
                            {z+"A":a,z+"T":b,z+"B":v})
                s.check(z+"Fast",expr.replace(z+"A",z+"A.detach()").replace(z+"T",z+"T.detach()")
                        .replace(z+"B",z+"B.detach()"),torch.ormqr(a,b,v,left=left,transpose=transposed))
        for k in (1,2,3):
            z = f"hh{t}K{k}"
            v,alpha = torch.geqrf(torch.randn((2,4,3),dtype=d,generator=rng))
            a = s.tensor(z+"A",v,True,d)
            b = s.tensor(z+"T",alpha[:,:k],True,d)
            result = torch.linalg.householder_product(a,b)
            compare_vjp(s,z,f"linalg.householder_product({z}A,{z}T)",result,{z+"A":a,z+"T":b})
            s.check(z+"Fast",f"orgqr({z}A.detach(),{z}T.detach())",result)


def matrix_exponential(s):
    rng = torch.Generator().manual_seed(8973)
    for i,d in enumerate((torch.float32,torch.float64)):
        for j,shape in enumerate(((2,2), (2,3,3), (2,2,4,4), (2,1,1), (3,0,0), (0,4,4))):
            z = f"matrixExp{i}C{j}"
            x = s.tensor(z,torch.randn(shape,dtype=d,generator=rng)*0.8,True,d)
            compare_vjp(s,z+"R",f"linalg.matrix_exp({z}.mT)",
                        torch.linalg.matrix_exp(x.mT),{z:x})
        z = f"matrixExp{i}Wide"
        a = [[[0.,0.],[0.,0.]], [[0.,33.],[0.,0.]], [[0.,-12.],[12.,0.]],
             [[-4.,3.],[-2.,-0.25]], [[1.,1.],[0.,1.]], [[0.02,0.001],[0.003,-0.4]]]
        x = s.tensor(z,a,True,d)
        weights = s.tensor(z+"W",torch.randn(x.shape,dtype=d,generator=rng),False,d)
        compare_vjp(s,z+"R",f"linalg.matrix_exp({z}).mul({z}W)",
                    torch.linalg.matrix_exp(x)*weights,{z:x})


def svd_factors(s):
    rng = torch.Generator().manual_seed(35791)
    for t,d in enumerate((torch.float32,torch.float64)):
        for i,(batch,m,n) in enumerate((((),5,3),((2,),3,5),((2,2),3,3),((2,),3,0),
                                        ((0,),3,2),((),0,3),((),4,1),((),1,4),((3,),9,6))):
            z = f"svd{t}X{i}"
            k = min(m,n)
            v = torch.randn((*batch,n,m),dtype=d,generator=rng)*0.13
            for j in range(k):
                v[...,j,j] += k-j+1
            x = s.tensor(z,v,True,d)
            compare_vjp(s,z+"Vals",f"linalg.svdvals({z}.mT)",torch.linalg.svdvals(x.mT),{z:x})
            for full in (False,True):
                label = z+("Full" if full else "Thin")
                u,sing,vh = torch.linalg.svd(x.mT,full_matrices=full)
                s.line(f"var {label} = linalg.svd({z}.mT,fullMatrices:{str(full).lower()});")
                s.check(label+"S",label+".S",sing)
                s.check(label+"OrthoU",f"{label}.U.mT.matmul({label}.U)",u.mT@u)
                s.check(label+"OrthoV",f"{label}.Vh.matmul({label}.Vh.mT)",vh@vh.mT)
                a = f"{label}.U.narrow(-1,0,{k})"
                b = f"{label}.Vh.narrow(-2,0,{k})"
                s.check(label+"A",f"{a}.mul({label}.S.unsqueeze(-2)).matmul({b})",x.mT)
                if not k or not x.numel():
                    continue
                # Column signs and the full null-space basis are not unique.
                # Weight the invariant squares to exercise both vector edges.
                wu = s.tensor(label+"P",torch.rand((*batch,m,k),dtype=d,generator=rng),False,d)
                wv = s.tensor(label+"Q",torch.rand((*batch,k,n),dtype=d,generator=rng),False,d)
                value = (u[...,:k].square()*wu).sum()+(vh[...,:k,:].square()*wv).sum()+sing.mean()
                expr = (f"{a}.square().mul({label}P).sum().add({b}.square().mul({label}Q).sum())"
                        f".add({label}.S.mean())")
                compare_vjp(s,label+"Loss",expr,value,{z:x})
        # Exact dependence can leave a fixed subnormal residual in FP32.
        # Independent tiny diagonal columns must survive this deflation.
        z = f"svd{t}Special"
        special = torch.tensor([[[1,2,3],[2,4,6],[3,6,9],[4,8,12]],
                                [[3,0,0],[0,3,0],[0,0,0],[0,0,0]],
                                [[0,0,0],[0,0,0],[0,0,0],[0,0,0]]],dtype=d)
        matrices = s.tensor(z,special,False,d)
        s.line(f"var {z}F = linalg.svd({z});")
        s.check(z+"Values",z+"F.S",torch.linalg.svdvals(matrices))
        s.check(z+"Identity",f"{z}F.U.mT.matmul({z}F.U)",torch.eye(4,dtype=d).expand(3,4,4))
        s.check(z+"Input",f"{z}F.U.narrow(-1,0,3).mul({z}F.S.unsqueeze(-2)).matmul({z}F.Vh)",matrices)


def matrix_orders():
    for order in (1,-1,2,-2,math.inf,-math.inf,"fro","nuc"):
        code = {math.inf:"double.PositiveInfinity",-math.inf:"double.NegativeInfinity"}.get(order,str(order))
        if isinstance(order,str):
            code = f'"{order}"'
        yield order,code


def matrix_norms(s):
    rng = torch.Generator().manual_seed(9644)
    for t,d in enumerate((torch.float32,torch.float64)):
        z = f"matrixNorm{t}"
        values = torch.randn(2,3,4,2,generator=rng,dtype=d)
        x = s.tensor(z+"A",values,True,d)
        compare_vjp(s,z+"Flat",f"linalg.norm({z}A)",torch.linalg.norm(x),{z+"A":x})
        compare_vjp(s,z+"FlatKeep",f"linalg.norm({z}A,keepdim:true)",
                    torch.linalg.norm(x,keepdim=True),{z+"A":x})
        compare_vjp(s,z+"Vectors",f"linalg.norm({z}A,3.0,new long[]{{-2}},true)",
                    torch.linalg.norm(x,3,dim=(-2,),keepdim=True),{z+"A":x})
        for j,(order,code) in enumerate(matrix_orders()):
            axes = (-1,1) if j%2 else (1,-1)
            for keep in (True,False):
                label = z+f"O{j}K{int(keep)}"
                op = "matrix_norm" if keep else "norm"
                expr = f"linalg.{op}({z}A,{code},new long[]{{{axes[0]},{axes[1]}}},{str(keep).lower()})"
                compare_vjp(s,label,expr,torch.linalg.matrix_norm(x,order,axes,keep),{z+"A":x})
        s.check(z+"Fro",f"linalg.matrix_norm({z}A)",torch.linalg.matrix_norm(x))
        s.check(z+"Keep",f"linalg.norm({z}A,dims:new long[]{{-1,0}},keepdim:true)",
                torch.linalg.norm(x,dim=(-1,0),keepdim=True))
        for h,(m,n) in enumerate(((0,3),(3,0),(0,0))):
            e = z+f"Empty{h}"
            a = s.tensor(e,torch.empty(2,m,n,dtype=d),False,d)
            for j,(order,code) in enumerate(matrix_orders()):
                if order in (-1,-2,-math.inf):
                    continue
                s.check(e+f"O{j}",f"linalg.matrix_norm({e},{code})",torch.linalg.matrix_norm(a,order))


def condition_numbers(s):
    rng = torch.Generator().manual_seed(54291)
    for t,d in enumerate((torch.float32,torch.float64)):
        z = f"condition{t}"
        a = torch.randn(2,3,3,dtype=d,generator=rng)*0.25+torch.diag(torch.tensor([2.,3.,4.],dtype=d))
        x = s.tensor(z+"A",a,True,d)
        for j,(order,code) in enumerate(matrix_orders()):
            # Some PyTorch builds overwrite the saved inv_ex output
            # inside cond. Check the public value, then differentiate
            # the equivalent product on these nonsingular matrices.
            expected = torch.linalg.cond(x.mT,order)
            if order not in (-2,2):
                product = (torch.linalg.matrix_norm(x.mT,order)*
                           torch.linalg.matrix_norm(torch.linalg.inv(x.mT),order))
                torch.testing.assert_close(product,expected)
                expected = product
            compare_vjp(s,z+f"P{j}",f"linalg.cond({z}A.mT,{code})",
                        expected,{z+"A":x})
        b = s.tensor(z+"B",torch.randn(3,5,dtype=d,generator=rng),True,d)
        compare_vjp(s,z+"Wide",f"linalg.cond({z}B)",torch.linalg.cond(b),{z+"B":b})
        compare_vjp(s,z+"Tall",f"linalg.cond({z}B.mT,-2.0)",torch.linalg.cond(b.mT,-2),{z+"B":b})
        c = s.tensor(z+"Z",torch.tensor([[[1,0],[0,0]],[[0,0],[0,0]]]),False,d)
        for j,(order,code) in enumerate(matrix_orders()):
            s.check(z+f"Z{j}",f"linalg.cond({z}Z,{code})",torch.linalg.cond(c,order))


def symmetric_spectra(s):
    rng = torch.Generator().manual_seed(8392)
    for t,d in enumerate((torch.float32,torch.float64)):
        for j,(batch,n) in enumerate((((),4),((2,),3),((2,2),5),((3,),1),((0,),4),((2,),0),((2,),9))):
            z = f"eigh{t}A{j}"
            a = torch.randn((*batch,n,n),dtype=d,generator=rng)*0.17
            a += torch.diag(torch.arange(n,dtype=d)*1.4-(n//2))
            x = s.tensor(z,a,True,d)
            for triangle in ("L","U"):
                name = z+triangle
                w,q = torch.linalg.eigh(x.mT,UPLO=triangle)
                s.line(f"var {name} = linalg.eigh({z}.mT,UPLO:'{triangle}');")
                s.check(name+"W",name+".Item1",w)
                s.check(name+"I",f"{name}.Item2.mT.matmul({name}.Item2)",q.mT@q)
                expect = x.mT.tril()+x.mT.tril(-1).mT if triangle=="L" else x.mT.triu()+x.mT.triu(1).mT
                s.check(name+"R",f"{name}.Item2.mul({name}.Item1.unsqueeze(-2)).matmul({name}.Item2.mT)",expect)
                compare_vjp(s,name+"Val",f"linalg.eigvalsh({z}.mT,'{triangle}').square()",
                            torch.linalg.eigvalsh(x.mT,UPLO=triangle).square(),{z:x})
                if x.numel():
                    weight = s.tensor(name+"P",torch.rand(q.shape,generator=rng,dtype=d),False,d)
                    compare_vjp(s,name+"Loss",f"{name}.Item2.square().mul({name}P).sum().add({name}.Item1.mean())",
                                (q.square()*weight).sum()+w.mean(),{z:x})


def pseudo_inverses(s):
    rng = torch.Generator().manual_seed(7539)
    for t,d in enumerate((torch.float32,torch.float64)):
        for j,(batch,m,n) in enumerate((((),4,3),((2,),2,4),((2,2),3,3),((2,),0,2),((0,),3,2),((),3,0))):
            z = f"pinv{t}A{j}"
            v = torch.randn((*batch,n,m),dtype=d,generator=rng)*0.12 + torch.eye(n,m,dtype=d)
            x = s.tensor(z,v,True,d)
            a = x.mT
            s.check(z+"R",f"linalg.matrix_rank({z}.mT)",torch.linalg.matrix_rank(a))
            compare_vjp(s,z+"P",f"linalg.pinv({z}.mT)",torch.linalg.pinv(a),{z:x})
            if x.numel():
                compare_vjp(s,z+"T",f"{z}.mT.pinverse(0.2)",torch.linalg.pinv(x.mT,rtol=0.2),{z:x})
                s.check(z+"Old",f"pinverse({z}.mT)",torch.linalg.pinv(a,rtol=1e-15))
        a = torch.tensor([[[2.,0,0],[0,2.,0],[0,0,0]],[[1.,0,0],[0,-3.,0],[0,0,-0.125]]],dtype=d)
        z = f"pinv{t}B"
        x = s.tensor(z,a,True,d)
        absolute = s.tensor(z+"Abs",torch.tensor([[0.],[0.2],[2.]]),False,d)
        relative = s.tensor(z+"Rel",[0.05,0.0],False,d)
        for hermitian in (True,False):
            h = str(hermitian).lower()
            for i,(args,opts) in enumerate((
                    ("",{}), (",atol:0.125",dict(atol=0.125)), (",rtol:0.08",dict(rtol=0.08)),
                    (f",{z}Abs",dict(atol=absolute)), (f",{z}Abs,{z}Rel",dict(atol=absolute,rtol=relative)))):
                name = z+f"H{int(hermitian)}R{i}"
                suffix = f"{z}{args},hermitian:{h}"
                opts["hermitian"] = hermitian
                # Give the rank oracle its final batch shape. PyTorch 2.14
                # otherwise resizes a preallocated output for extra axes.
                rank_input = x.expand(3,*x.shape) if i>=3 else x
                s.check(name,f"linalg.matrix_rank({suffix})",torch.linalg.matrix_rank(rank_input,**opts))
                compare_vjp(s,name+"P",f"linalg.pinv({suffix})",torch.linalg.pinv(x,**opts),{z:x})
        s.check(z+"Old",f"matrix_rank({z},tol:0.125f,symmetric:true)",
                torch.linalg.matrix_rank(x,atol=0.125,rtol=0,hermitian=True))


def least_squares(s):
    rng = torch.Generator().manual_seed(32120)
    for t,d in enumerate((torch.float32,torch.float64)):
        for j,(batch,rhs,m,n,cols) in enumerate((((),(),5,3,2), ((2,),(2,),3,5,0),
                ((2,1),(1,3),4,3,2), ((1,),(2,),3,4,1), ((),(),3,3,0),
                ((2,),(2,),0,4,2), ((2,),(2,),4,0,3), ((0,),(0,),2,3,1))):
            z = f"ls{t}X{j}"
            x = torch.randn((*batch,n,m),dtype=d,generator=rng)*0.2+torch.eye(n,m,dtype=d)
            a = s.tensor(z+"A",x,True,d)
            shape = (*rhs,m,cols) if cols else (*rhs,m)
            b = s.tensor(z+"B",torch.randn(shape,dtype=d,generator=rng),True,d)
            out = torch.linalg.lstsq(a.mT,b)
            s.line(f"var {z} = linalg.lstsq({z}A.mT,{z}B);")
            s.check(z+"R",z+".Rank",out.rank)
            s.check(z+"E",z+".Residuals",out.residuals)
            s.check(z+"S",z+".SingularValues",out.singular_values)
            if 0 not in a.shape and batch==rhs:
                compare_vjp(s,z+"Y",z+".Solution",out.solution,{z+"A":a,z+"B":b})
            else:
                s.check(z+"Y",z+".Solution",out.solution)
        z = f"ls{t}Cut"
        a = s.tensor(z+"A",[[3.,0.],[0.,0.125],[0.,0.]],True,d)
        b = s.tensor(z+"B",[1.,2.,3.],True,d)
        out = torch.linalg.lstsq(a,b,rcond=0.2)
        s.line(f"var {z} = linalg.lstsq({z}A,{z}B,rcond:0.2);")
        s.check(z+"R",z+".Rank",out.rank)
        compare_vjp(s,z+"Y",z+".Solution",out.solution,{z+"A":a,z+"B":b})


def ldl_factors(s):
    rng = torch.Generator().manual_seed(25191)
    for t,d in enumerate((torch.float32,torch.float64)):
        for i,(batch,n) in enumerate((((),1),((4,),2),((2,1),4),((2,),0),((0,),3),((3,),7))):
            z=f"ldl{t}F{i}"
            a = torch.randn((*batch,n,n),dtype=d,generator=rng)*0.15
            a += torch.diag(torch.where(torch.arange(n)%2==0,2.0,-2.0)).to(d)
            if n>=2:
                a[...,0,0]=0.0
                a[...,1,1]=0.1
                a[...,0,n-1]=3.0
                a[...,n-1,n-1]=0.0
            if n>3:
                a[...,2,2]=4.0
                a[...,1,2]=1.0
            x = s.tensor(z+"A",a,False,d)
            hermitian = bool(i%2)
            flag = str(hermitian).lower()
            ld,p,info = torch.linalg.ldl_factor_ex(x.mT,hermitian=hermitian)
            s.line(f"var {z} = linalg.ldl_factor_ex({z}A.mT,hermitian:{flag});")
            s.check(z+"LD",z+".LU",ld)
            s.check(z+"P",z+".Pivots",p)
            s.check(z+"I",z+".Info",info)
            rhs_batch=(1,3) if batch==(2,1) else ()
            b = s.tensor(z+"B",torch.randn((*rhs_batch,3,n),dtype=d,generator=rng),False,d)
            # Explicitly expand the reference pivots along with the
            # factors. PyTorch 2.14 on macOS faults on the two-way
            # broadcast [2,1,n,n] x [1,3,n,k] with implicit pivots.
            joint = torch.broadcast_shapes(batch,rhs_batch)
            if not ld.numel():
                result = torch.empty(*joint,n,3,dtype=d)
            else:
                result = torch.linalg.ldl_solve(ld.expand(*joint,n,n).contiguous(),
                    p.expand(*joint,n).contiguous(),b.mT.expand(*joint,n,3).contiguous(),hermitian=hermitian)
                original = x.mT.tril()+x.mT.tril(-1).mT
                torch.testing.assert_close(original@result,b.mT.expand(*joint,n,3))
            s.check(z+"Y",f"linalg.ldl_solve({z}.LU,{z}.Pivots,{z}B.mT,hermitian:{flag})",result)
        z=f"ldl{t}Singular"
        data = [[[1.,0.],[2.,4.]],[[0.,8.],[0.,0.]],[[1.,0.],[0.,0.]]]
        x=s.tensor(z+"A",data,False,d)
        ld,p,info=torch.linalg.ldl_factor_ex(x)
        s.line(f"var {z} = linalg.ldl_factor_ex({z}A);")
        s.check(z+"LD",z+".LU",ld)
        s.check(z+"P",z+".Pivots",p)
        s.check(z+"I",z+".Info",info)


def complex_views(s):
    g = torch.Generator().manual_seed(817)
    s.line("using var cvEngine = new Generator(817);")
    for i, dtype in enumerate((torch.complex64, torch.complex128)):
        z = f"cv{i}"
        lanes = torch.float32 if i == 0 else torch.float64
        x = s.tensor(z+"X", torch.randn(3, 4, dtype=dtype), True, dtype)
        for name, op, expected in [
            ("Re",".real",x.real), ("Im",".imag",x.imag), ("Real",".view_as_real()",torch.view_as_real(x)),
            ("Neg",".conj().imag",x.conj().imag), ("Adj",".H.clone()",x.H.clone()),
            ("Conj",".conj_physical()",x.conj_physical()), ("Back",".conj().resolve_conj()",x.conj().resolve_conj()),
            ("ToReal",".@double()",x.real.double()), ("IsReal",".isreal()",x.isreal()),
            ("Slice",".narrow(1,1,2).mH",x.narrow(1,1,2).mH)
        ]:
            s.check(z+name,z+"X"+op,expected)
        compare_vjp(s,z+"ConjD",z+"X.H.imag",x.H.imag,{z+"X":x})
        v = s.tensor(z+"V", torch.randn(4,3,dtype=dtype), False, dtype)
        s.check(z+"SeedGrad",f"autograd.grad(new Tensor[] {{{z}X.H}}, new Tensor[] {{{z}X}}, new Tensor[] {{{z}V}})[0]",
                torch.autograd.grad(x.H,x,v)[0])
        a = s.tensor(z+"A",torch.randn(3,1,dtype=lanes),True,lanes)
        b = s.tensor(z+"B",torch.randn(1,5,dtype=lanes),True,lanes)
        c = torch.complex(a,b)
        s.check(z+"Z",f"complex({z}A,{z}B)",c)
        compare_vjp(s,z+"ZGrad",f"complex({z}A,{z}B).view_as_real().square()",
                    torch.view_as_real(torch.complex(a,b)).square(),{z+"A":a,z+"B":b})
        s.check(z+"Polar",f"polar({z}A.abs(),{z}B)",torch.polar(a.abs(),b))
        for n in (0,1,7,9,16,17):
            for op in ("randn","rand"):
                y = getattr(torch,op)(n,dtype=dtype,generator=g)
                s.check(z+op+str(n),f"{op}({n},dtype:{dtype_name(dtype)},{s.device}generator:cvEngine)",y)
        y = torch.zeros(2,5,dtype=dtype)
        y.conj().normal_(1.5,2.0,generator=g)
        s.line(f"var {z}Y = zeros(2,5,{s.device}dtype:{dtype_name(dtype)});")
        s.line(f"{z}Y.conj().normal_(1.5,2.0,cvEngine);")
        s.check(z+"SignedNormal",z+"Y",y)
        y.conj().uniform_(0.3,0.8,generator=g)
        s.line(f"{z}Y.conj().uniform_(0.3,0.8,cvEngine);")
        s.check(z+"SignedUniform",z+"Y",y)
    s.check("cvState","cvEngine.get_state()",g.get_state())


def complex_arithmetic(s):
    for i,dtype in enumerate((torch.complex64,torch.complex128)):
        z = f"cm{i}"
        lane = torch.float32 if i==0 else torch.float64
        a = s.tensor(z+"A",torch.randn(2,1,3,4,dtype=dtype)/3+0.2j,True,dtype)
        b = s.tensor(z+"B",torch.randn(1,5,4,3,dtype=dtype)/3+0.4,True,dtype)
        x = s.tensor(z+"X",torch.randn(3,1,dtype=dtype)/3+0.5,True,dtype)
        y = s.tensor(z+"Y",torch.randn(1,4,dtype=dtype)/3+0.8j,True,dtype)
        s.check(z+"Matmul",f"matmul({z}A,{z}B)",a@b)
        s.check(z+"Norm",f"{z}A.mH.matmul({z}A)",a.mH@a)
        s.check(z+"Mean",f"{z}A.mean(new long[]{{0,-2}},true)",a.mean((0,-2),True))
        s.check(z+"Sum",f"{z}A.sum(-1)",a.sum(-1))
        s.check(z+"All",f"{z}A.sum()",a.sum())
        s.check(z+"Mixed",f"{z}X+{z}Y.imag",x+y.imag)
        s.check(z+"Alpha",f"{z}X.add({z}Y,new System.Numerics.Complex(-0.5,0.7))",x+(-0.5+0.7j)*y)
        s.check(z+"Product",f"{z}X*{z}Y",x*y)
        s.check(z+"Div",f"{z}X/{z}Y",x/y)
        s.check(z+"Power",f"{z}X.pow({z}Y)",x.pow(y))
        s.check(z+"Root",f"{z}X.pow(0.5)",x.pow(0.5))
        s.check(z+"Select",f"{z}X.where({z}X.real.gt(0L),{z}Y)",torch.where(x.real>0,x,y))
        s.check(z+"Hypot",f"hypot({z}X.real,{z}Y.imag)",torch.hypot(x.real,y.imag))
        for op in ("abs","angle","sgn","neg","exp","exp2","expm1","sqrt","rsqrt","log","log2","log10",
                   "log1p","sin","cos","tan","sinh","cosh","tanh","square","sigmoid","reciprocal",
                   "asin","acos","atan","asinh","acosh","atanh"):
            s.check(z+op,f"{z}A.{op}()",getattr(torch,op)(a))
        compare_vjp(s,z+"MatGrad",f"matmul({z}A,{z}B).view_as_real().square()",
                    torch.view_as_real(a@b).square(),{z+"A":a,z+"B":b})
        compare_vjp(s,z+"DivGrad",f"({z}X/{z}Y).imag", (x/y).imag,{z+"X":x,z+"Y":y})
        compare_vjp(s,z+"MixGrad",f"({z}X*{z}Y).abs()+({z}X+{z}Y).angle()",
                    (x*y).abs()+(x+y).angle(),{z+"X":x,z+"Y":y})
        compare_vjp(s,z+"RootGrad",f"{z}Y.sqrt().real",y.sqrt().real,{z+"Y":y})
        raw = [0j, -2+0j, -3j, 2+3j, complex(float("inf"),0),complex(float("nan"),1)]
        edge = s.tensor(z+"Edge",raw,False,dtype)
        for op in ("isreal","isfinite","isnan","isinf","angle","abs","sqrt"):
            s.check(z+"Edge"+op,f"{z}Edge.{op}()",getattr(torch,op)(edge))
        s.check(z+"Close",f"{z}Edge.isclose({z}Edge,nanEqual:true)", torch.isclose(edge,edge,equal_nan=True))
        s.check(z+"Eq",f"{z}Edge.eq(0L)",edge==0)
        s.check(z+"Ne",f"{z}Edge.ne({z}Edge)",edge!=edge)
        large = 1e30 if i == 0 else 1e200
        p = s.tensor(z+"Big",[large,1.0/large],False,lane)
        s.check(z+"Stable",f"{z}Big.hypot({z}Big)",torch.hypot(p,p))


def fourier(s):
    rng=torch.Generator().manual_seed(434)
    for i,(real,kind) in enumerate(((torch.float32,torch.complex64),(torch.float64,torch.complex128))):
        z=f"fourier{i}"
        a=s.tensor(z+"A",torch.randn(2,3,5,dtype=real,generator=rng),True,real)
        x=s.tensor(z+"X",torch.randn(2,3,5,dtype=kind,generator=rng),True,kind)
        for j,(base,args,cs) in enumerate([
            ("fft",{"n":8,"dim":-1},"8,-1"),
            ("ifft",{"n":4,"dim":1},"4,1"),
            ("rfft",{"n":7,"dim":1},"7,1"),
            ("irfft",{"n":7,"dim":-1},"7,-1"),
            ("hfft",{"n":6,"dim":1},"6,1"),
            ("ihfft",{"n":6,"dim":0},"6,0"),
        ]):
            for r,(suffix,kw,params) in enumerate([
                ("",args,cs),
                ("2",{"s":(5,4),"dim":(-1,0)},"new long[]{5,4},new long[]{-1,0}"),
                ("n",{"s":(-1,6),"dim":(1,2)},"new long[]{-1,6},new long[]{1,2}"),
            ]):
                method=base+suffix
                api="fft_" if method=="fft" else method
                mode=("backward","forward","ortho")[(i+j+r)%3]
                value,src=(a,z+"A") if base in ("rfft","ihfft") else (x,z+"X")
                ref=getattr(torch.fft,method)(value,**kw,norm=mode)
                name=z+method
                s.line(f"var {name}=fft.{api}({src},{params},FFTNormType.{mode.title()});")
                s.check(name,name,ref)
                seed=s.tensor(name+"Seed",torch.randn(ref.shape,dtype=ref.dtype,generator=rng),False,ref.dtype)
                dx=torch.autograd.grad(ref,value,seed)[0]
                s.check(name+"Grad",f"autograd.grad(new Tensor[] {{{name}}},new Tensor[] {{{src}}},"
                        f"new Tensor[] {{{name}Seed}})[0]",dx)
        for n in (1,4,7,12,17,37,64,99):
            name=z+"N"+str(n)
            p=s.tensor(name+"X",torch.randn(2,n,dtype=kind,generator=rng)/4,False,kind)
            s.line(f"var {name}=fft.fft_({name}X);")
            s.check(name,name,torch.fft.fft(p))
            s.check(name+"Back",f"fft.ifft({name})",p)
        for n in (0,1,6,9):
            for op in ("fftfreq","rfftfreq"):
                s.check(z+op+str(n),f"fft.{op}({n},0.25,{s.device}dtype:{dtype_name(real)})",
                        getattr(torch.fft,op)(n,0.25,dtype=real))
        s.check(z+"Roll",f"fft.fftshift({z}X)",torch.fft.fftshift(x))
        s.check(z+"Unroll",f"fft.ifftshift({z}A,new long[]{{0,2}})",torch.fft.ifftshift(a,(0,2)))
        s.check(z+"Natural",f"fft.irfftn({z}X)",torch.fft.irfftn(x))
        s.check(z+"Default",f"fft.fftn({z}A)",torch.fft.fftn(a))
        s.check(z+"Default2",f"fft.fft2({z}X)",torch.fft.fft2(x))
        s.check(z+"Resize",f"fft.fftn({z}A,s:new long[]{{4,7}})",torch.fft.fftn(a,s=(4,7)))


def general_spectra(s):
    # Compare both directed distances to a reference spectrum. Ordering,
    # phase and the basis of a repeated eigenspace are not fixed.
    rng = torch.Generator().manual_seed(5009)
    for t,d in enumerate((torch.float32,torch.float64,torch.complex64,torch.complex128)):
        for j,(batch,n) in enumerate((((),4),((3,),2),((2,2),5),((3,),1),((0,),4),((2,),0),((2,),9))):
            z = f"genEig{t}X{j}"
            a = torch.randn((*batch,n,n),dtype=d,generator=rng)*0.17
            a += torch.diag(torch.arange(n,dtype=a.real.dtype)*1.3-(n//2))
            x = s.tensor(z,a,True,d)
            w,q = torch.linalg.eig(x.mH)
            s.line(f"var {z}P = linalg.eig({z}.mH);")
            s.line(f"var {z}W = {z}P.Item1; var {z}Q = {z}P.Item2;")
            if x.numel()==0:
                s.check(z+"W",z+"W",w)
                s.check(z+"Q",z+"Q",q)
                continue
            # Use a double-precision oracle for the forward spectrum so
            # the two separate float32 QR solves do not compound error.
            reference = torch.linalg.eigvals(x.detach().mH.to(torch.complex128)).to(w.dtype)
            s.tensor(z+"Ref",reference,False,w.dtype)
            s.line(f"var {z}D={z}W.unsqueeze(-1).sub({z}Ref.unsqueeze(-2)).abs();")
            s.check(z+"Fwd",z+"D.amin(-1)",torch.zeros_like(w.real))
            s.check(z+"Rev",z+"D.amin(-2)",torch.zeros_like(w.real))
            s.check(z+"Len",z+"Q.abs().square().sum(-2)",torch.ones_like(w.real))
            s.check(z+"Eq",f"{z}.mH.to_type({dtype_name(q.dtype)}).matmul({z}Q).sub({z}Q.mul({z}W.unsqueeze(-2)))",
                    torch.zeros_like(q))
            s.check(z+"NoQ",f"linalg.eigvals({z}.detach().mH).sub({z}W)",torch.zeros_like(w))
            if j<3:
                # Broadcast the same row weights over every column so
                # equivalent permutations give the same loss and gradient.
                weight = s.tensor(z+"B",torch.rand((*batch,n,1),generator=rng,dtype=w.real.dtype),False,w.real.dtype)
                compare_vjp(s,z+"Vec",f"{z}Q.abs().square().mul({z}B).sum().add({z}W.real.sum())",
                            (q.abs().square()*weight).sum()+w.real.sum(),{z:x})
                compare_vjp(s,z+"Val",f"linalg.eigvals({z}).abs().square().sum()",
                            torch.linalg.eigvals(x).abs().square().sum(),{z:x})


def orthogonal_polynomials(s):
    families = (
        "chebyshev_polynomial_t", "chebyshev_polynomial_u",
        "chebyshev_polynomial_v", "chebyshev_polynomial_w",
        "shifted_chebyshev_polynomial_t", "shifted_chebyshev_polynomial_u",
        "shifted_chebyshev_polynomial_v", "shifted_chebyshev_polynomial_w",
        "hermite_polynomial_h", "hermite_polynomial_he",
        "laguerre_polynomial_l", "legendre_polynomial_p",
    )
    for t,d in enumerate((torch.float32,torch.float64)):
        z=f"poly{t}"
        x=s.tensor(z+"X",[[-1.,-.35,0.,.2,.5,.7,1.,1.125]],True,d)
        n=s.tensor(z+"N",[[-2.,-.75,0.,1.,2.25,3.,4.,7.,9.,12.]],False,d)
        for i,name in enumerate(families):
            f=getattr(torch.special,name)
            s.check(z+"B"+str(i),f"special.{name}({z}X.mT,{z}N)",f(x.mT,n))
            s.check(z+"S"+str(i),f"special.{name}({z}X,{z}N[0,5])",f(x,n[0,5]))
        compare_vjp(s,z+"Entr",f"special.entr({z}X)",torch.special.entr(x),{z+"X":x})
        compare_vjp(s,z+"Sig",f"special.sigmoid({z}X)",x.sigmoid(),{z+"X":x})
        s.check(z+"Inplace",f"special.sigmoid_({z}X.detach().clone())",x.detach().sigmoid())
    a=s.tensor("polyIX",[[0],[1],[2]],False,torch.int32)
    b=s.tensor("polyIN",[0,1,2,3,4,5],False,torch.int64)
    s.check("polyIntegral","special.legendre_polynomial_p(polyIX,polyIN)",torch.special.legendre_polynomial_p(a,b))
    s.check("polyEntropy","special.entr(polyIX)",torch.special.entr(a))


def gamma_functions(s):
    for i,d in enumerate((torch.float32,torch.float64)):
        z=f"gamma{i}"
        x=s.tensor(z+"X",[[-8.75,-3.375,-2.5,-.625,-.125,.125,.25,.5],
                            [.875,1.,1.5,2.,2.25,3.75,8.,35.5]],True,d)
        compare_vjp(s,z+"Log",f"special.gammaln({z}X.mT)",torch.lgamma(x.mT),{z+"X":x})
        compare_vjp(s,z+"Psi",f"special.psi({z}X)",torch.digamma(x),{z+"X":x})
        for k in (0,1,2,3,5):
            compare_vjp(s,z+f"P{k}",f"special.polygamma({k},{z}X)",torch.polygamma(k,x),{z+"X":x})
        a=s.tensor(z+"A",[[1.75,2.5,3.,5.25,13.1,71.]],True,d)
        for p in (1,2,4):
            compare_vjp(s,z+f"M{p}",f"special.multigammaln({z}A,{p})",torch.mvlgamma(a,p),{z+"A":a})
        e=s.tensor(z+"E",[[1.125],[1.5],[2.],[3.],[6.25],[15.]],False,d)
        compare_vjp(s,z+"Z",f"special.zeta({z}E,{z}A)",torch.special.zeta(e,a),{z+"A":a})
        neg=s.tensor(z+"Neg",[[-8.75,-1.5,-.75,-.25,.125]],False,d)
        s.check(z+"Negative",f"special.zeta({z}E,{z}Neg)",torch.special.zeta(e,neg))
        edge=s.tensor(z+"Edge",[-float("inf"),-3.,-2.,-1.,-0.,0.,float("inf"),float("nan")],False,d)
        for op in ("lgamma","digamma"):
            s.check(z+op,f"{op}({z}Edge)",getattr(torch,op)(edge))
        for k in (1,2,3):
            s.check(z+"EdgeP"+str(k),f"polygamma({z}Edge,{k})",torch.polygamma(k,edge))
        for op,extra,ref in [("lgamma","",a.lgamma()),("digamma","",a.digamma()),
                             ("polygamma",",3",a.polygamma(3)),("mvlgamma",",2",a.mvlgamma(2))]:
            s.check(z+op+"Inplace",f"{op}_({z}A.detach().clone(){extra})",ref)
    ints=s.tensor("gammaInts",[1,2,3,4],False,torch.int32)
    s.check("intPsi","gammaInts.digamma()",ints.digamma())
    s.check("intLog","gammaInts.lgamma()",ints.lgamma())


def incomplete_gamma(s):
    for i,d in enumerate((torch.float32,torch.float64)):
        z=f"incGamma{i}"
        a=s.tensor(z+"A",[[1e-8],[.05],[.25],[.5],[1],[1.25],[2],[5],[7.9],[8],[12],[40]],False,d)
        x=s.tensor(z+"X",[[1e-6,.03,.3,.8,1.,1.5,2.,5.,12.,31.,45.,88.]],True,d)
        compare_vjp(s,z+"Lo",f"special.gammainc({z}A,{z}X)",torch.special.gammainc(a,x),{z+"X":x})
        compare_vjp(s,z+"Hi",f"special.gammaincc({z}A,{z}X)",torch.special.gammaincc(a,x),{z+"X":x})
        large=s.tensor(z+"B",[[128.],[1024.],[5000.],[65535.],[65536.],[100000.],[1e8]],False,d)
        t=large+torch.tensor([[-6.,-2.,-.1,0.,.25,1.,5.]],dtype=d)*large.sqrt()
        y=s.tensor(z+"Y",t,False,d)
        s.check(z+"TransitP",f"{z}B.igamma({z}Y)",large.igamma(y))
        s.check(z+"TransitQ",f"{z}B.igammac({z}Y)",large.igammac(y))
        s.check(z+"Both",f"{z}B.igamma({z}Y).add({z}B.igammac({z}Y))",torch.ones_like(y))
        bad=s.tensor(z+"Bad",[-1.,0.,1.,2.,float("inf"),float("nan")],False,d)
        s.check(z+"LimitsP",f"igamma({z}Bad.unsqueeze(1),{z}Bad)",bad.unsqueeze(1).igamma(bad))
        s.check(z+"LimitsQ",f"igammac({z}Bad.unsqueeze(1),{z}Bad)",bad.unsqueeze(1).igammac(bad))
        b=s.tensor(z+"D",[0.,.5,1.,2.,2.,-1.],False,d)
        edge=s.tensor(z+"F",[.1,0.,0.,0.,float("inf"),2.],True,d)
        compare_vjp(s,z+"Edge",f"{z}D.igamma({z}F)",b.igamma(edge),{z+"F":edge})


def bessel_functions(s):
    fixed = ("airy_ai", "bessel_j0", "bessel_j1", "bessel_y0", "bessel_y1",
             "modified_bessel_i0", "modified_bessel_i1", "modified_bessel_k0",
             "modified_bessel_k1", "scaled_modified_bessel_k0", "scaled_modified_bessel_k1",
             "spherical_bessel_j0")
    variable = ("i0","i0e","i1","i1e")
    for i,d in enumerate((torch.float32,torch.float64)):
        z=f"bes{i}"
        x=s.tensor(z+"X",[[-35.,-12.,-8.,-5.,-4.,-3.,-2.,-1.,-.25,-1e-10],
                          [-0.,0.,1e-10,1.e-4,.125,.25,.75,1.,1.9,1.999],
                          [2.,2.4,3.,3.999,4.,4.1,5.,7.999,8.,8.5],
                          [12.,21.,25.,35.,47.,53.,66.,71.,79.,81.]],True,d)
        edges=s.tensor(z+"Edge",[-float("inf"), -1e5,-1000.,-125.,-89.,-88.,88.,89.,95.,100.,
                                  110.,709.,710.,1000.,1e5,float("inf"),float("nan")],False,d)
        for name in fixed+variable:
            f=getattr(torch.special,name)
            s.check(z+name+"X",f"special.{name}({z}X.mT)",f(x.mT))
            s.check(z+name+"Edge",f"special.{name}({z}Edge)",f(edges))
        a=s.tensor(z+"A",[-4.,-1.,-.3,0.,.25,.75,3.5,9.],True,d)
        for name in variable:
            fn=getattr(torch.special,name)
            first=torch.autograd.grad(fn(a).sum(),a,create_graph=True)[0]
            second=torch.autograd.grad(first.sum(),a)[0]
            call=f"special.{name}({z}A)"
            g=z+name+"G"
            s.line(f"var {g}=autograd.grad(new Tensor[] {{ {call}.sum() }}, new Tensor[] {{ {z}A }},create_graph:true)[0];")
            s.check(g,g,first)
            s.check(g+"2",f"autograd.grad(new Tensor[] {{ {g}.sum() }},new Tensor[] {{ {z}A }})[0]",second)
        s.check(z+"inplace",f"i0_({z}A.detach().clone())",torch.i0(a))
        sweep = torch.linspace(-42,42,193,dtype=d)
        grid = s.tensor(z+"Grid",sweep,False,d)
        for name in fixed+variable:
            s.check(z+name+"Grid",f"special.{name}({z}Grid)",getattr(torch.special,name)(grid))
    for i,d in enumerate((torch.float16,torch.bfloat16)):
        z=f"besLow{i}"
        v=s.tensor(z,[-5.,-2.,-.1,0.,.5,1.,3.,7.5],False,d)
        for name in variable:
            fn = getattr(torch.special,name)
            short = fn(v)
            if name == "i0e":
                # On Arm PyTorch 2.14, bf16 i0e(0) gives 0.9921875 for a
                # scalar tail, 1 for a vector lane. Use fp32 opmath for both
                # lengths on all CSharpX backends. Compare both upstream paths.
                promoted = fn(v.float()).to(d)
                torch.testing.assert_close(short,promoted,rtol=2*torch.finfo(d).eps,atol=0)
                short = promoted
                full = s.tensor(z+"Vec",v.repeat(8),False,d)
                s.check(z+name+"Vec",f"special.{name}({z}Vec)",fn(full))
            s.check(z+name,f"special.{name}({z})",short)
    v=s.tensor("besInt",[-1,0,1,3,10],False,torch.int32)
    for name in fixed+variable:
        s.check("besInt"+name,f"special.{name}(besInt)",getattr(torch.special,name)(v))


def integer_bits(s):
    actions = ("bitwise_and", "bitwise_or", "bitwise_xor", "bitwise_left_shift", "bitwise_right_shift", "gcd", "lcm")
    for j,d in enumerate((torch.uint8,torch.int8,torch.int16,torch.int32,torch.int64)):
        z=f"bitmap{j}"
        info=torch.iinfo(d)
        m=info.bits
        x=s.tensor(z+"X",[[info.min, info.min+1, info.max,72,9,0,-7 if j else 129]],False,d)
        y=s.tensor(z+"Y",[0,1,2,3,m-1,m,m+1,-1 if j else 255,info.max],False,d)
        for name in actions:
            f=getattr(torch,name)
            s.check(z+name,f"{name}({z}X.mT,{z}Y)",f(x.mT,y))
            s.check(z+name+"In",f"{z}X.clone().{name}_({z}X)",getattr(x.clone(),name+"_")(x))
        s.check(z+"Not",f"{z}X.bitwise_not()",~x)
        s.check(z+"Ne",f"{z}X.clone().not_equal_({z}X)",x.clone().not_equal_(x))
        s.check(z+"Le",f"{z}X.clone().less_equal_({z}X)",x.clone().less_equal_(x))
    for j,(left,right) in enumerate(((torch.bool,torch.int8),(torch.int8,torch.uint8),(torch.int16,torch.int64),
                                     (torch.int32,torch.bool),(torch.int64,torch.int16))):
        z=f"bitmix{j}"
        a=s.tensor(z+"A",[[[1,9,0]],[[7,5,6]]],False,left)
        b=s.tensor(z+"B",[[4],[0],[2],[8]],False,right)
        for name in actions:
            s.check(z+name,f"{z}A.{name}({z}B)",getattr(torch,name)(a,b))
    a=s.tensor("bitsLarge",[2**61+7,-(2**61+7),2**62+1,2**62+4,0],False,torch.int64)
    b=s.tensor("bitsOther",[-5,10,61,-7,0],False,torch.int64)
    for name in actions:
        s.check("bitsWide"+name,f"{name}_(bitsLarge.clone(),bitsOther)",getattr(torch,name)(a,b))
    a=s.tensor("bitsSmall",[101,120,74,3],False,torch.int8)
    b=s.tensor("bitsZero",257,False,torch.int64)
    for name in actions:
        s.check("bitsNarrow"+name,f"{name}(bitsSmall,bitsZero)",getattr(torch,name)(a,b))


def ieee_words(s):
    pairs=("copysign","nextafter","fmin","fmax","heaviside")
    for i,d in enumerate((torch.float16,torch.bfloat16,torch.float32,torch.float64)):
        z=f"ieee{i}"
        tiny=torch.finfo(d).tiny
        limit=torch.finfo(d).max
        step=tiny*torch.finfo(d).eps
        x=s.tensor(z+"X",[-math.inf,-limit,-1.,-tiny,-step,-0.,0.,step,tiny,1.,limit,math.inf,math.nan],True,d)
        y=s.tensor(z+"Y",[[-math.inf],[-1.],[-0.],[0.],[1.],[math.inf],[math.nan]],True,d)
        for name in pairs:
            op=getattr(torch,name)
            s.check_words(z+name,f"{name}({z}X,{z}Y)",op(x,y))
        s.check_words(z+"Clean",f"nan_to_num({z}X)",torch.nan_to_num(x))
        s.check_words(z+"Custom",f"{z}X.detach().clone().nan_to_num_(nan:-2.0,posinf:-0.0,neginf:7.0)",
                      torch.nan_to_num(x,nan=-2.,posinf=-0.,neginf=7.))
        a=s.tensor(z+"A",[[2.,2.,-3.,-0.],[3.,-1.,0.,1.]],True,d)
        b=s.tensor(z+"B",[2.,0.,-3.,-0.],True,d)
        for name in pairs[:-1]:
            f=getattr(torch,name)
            compare_vjp(s,z+name+"V",f"{z}A.{name}({z}B)",f(a,b),{z+"A":a,z+"B":b})
        compare_vjp(s,z+"V",f"{z}X.nan_to_num()",torch.nan_to_num(x),{z+"X":x})
        for name in ("copysign","nextafter","heaviside"):
            s.check_words(z+name+"In",f"{name}_({z}A.detach().clone(),{z}B.detach())",getattr(torch,name)(a,b))
    for i,d in enumerate((torch.bool,torch.int8,torch.int64)):
        z=f"iword{i}"
        a=s.tensor(z+"A",[0,1,-1,3,0],False,d)
        b=s.tensor(z+"B",[2,0,9,-4,0],False,d)
        for name in ("copysign","heaviside","fmax","fmin"):
            s.check(z+name,f"{name}({z}A,{z}B)",getattr(torch,name)(a,b))
        s.check(z+"Copy",f"{z}A.nan_to_num()",torch.nan_to_num(a))
    for i,d in enumerate((torch.complex64,torch.complex128)):
        z=f"ieeeC{i}"
        a=s.tensor(z,[complex(math.nan,3),complex(math.inf,-math.inf),complex(-2,math.nan)],False,d)
        s.check(z+"R",f"{z}.nan_to_num(nan:-3.0,posinf:9.0)",torch.nan_to_num(a,nan=-3.,posinf=9.))


def binary_exponents(s):
    for i,d in enumerate((torch.float16,torch.bfloat16,torch.float32,torch.float64)):
        z=f"bexp{i}"
        info=torch.finfo(d)
        tiny=info.tiny
        sub=tiny*info.eps
        maximum=info.max
        top=math.frexp(maximum)[1]
        bottom=math.frexp(sub)[1]
        x=s.tensor(z+"X",[[-math.inf,-maximum,-3.,-.5,-tiny,-sub,-0.,0.,sub,2*sub,3*sub,5*sub],
                          [tiny-sub,tiny,tiny+sub,.125,.75,1.,1.+info.eps,1.5,3.5,maximum,math.inf,math.nan]],True,d)
        m,e=torch.frexp(x.mT)
        s.line(f"var {z}Split=frexp({z}X.mT);")
        s.check_words(z+"Mantissa",z+"Split.Mantissa",m)
        s.check(z+"Exponent",z+"Split.Exponent",e)
        s.check_words(z+"Round",f"{z}Split.Mantissa.ldexp({z}Split.Exponent)",torch.ldexp(m,e))
        s.check(z+"G",f"autograd.grad(new Tensor[] {{ {z}Split.Mantissa.sum() }},new Tensor[] {{ {z}X }})[0]",
                torch.autograd.grad(m.sum(),x)[0])
        k=s.tensor(z+"K",[[-2147483648],[-4097],[bottom-2],[bottom-1],[-2],[-1],[0],[1],[top-1],
                            [top],[top+1],[4097],[2147483647]],False,torch.int32)
        v=x.flatten()
        s.check_words(z+"Scaled",f"ldexp({z}X.flatten(),{z}K)",torch.ldexp(v.expand(k.shape[0],-1),k))
        a=s.tensor(z+"A",[[1.],[0.],[-1.],[3.]],True,d)
        b=s.tensor(z+"B",[-2,0,1,5],False,torch.int64)
        compare_vjp(s,z+"Grad",f"{z}A.ldexp({z}B)",torch.ldexp(a.expand(-1,b.shape[0]),b),{z+"A":a})
        h=s.tensor(z+"H",[-1,0,0,1,2,-1,0,1,3,-1,2,-2],False,torch.int16)
        s.check_words(z+"In",f"ldexp_({z}X.detach().clone(),{z}H)",torch.ldexp(x,h))
        a=s.tensor(z+"Q",[.75,1.25,1.5,-1.,3.,.25],True,d)
        b=s.tensor(z+"R",[1.,-.5,2.,-.25,1.25,-1.],True,d)
        compare_vjp(s,z+"Frac",f"{z}Q.ldexp({z}R)",torch.ldexp(a,b),{z+"Q":a,z+"R":b})
    a=s.tensor("bexpInt",[0,1,-2,3,4],False,torch.int32)
    b=s.tensor("bexpPow",[2**32,2**31+1,-2**32,8,-1],False,torch.int64)
    s.check_words("bexpIntScale","ldexp(bexpInt,bexpPow)",torch.ldexp(a,b))
    for i,d in enumerate((torch.complex64,torch.complex128)):
        z=f"bexpC{i}"
        a=s.tensor(z,[1+2j,-3j,-3+1j],False,d)
        b=s.tensor(z+"B",[2,-3,0],False,torch.int32)
        s.check(z+"Scale",f"ldexp({z},{z}B)",torch.ldexp(a,b))


def log_pairs(s):
    for i,d in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z=f"logp{i}"
        x=s.tensor(z+"X",[[-1000.,-10.,-2.,0.,2.,1.,1000.],[-2.,-.5,1.,2.,.5,0.,1.]],True,d)
        y=s.tensor(z+"Y",[-1000.,1.,-.5,0.,-7.,-1000.,1000.],True,d)
        a=s.tensor(z+"A",[-math.inf,-math.inf,math.inf,math.inf,math.nan,0.],False,d)
        b=s.tensor(z+"B",[-math.inf,math.inf,math.inf,1.,2.,math.nan],False,d)
        for name in ("logaddexp","logaddexp2"):
            op=getattr(torch,name)
            compare_vjp(s,z+name,f"{name}({z}X,{z}Y)",op(x,y),{z+"X":x,z+"Y":y})
            s.check(z+name+"edge",f"{z}A.{name}({z}B)",op(a,b))
        u=s.tensor(z+"U",[[.5,1.25,2.0],[1.5,.125,4.]],True,d)
        v=s.tensor(z+"V",[-2.,0.,2.5],True,d)
        compare_vjp(s,z+"Pow",f"float_power({z}U,{z}V)",torch.float_power(u,v),{z+"U":u,z+"V":v})
    x=s.tensor("floWeights",[-3,7,1],False,torch.int64)
    y=s.tensor("floOrders",[-2,3,-5],False,torch.int32)
    s.check("floInt","floWeights.float_power(floOrders)",torch.float_power(x,y))
    for i,d in enumerate((torch.complex64,torch.complex128)):
        z=f"clp{i}"
        a=s.tensor(z+"A",[[.1-.5j,-1.+3j,1.+4.j],[.1+2j,-2.+.25j,-1.+.125j]],True,d)
        b=s.tensor(z+"B",[1.-.2j,1.25+2j,1.-4.j],True,d)
        for key in ("logaddexp","float_power"):
            value=getattr(torch,key)(a,b)
            name=z+key
            s.check(name,f"{z}A.{key}({z}B)",value)
            compare_vjp(s,name+"Real",f"{key}({z}A,{z}B).real",value.real,{z+"A":a,z+"B":b})
        zero=s.tensor(z+"Zero",[0j],False,d)
        orders=s.tensor(z+"Orders",[2+1j,3.,1.,.5,0.,1j,-.5,-1+2j],False,d)
        s.check(z+"ZeroPower",f"float_power({z}Zero,{z}Orders)",torch.float_power(zero,orders))
        a=s.tensor(z+"Edge",[1+4j,1-4j,complex(-math.inf,1),complex(math.inf,1),complex(math.inf,0),
                               complex(0,math.nan),1+0j],False,d)
        b=s.tensor(z+"EdgeB",[1-4j,1+4j,complex(-math.inf,2),complex(math.inf,1),complex(math.inf,0),
                                2+0j,complex(math.inf,0)],False,d)
        s.check(z+"Limit",f"logaddexp({z}Edge,{z}EdgeB)",torch.logaddexp(a,b))


def sample_calculus(s):
    s.statements.insert(1,"using System.Linq;")
    for i,d in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z=f"calc{i}"
        a=s.tensor(z+"A",[[1.,math.nan,3.,-1.],[math.nan]*4,[4.,2.,1.,3.]],True,d)
        compare_vjp(s,z+"Total",f"nansum({z}A)",torch.nansum(a),{z+"A":a})
        compare_vjp(s,z+"Mean",f"{z}A.nanmean(-1,true)",torch.nanmean(a,-1,True),{z+"A":a})
        s.check(z+"Wide",f"nanmean({z}A,keepdim:true,dtype:float64)",torch.nanmean(a,keepdim=True,dtype=torch.float64))
        x=s.tensor(z+"X",[0.,1.,1.5,3.,5.],True,d)
        y=s.tensor(z+"Y",[[1.,2.,4.,3.,-1.],[-1.,0.,8.,2.,0.],[3.,5.,2.,6.,4.]],True,d)
        pad=s.tensor(z+"P",[[2.],[3.],[-1.]],True,d)
        compare_vjp(s,z+"Second",f"diff({z}Y,2,-1,{z}P,{z}P)",torch.diff(y,2,-1,prepend=pad,append=pad),
                    {z+"Y":y,z+"P":pad})
        for op in ("cumulative_trapezoid","trapezoid"):
            fn=getattr(torch,op)
            compare_vjp(s,z+op,f"{op}({z}Y.t(),{z}X,0)",fn(y.T,x,dim=0),{z+"Y":y,z+"X":x})
            compare_vjp(s,z+op+"Dx",f"{z}Y.{op}(-.5,0)",fn(y,dx=-.5,dim=0),{z+"Y":y})
        s.check(z+"Trapz",f"trapz({z}Y,{z}X.reshape(1,5))",torch.trapz(y,x.reshape(1,5)))
        for j,g in enumerate(torch.gradient(y,spacing=-2,dim=(-1,0),edge_order=2)):
            compare_vjp(s,z+f"Grad{j}",f"gradient({z}Y,-2,dims:new long[]{{-1,0}},edge_order:2).ToArray()[{j}]",
                        g,{z+"Y":y})
    mask=s.tensor("calcMask",[True,True,False,False,True],False,torch.bool)
    s.check("calcXor","calcMask.diff(2)",torch.diff(mask,2))
    s.check("calcBitSum","calcMask.nansum()",torch.nansum(mask))
    ints=s.tensor("calcInt",[[1,3,7,4],[1,2,5,3]],False,torch.int64)
    s.check("calcGrad","gradient(calcInt,dim:-1).ToArray()[0]",torch.gradient(ints,dim=-1)[0])
    s.check("calcWhole","trapz(calcInt)",torch.trapz(ints))
    s.check("calcShort","calcInt.diff(8)",torch.diff(ints,8))
    empty=s.tensor("calcEmpty",torch.empty(2,0,3))
    s.check("calcVoid","calcEmpty.trapezoid(dim:1)",torch.trapezoid(empty,dim=1))
    s.check("calcVoidCum","cumulative_trapezoid(calcEmpty,dim:1)",torch.cumulative_trapezoid(empty,dim=1))
    s.check("calcVoidNan","calcEmpty.nanmean(1)",torch.nanmean(empty,1))
    c=s.tensor("calcCx",[1-3j,4+2j,2-1j,1+1j],False,torch.complex128)
    s.check("calcComplexIntegral","calcCx.cumulative_trapezoid(.5)",torch.cumulative_trapezoid(c,dx=.5))
    s.check("calcComplexGrad","gradient(calcCx).ToArray()[0]",torch.gradient(c)[0])
    s.check("calcComplexDiff","calcCx.diff(2)",torch.diff(c,2))


def prefix_extrema(s):
    # Repeated ties at 31/32/33 and a second partial warp. A leading NaN
    # wins until another NaN replaces it, including across a chunk boundary.
    for i,d in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16,torch.int64,
                          torch.int32,torch.int16,torch.int8,torch.uint8,torch.bool)):
        z=f"pref{i}"
        data=torch.arange(3*67).reshape(3,67)
        data=((data*17)%23-11).to(d)
        if d.is_floating_point:
            data[0,:7]=torch.tensor([0.,-0.,0.,3.,-2.,math.inf,-math.inf],dtype=d)
            data[1,0]=math.nan
            data[1,31:34]=math.nan
            data[1,64]=math.nan
            data[2,:]=torch.arange(67,dtype=d)%6
            data[2,31:34]=10
        elif d == torch.bool:
            data=torch.arange(201).reshape(3,67)%7 < 4
        else:
            limit=torch.iinfo(d)
            data[0,30:34]=limit.max
            data[1,30:34]=limit.min
            data[2,0]=limit.max-1
            data[2,-1]=limit.max
        x=s.tensor(z+"X",data,d.is_floating_point,d)
        for op in ("cummin","cummax"):
            fn=getattr(torch,op)
            v,k=fn(x,-1)
            key=z+op
            s.line(f"var {key}={op}({z}X,-1);")
            if d.is_floating_point:
                s.check_words(key+"V",key+".values",v)
                expected=torch.autograd.grad(v.sum(),x)[0]
                s.check(key+"G",f"autograd.grad(new Tensor[]{{{key}.values.sum()}},new Tensor[]{{{z}X}})[0]",expected)
            else:
                s.check(key+"V",key+".values",v)
            s.check(key+"I",key+".indices",k)
            s.check(key+"T",f"{z}X.t().{op}(0).indexes",k.T)
    a=s.tensor("prefixScalar",-3.)
    compare_vjp(s,"prefScalar","prefixScalar.cummax(-1).values",a.cummax(-1).values,{"prefixScalar":a})
    a=s.tensor("prefEmpty",torch.empty(3,0,5))
    s.check("prefEmptyIndices","prefEmpty.cummin(1).indexes",a.cummin(1).indices)
    u=s.tensor("prefNonLast",torch.arange(2*5*3).reshape(2,5,3)%7)
    compare_vjp(s,"prefAxis","cummin(prefNonLast,1).values",u.cummin(1).values,{"prefNonLast":u})


def ordered_search(s):
    for i,d in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16,torch.int64,
                          torch.int32,torch.int16,torch.int8,torch.uint8)):
        z=f"bins{i}"
        if d.is_floating_point:
            data=[-math.inf,-3.,-0.,0.,.5,.5,2.,math.inf]
            samples=[math.nan,-math.inf,-3.25,-0.,0.,.125,.5,1.,2.,math.inf]
        else:
            lo,hi=torch.iinfo(d).min,torch.iinfo(d).max
            data=[lo,lo+1,2,3,3,3,hi-2,hi]
            samples=[hi,lo,lo+1,hi-1,hi-2,2,3,4,12,17]
        a=s.tensor(z+"A",data,False,d)
        x=s.tensor(z+"X",torch.tensor(samples,dtype=d).reshape(2,5),False,d)
        b=s.tensor(z+"B",torch.stack([a.roll(3),a.flip(0)]),False,d)
        idx=s.tensor(z+"Idx",b.argsort(),False,torch.int64)
        for mode in (False,True):
            flag=str(mode).lower()
            name=z+flag
            s.check(name+"B",f"{z}X.t().bucketize({z}A,{flag},{flag})",
                    torch.bucketize(x.T.contiguous(),a,out_int32=mode,right=mode))
            s.check(name+"S",f"searchsorted({z}B,{z}X,{flag},{flag},{z}Idx)",
                    torch.searchsorted(b,x,out_int32=mode,right=mode,sorter=idx))
            s.check(name+"M",f"isin({z}X,{z}A,invert:{flag})",torch.isin(x,a,invert=mode))
        test=s.tensor(z+"T",a.repeat(7).roll(11),False,d)
        s.check(z+"Big",f"{z}X.isin({z}T)",torch.isin(x,test))
    a=s.tensor("binNarrow",[0,1],False,torch.int8)
    s.check("binScalar","searchsorted(binNarrow,200)",torch.searchsorted(a,200))
    a=s.tensor("binLarge",[2**53-1,2**53,2**53+1],False,torch.int64)
    s.check("binLong","searchsorted(binLarge,9007199254740993L,false,false,null)",torch.searchsorted(a,2**53+1))
    a=s.tensor("binEmpty",[],False)
    x=s.tensor("binKeys",[[.25,4.,5.]],False)
    s.check("binNone","bucketize(binKeys,binEmpty)",torch.bucketize(x,a))
    s.check("binInvert","binKeys.isin(binEmpty,invert:true)",torch.isin(x,a,invert=True))
    a=s.tensor("binInt",[-3,0,4,10],False,torch.int32)
    s.check("binMix","searchsorted(binInt,binKeys)",torch.searchsorted(a,x))
    s.check("binFloat","searchsorted(binInt,.1)",torch.searchsorted(a,.1))


def histograms(s):
    for i,d in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16)):
        z=f"statHist{i}"
        data=[-3.,-2.,-1.875,-1.,-.25,-0.,0.,.5,1.,1.,2.,2.125,4.,math.nan,math.inf,-math.inf]
        a=s.tensor(z+"X",torch.tensor(data).reshape(4,4),False,d)
        x=s.tensor(z+"Y",torch.linspace(-3,5,57),False,d)
        c=s.tensor(z+"C",[-3.5]*13,False,d)
        e=s.tensor(z+"E",torch.empty(0,4),False,d)
        s.check(z+"Fixed",f"histc({z}X.t(),8,-2,2)",torch.histc(a.T,8,-2,2))
        s.check(z+"Auto",f"{z}Y.histc(11)",x.histc(11))
        s.check(z+"Constant",f"histc({z}C,5,3,3)",c.histc(5,3,3))
        s.check(z+"Empty",f"histc({z}E,3)",e.histc(3))
        if d not in (torch.float32,torch.float64):
            s.check(z+"Round",f"histc({z}C.reshape(1,13).expand(400,13),5)",c.expand(400,13).histc(5))
            continue
        b=s.tensor(z+"B",[-2.,-1.,-.25,0.,0.,.5,2.],False,d)
        w=s.tensor(z+"W",torch.arange(16).reshape(4,4)/4-.25,False,d)
        for label, expression, ref in [
            ("Grid",f"{z}X,8,(-2.0,2.0)",torch.histogram(a,8,range=(-2.,2.))),
            ("Count",f"{z}X.t(),{z}B",torch.histogram(a.T,b)),
            ("Density",f"{z}X.t(),4,(-2.0,2.0),{z}W,true",
             torch.histogram(a.T,4,range=(-2.,2.),weight=w,density=True)),
            ("Weights",f"{z}X,{z}B,{z}W.t()",torch.histogram(a,b,weight=w.T)),
            ("Linspace",f"{z}Y,11",torch.histogram(x,11)),
            ("Pad",f"{z}C,3",torch.histogram(c,3)),
            ("Empty",f"{z}E,3,density:true",torch.histogram(e,3,density=True)),
            ("Equal",f"{z}Y,2,range:(1.0,1.0)",torch.histogram(x,2,range=(1.,1.))),
        ]:
            prefix=z+label+"Pair"
            s.line(f"var {prefix}=histogram({expression});")
            s.check(prefix+"H",prefix+".hist",ref.hist)
            s.check(prefix+"B",prefix+".bin_edges",ref.bin_edges)
        s.check(z+"Zero",f"histogram({z}C,{z}B,density:true).hist",torch.histogram(c,b,density=True).hist)
    for i,d in enumerate((torch.int64,torch.int32,torch.int16,torch.int8,torch.uint8)):
        z=f"countBin{i}"
        x=s.tensor(z+"X",[2,0,1,0,0,7,8,8,7,1,7],False,d)
        s.check(z+"I",f"bincount({z}X,minlength:13)",torch.bincount(x,minlength=13))
        for j,wd in enumerate((torch.float32,torch.float64,torch.int16,torch.float16,torch.bfloat16,torch.bool,torch.complex64)):
            name=z+str(j)
            w=s.tensor(name+"W",torch.arange(11)/4,False,wd)
            s.check(name+"B",f"{z}X.bincount({name}W,2)",torch.bincount(x,w,minlength=2))
    x=s.tensor("countBinE",[],False,torch.int64)
    w=s.tensor("countBinEmptyW",[],False,torch.float32)
    s.check("countBinEmpty","bincount(countBinE,countBinEmptyW,3)",torch.bincount(x,w,3))


def statistics_and_renorm(s):
    rows=torch.tensor([[.5,-2.,1.,5.,1.],[2.,1.,2.,3.,-2.5],[-3.,1.,4.,-1.,.75]],dtype=torch.float64)
    for i,d in enumerate((torch.float32,torch.float64,torch.complex64,torch.complex128)):
        z=f"covW{i}"
        data=rows+1j*rows.roll((1,-1),(0,1))/4 if d.is_complex else rows
        x=s.tensor(z+"X",data.T,True,d)
        f=s.tensor(z+"F",[2,1,0,3,1],False,torch.int32)
        a=s.tensor(z+"A",[.75,1.5,2.,1.,.5],True,x.real.dtype)
        y=x.T
        for m,expression,out,weighted in [
                ("Plain",f"{z}X.t().cov()",y.cov(),False),
                ("Freq",f"cov({z}X.t(),0,fweights:{z}F)",y.cov(correction=0,fweights=f),False),
                ("Weight",f"cov({z}X.t(),aweights:{z}A)",y.cov(aweights=a),True),
                ("Both",f"cov({z}X.t(),2,{z}F,{z}A)",y.cov(correction=2,fweights=f,aweights=a),True),
                ("Neg",f"{z}X.t().cov(-1,{z}F,{z}A)",y.cov(correction=-1,fweights=f,aweights=a),True),
                ("Corr",f"corrcoef({z}X.t())",y.corrcoef(),False),
                ("Scale",f"renorm({z}X.t(),2.0f,-1,3.25f)",y.renorm(2,-1,3.25),False),
                ("Abs",f"{z}X.t().renorm(1.0f,0,2.5f)",y.renorm(1,0,2.5),False),
                ("Inf",f"renorm({z}X.t(),float.PositiveInfinity,0,2.0f)",y.renorm(math.inf,0,2),False)]:
            inputs={z+"X":x}
            if weighted: inputs[z+"A"]=a
            if out.is_complex():
                expression=f"({expression}).resolve_conj().view_as_real()"
                out=torch.view_as_real(out.resolve_conj())
            compare_vjp(s,z+m,expression,out,inputs)
    for i,d in enumerate((torch.int16,torch.int64,torch.float16,torch.bfloat16,torch.float32,torch.float64)):
        z=f"obs{i}"
        x=s.tensor(z+"X",rows.round(),False,d)
        f=s.tensor(z+"F",[1,3,2,1,1],False,torch.int64)
        a=s.tensor(z+"A",[1.,1.5,2.,.5,.25],False,torch.float64)
        s.check(z+"FOnly",f"cov({z}X,fweights:{z}F)",x.cov(fweights=f))
        s.check(z+"Mix",f"cov({z}X,aweights:{z}A)",x.cov(aweights=a))
        s.check(z+"Corr",f"{z}X.corrcoef()",x.corrcoef())
        if d.is_floating_point:
            s.check(z+"Half",f"{z}X.renorm(0.5f,1,4.0f)",x.renorm(.5,1,4.))
    for i,data in enumerate(([1.,2.,4.],[3.],[],3.,[[1.,1.,1.],[.5,1.,.5]],torch.empty(0,3),torch.empty(2,0))):
        z=f"sampleCov{i}"
        x=s.tensor(z+"X",data,False)
        s.check(z+"Plain",f"cov({z}X)",x.cov())
        s.check(z+"Adjust",f"{z}X.cov(3)",x.cov(correction=3))
        s.check(z+"Corr",f"corrcoef({z}X)",x.corrcoef())
    # Two exact winners, an unscaled inexact maximum, and one exact
    # winner exercise a non-unit seed and the no-scaling backward branch.
    for i,d in enumerate((torch.complex64,torch.complex128)):
        z=f"capTie{i}"
        x=s.tensor(z+"X",[[3+4j,-5+0j],[.25+.5j,.5+1j],[0-4j,0+2j]],True,d)
        seed=s.tensor(z+"Seed",[[[0.,-1.],[3.,.5]],[[2.,-3.],[.5,4.]],[[1.,2.],[3.,-2.]]],False,x.real.dtype)
        compare_vjp(s,z,f"renorm({z}X,float.PositiveInfinity,0,2.0f).view_as_real().mul({z}Seed)",
                    torch.view_as_real(x.renorm(math.inf,0,2))*seed,{z+"X":x})
    x=s.tensor("normThree",torch.arange(24).reshape(2,4,3)/5-1)
    for axis in (0,1,2):
        compare_vjp(s,f"limitNorm{axis}",f"renorm(normThree,3.0f,{axis},1.5f)",
                    x.renorm(3,axis,1.5),{"normThree":x})


def renorm_precision(s):
    # The zero row must pass its gradient even with maxnorm=0. The two
    # nonzero rows distinguish a single cast of the full derivative from
    # summing the separately rounded direct and scale terms.
    for i,d in enumerate((torch.float32,torch.float64,torch.float16,torch.bfloat16,torch.complex64,torch.complex128)):
        x0=[[0.,0.,0.],[1.,-2.,3.],[1.,1.,0.]]
        z=f"capZero{i}"
        x=s.tensor(z+"X",x0,True,d)
        for j,(p,m) in enumerate(((.5,1.),(2.,1.),(2.,0.),(math.inf,1.),(3.,.5),(1.,.5),(1.5,1.))):
            order="float.PositiveInfinity" if math.isinf(p) else f"{p}f"
            out=x.renorm(p,-2,m)
            expr=f"{z}X.renorm({order},-2,{m}f)"
            if d.is_complex:
                expr+=".view_as_real()"
                out=torch.view_as_real(out)
            compare_vjp(s,z+str(j)+"R",expr,out,{z+"X":x})


def renorm_history(s):
    # The derivative reads the original input. The output may be modified
    # unless another operation, e.g. square, independently saved it.
    for edit in range(3):
        z=f"capEdit{edit}"
        x=s.tensor(z+"X",[[1.,2.,3.],[0.,0.,0.]])
        y=torch.renorm(x,2,0,1)
        s.line(f"var {z}Y=renorm(input:{z}X,p:2,dim:0,maxnorm:1);")
        if edit==2:
            loss=y.square().sum()
            s.line(f"var {z}Loss={z}Y.square().sum();")
        with torch.no_grad():
            (x if edit==0 else y).add_(1.)
        s.line(f"using (no_grad()) {z}{'X' if edit==0 else 'Y'}.add_(1.0f);")
        if edit!=2:
            loss=y.sum()
            s.line(f"var {z}Loss={z}Y.sum();")
        try:
            loss.backward()
        except RuntimeError as error:
            if "modified by an inplace operation" not in str(error) or x.grad is not None:
                raise
            s.line(f"bool {z}Failed=false; try {{ {z}Loss.backward(); }} "
                   f"catch (InvalidOperationException) {{ {z}Failed=true; }} "
                   f"if (!{z}Failed || {z}X.grad is not null) "
                   f'throw new Exception("{z} accepted modified storage or committed a partial gradient");')
        else:
            s.line(f"{z}Loss.backward();")
            s.check(z+"DX",z+"X.grad",x.grad)
        s.check(z+"Input",z+"X",x)
        s.check(z+"Output",z+"Y",y)
    # A kept empty axis is legal for infinity. A reduced empty axis has
    # no infinity-norm identity and is covered by TorchStatistics.csxx.
    for i,(shape,p) in enumerate([((0,3),math.inf),((2,0),2.),((0,0),2.),((2,3,0),2.)]):
        z=f"capEmpty{i}"
        x=s.tensor(z+"X",torch.empty(shape))
        order="float.PositiveInfinity" if math.isinf(p) else "2.0f"
        compare_vjp(s,z,f"{z}X.renorm({order},0,1)",x.renorm(p,0,1),{z+"X":x})


def matmul_broadcast_history(s):
    # Bmm reads a copy if the expanded prefix cannot be flattened as a
    # view. In-place writes through the original storage are then legal.
    # A non-broadcast, dense operand still shares its version counter.
    for case, (ba, bb) in enumerate((((2,1),(1,3)), ((2,3),(1,3)), ((2,1),(2,3)))):
        for edit, name in enumerate(("A","B","Y")):
            z = f"editMM{case}_{edit}"
            a = s.tensor(z+"A",torch.arange(math.prod(ba)*15).reshape(*ba,3,5)%7-3)
            b = s.tensor(z+"B",torch.arange(math.prod(bb)*35).reshape(*bb,5,7)%11-5)
            y = a @ b
            with torch.no_grad():
                (a,b,y)[edit].add_(2.)
            s.line(f"var {z}Y=matmul({z}A,{z}B); using(no_grad()) {z}{name}.add_(2.0f);")
            try:
                y.sum().backward()
            except RuntimeError as error:
                if "modified by an inplace operation" not in str(error):
                    raise
                s.line(f"bool {z}Failed=false; try {{ {z}Y.sum().backward(); }} "
                       f"catch (InvalidOperationException) {{ {z}Failed=true; }} "
                       f"if (!{z}Failed || {z}A.grad is not null || {z}B.grad is not null) "
                       f'throw new Exception("{z} accepted modified matrix or committed partial gradients");')
            else:
                s.line(f"{z}Y.sum().backward();")
                s.check(z+"DA",z+"A.grad",a.grad)
                s.check(z+"DB",z+"B.grad",b.grad)
            s.check(z+"Edited",z+name,(a,b,y)[edit])

    # A padded left view and a physical right transpose. The snapshots
    # must preserve graph edges for a mixed Hessian-vector product.
    a = s.tensor("curveMMA",(torch.arange(42).reshape(2,1,3,7)%11-5)/8)
    b = s.tensor("curveMMB",(torch.arange(105).reshape(1,3,7,5)%7-3)/8)
    v = s.tensor("curveMMV",(torch.arange(42).reshape(a.shape)%5-2)/4,False)
    y = a[...,1:6] @ b.transpose(-1,-2)
    da,db = torch.autograd.grad(y.square().sum(),(a,b),create_graph=True)
    ha,hb = torch.autograd.grad((da*v).sum()+db.sum(),(a,b))
    s.line("var curveMMY=curveMMA.narrow(3,1,5).matmul(curveMMB.transpose(-1,-2));")
    s.line("var curveMMD=autograd.grad(new Tensor[]{curveMMY.square().sum()},"
           "new Tensor[]{curveMMA,curveMMB},create_graph:true,retain_graph:true);")
    s.line("var curveMMH=autograd.grad(new Tensor[]{(curveMMD[0]*curveMMV).sum()+curveMMD[1].sum()},"
           "new Tensor[]{curveMMA,curveMMB});")
    for label,expr,ref in (("Y","Y",y), ("DA","D[0]",da), ("DB","D[1]",db),
                           ("HA","H[0]",ha), ("HB","H[1]",hb)):
        s.check("curveMM"+label,"curveMM"+expr,ref)


def matmul_two_batch_axes(s):
    # Singleton axes on either side, prefix padding and offsets. Each gradient
    # must reduce exactly the broadcast axes of the corresponding operand.
    def data(shape, stride):
        return ((torch.arange(math.prod(shape))*stride%11-5)/8).reshape(shape)
    cases = [((2,1),(1,3),False,False), ((1,3),(2,1),True,False),
             ((2,3),(2,1),False,True), ((2,1),(2,3),True,True),
             ((3,),(2,1),False,False), ((2,3),(3,),False,True)]
    for i,dtype in enumerate((torch.float32,torch.float16,torch.bfloat16,torch.float64)):
        for j,(ba,bb,ta,tb) in enumerate(cases):
            z=f"broadMM{i}_{j}"
            shape_a=(*ba,5,3) if ta else (*ba,3,5)
            shape_b=(*bb,7,5) if tb else (*bb,5,7)
            a=s.tensor(z+"A",data((shape_a[0]+1,*shape_a[1:]),7),True,dtype)
            b=s.tensor(z+"B",data((shape_b[0]+1,*shape_b[1:]),3),True,dtype)
            x,y=a[1:],b[1:]
            left=f"{z}A.narrow(0,1,{ba[0]})"
            right=f"{z}B.narrow(0,1,{bb[0]})"
            if ta:
                x=x.transpose(-1,-2)
                left+=".transpose(-1,-2)"
            if tb:
                y=y.transpose(-1,-2)
                right+=".transpose(-1,-2)"
            out=x@y
            seed=s.tensor(z+"G",data(out.shape,5),False,dtype)
            out.backward(seed)
            expr=f"{left}.matmul(target:{right})" if j%2 else f"matmul(input:{left},target:{right})"
            s.line(f"var {z}V={expr}; {z}V.backward({z}G);")
            s.check(z+"Out",z+"V",out)
            s.check(z+"DA",z+"A.grad",a.grad)
            s.check(z+"DB",z+"B.grad",b.grad)
            s.check(z+"Left",z+"A",a)
            s.check(z+"Right",z+"B",b)
    # An FP32 load or accumulator would cancel every output to zero.
    eps=2.0**-40
    x=s.tensor("broadExactA",torch.tensor([1+eps,-1,1+3*eps,-1],dtype=torch.float64).reshape(2,1,1,2),
               False,torch.float64)
    y=s.tensor("broadExactB",torch.tensor([1,1,2,2,-4,-4],dtype=torch.float64).reshape(1,3,2,1),
               False,torch.float64)
    s.check_words("broadExact","matmul(broadExactA,broadExactB)",x@y)
    for j,(sa,sb) in enumerate([((0,1,3,5),(1,3,5,7)),((2,1,3,0),(1,3,0,7)),
                                ((2,1,0,5),(1,3,5,7)),((2,1,3,5),(1,3,5,0))]):
        z=f"emptyMM{j}"
        a=s.tensor(z+"A",data(sa,7))
        b=s.tensor(z+"B",data(sb,3))
        compare_vjp(s,z,f"matmul({z}A,{z}B)",a@b,{z+"A":a,z+"B":b})


GROUPS = (
    matmul,
    calculus,
    losses,
    training,
    row_ops,
    views,
    joins,
    products,
    attention,
    precision,
    grouped_attention,
    online_attention,
    strided_device,
    strided_attention,
    typed_numbers,
    comparison_masks,
    indexed,
    feature_norms,
    embeddings,
    gated_activations,
    arg_reductions,
    rotary,
    cache_attention,
    reverse_derivatives,
    dimension_reductions,
    extreme_values,
    cumulative_scans,
    silu_projections,
    ranking,
    order_statistics,
    expert_routing,
    central_moments,
    scatter_updates,
    mixture_of_experts,
    axis_joins,
    attention_scale,
    latent_attention,
    gaussian,
    distances,
    vector_norms,
    window_columns,
    border_padding,
    convolutions,
    convolution_layers,
    int8_projection,
    rounding_ops,
    affine_quantization,
    generator_sequences,
    decoding_samples,
    shapes_and_grids,
    random_distributions,
    initializers,
    dropout_masks,
    diagonal_ops,
    paired_rotary,
    classification,
    pooling,
    adaptive_pools,
    unpool_and_lp,
    piecewise_activations,
    activation_derivatives,
    clamp_bounds,
    activation_reduced,
    channel_norm_stats,
    channel_norm_groups,
    channel_norm_modules,
    channel_norm_reduced,
    channel_norm_higher,
    stable_unary,
    binary_probability_losses,
    regression_margin_losses,
    likelihood_losses,
    class_margins,
    ctc_sequences,
    ctc_long_targets,
    reduced_losses,
    ctc_window_edges,
    logits,
    adaptive_steps,
    schedule_steps,
    moment_steps,
    lbfgs_steps,
    interpolation,
    shuffle_and_bilinear,
    fractional_pooling,
    affine_grids,
    grid_sampling,
    embedding_bags,
    recurrent_cells,
    recurrent_layers,
    packed_sequences,
    recurrent_higher,
    device_slice_gradients,
    multihead_attention,
    transformer_layers,
    safe_attention,
    range_factories,
    broadcast_rows,
    column_reductions,
    arithmetic_updates,
    division_modes,
    tensor_powers,
    compound_pointwise,
    tracked_view_updates,
    view_update_higher,
    matmul_layouts,
    contractions,
    product_updates,
    real_math,
    real_updates,
    real_derivatives,
    movements,
    movement_layouts,
    strided_views,
    window_insertions,
    metadata_updates,
    tensor_factories,
    triangular_solve,
    cholesky_solves,
    lu_factors,
    linear_systems,
    determinants,
    qr_factors,
    qr_products,
    matrix_exponential,
    svd_factors,
    matrix_norms,
    condition_numbers,
    symmetric_spectra,
    pseudo_inverses,
    least_squares,
    ldl_factors,
    complex_views,
    complex_arithmetic,
    fourier,
    general_spectra,
    orthogonal_polynomials,
    gamma_functions,
    incomplete_gamma,
    bessel_functions,
    integer_bits,
    ieee_words,
    binary_exponents,
    log_pairs,
    sample_calculus,
    prefix_extrema,
    ordered_search,
    histograms,
    statistics_and_renorm,
    renorm_precision,
    matmul_two_batch_axes,
    matmul_broadcast_history,
    renorm_history,
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--scoped", action="store_true", help="Keep intermediate results in a device scope")
    parser.add_argument("--device", choices=("CPU", "CUDA"), help="Set the device of all input fixtures")
    parser.add_argument("--backend", action="append", choices=("native", "cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"))
    parser.add_argument("--cuda-arch", help="CUDA target for the nvidia run, e.g. sm_80")
    parser.add_argument("--group", action="append", choices=[test.__name__ for test in GROUPS],
                        help="Limit the reference to one or more test groups")
    parser.add_argument("--batch-size", type=int, default=96,
                        help="Start a fresh consumer after this many checks, keeping each group intact (0 for one project)")
    args = parser.parse_args()
    if args.cuda_arch is not None and "nvidia" not in (args.backend or []):
        parser.error("--cuda-arch requires --backend nvidia")
    if args.batch_size < 0:
        parser.error("--batch-size cannot be negative")
    torch.set_num_threads(1)
    torch.manual_seed(123)
    suites = []
    for test in GROUPS:
        if not args.group or test.__name__ in args.group:
            if not suites or (args.batch_size and len(suites[-1].names) >= args.batch_size):
                suites.append(Suite(args.device))
                if args.scoped:
                    suites[-1].line("using var testScope = NewDisposeScope();")
            test(suites[-1])
    print(f"CPU PyTorch reference {torch.__version__}", flush=True)
    for backend in args.backend or ["native", "cpu"]:
        total = values = 0
        maximum = scaled = 0.0
        peak = ""
        for index, suite in enumerate(suites):
            n, count, error, location, normalized = suite.run(args.compiler, backend, args.cuda_arch)
            scaled = max(scaled, normalized)
            total += n
            values += count
            if error > maximum:
                maximum, peak = error, location
            if len(suites) > 1:
                print(f"{backend} batch {index + 1}/{len(suites)} passed ({n} tensors)", flush=True)
        detail = f" at {peak}" if peak else ""
        print(f"{backend}: {total} tensors, {values} values, max absolute error {maximum:.3g}{detail}, "
              f"max abs(error)/max(1,abs(ref)) {scaled:.3g}")


if __name__ == "__main__":
    main()
