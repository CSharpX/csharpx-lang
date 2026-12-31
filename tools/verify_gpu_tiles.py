"""Compare all 33 TorchTiles cases to independent PyTorch formulas.

The project itself uses only CSharpX. This optional oracle checks every
output element. Use verify_gpu_dispatch.py for a separate launch trace.
"""
import argparse
from pathlib import Path
import subprocess

import numpy as np
import torch
import torch.nn.functional as F


ROOT = Path(__file__).resolve().parents[1]
PROJECT = ROOT / "examples" / "TorchTiles"
TARGETS = ("nvidia", "ascend", "ascend-a2", "ascend-a3")
DTYPES = {torch.int8: 1, torch.int64: 4, torch.float16: 5, torch.float32: 6, torch.bool: 11}


def sample(seed, rows, cols, divisor=4096):
    rng = torch.Generator().manual_seed(seed)
    return torch.randint(-4096,4096,(rows,cols),generator=rng,dtype=torch.float32) / divisor


def rotate(x, offset=0):
    # Compute frequencies in float64 before constructing the shared f32 tables.
    d = x.size(-1)
    j = torch.arange(0,d,2,dtype=torch.float64)
    phase = torch.arange(offset,offset+x.size(-2))[:,None] * 10000**(-j/d)
    c,s = phase.cos().float(),phase.sin().float()
    a,b = x[...,::2],x[...,1::2]
    return torch.stack((a*c-b*s,a*s+b*c),-1).flatten(-2)


def route(scores):
    values,ids = torch.sort(scores,dim=-1,descending=True,stable=True)
    return values[:,:8].softmax(-1),ids[:,:8]


def pack(weights):
    step = weights.abs().amax(1,True)/127
    return torch.round(weights/step).clamp(-127,127).to(torch.int8),step


def reference():
    x = sample(1,1,4096,1024)
    yield 1,"quick_gelu",x*torch.sigmoid(x*1.702)
    yield 2,"softmax",sample(2,1,1024).softmax(-1)
    yield 3,"layer_norm",F.layer_norm(sample(3,1,768),(768,))
    yield 4,"rms_norm",F.rms_norm(sample(4,1,4096),(4096,),sample(104,1,4096).flatten(),eps=1e-5)
    yield 5,"matmul",sample(5,32,32) @ sample(105,32,32)
    yield 6,"attention",F.scaled_dot_product_attention(sample(6,64,128),sample(106,64,128),sample(206,64,128))
    x,codes = sample(7,32,64),sample(107,32,64)
    yield 7,"vq_dot",-2*(x @ codes.t())
    distances = (x[:,None,:]-codes[None,:,:]).square().sum(-1)
    yield 7,"vq_distance",distances
    yield 7,"nearest",distances.argmin(-1)
    yield 8,"conv1d",sample(8,32,64) @ sample(108,64,64)
    yield 9,"silu",F.silu(sample(9,1,4096,1024))
    row = sample(10,1,128)
    yield 10,"rope",rotate(row)
    yield 10,"rope_position_7",rotate(row,7)
    yield 11,"causal_mask",sample(11,64,64).masked_fill(torch.ones(64,64,dtype=torch.bool).triu(1),-torch.inf)
    ids = torch.arange(32)*997
    ids[-1] = 31999
    yield 12,"embedding",F.embedding(ids,sample(12,32000,128))
    yield 13,"cross_entropy",F.cross_entropy(sample(13,32,32000),ids,reduction="none")[:,None]
    yield 14,"transpose",sample(14,32,64).t()
    yield 15,"rms_affine",F.rms_norm(sample(15,1,4096),(4096,),sample(115,1,4096).flatten(),eps=1e-6)
    weights,ids = route(sample(16,32,256))
    yield 16,"topk_softmax",weights
    yield 16,"indices",ids
    ids = (torch.arange(32)*37+3)%256
    x = sample(17,32,128)
    packed = torch.zeros(256,128).index_copy(0,ids,x)
    yield 17,"scatter",packed
    yield 17,"gather",packed[ids]
    half = sample(18,1,1024).half()
    yield 18,"cast_half",half
    yield 18,"cast_float",half.float()
    hidden = sample(19,32,128)
    latent = hidden @ sample(119,128,64,32768)
    yield 19,"mla_compress_q",latent
    q = F.rms_norm(latent,(64,),eps=1e-6) @ sample(20,64,40,32768)
    qc,qr = q[:,:32],rotate(q[:,32:])
    yield 20,"mla_query_content",qc
    yield 20,"mla_query_rotary",qr
    key = hidden @ sample(21,128,40,32768)
    kc,kr = F.rms_norm(key[:,:32],(32,),eps=1e-6),rotate(key[:,32:])
    yield 21,"mla_key_content",kc
    yield 21,"mla_key_rotary",kr
    scores = (qc @ kc.t() + qr @ kr.t()).masked_fill(torch.ones(32,32,dtype=torch.bool).triu(1),-torch.inf)
    v = sample(22,32,32)
    yield 22,"mla_attention",(scores / (32**.5)).softmax(-1) @ v
    yield 22,"mla_rounded_scale",(scores/5.657).softmax(-1) @ v
    x = sample(23,32,64)
    weights,ids = route(x @ sample(123,64,32,16384))
    yield 23,"moe_gate",weights
    yield 23,"experts",ids
    gates = F.silu(x @ sample(24,64,128,32768))
    yield 24,"moe_expert_ffn",(gates * (x @ sample(124,64,128,32768))) @ sample(224,128,64,32768)
    order = ids.flatten().argsort(stable=True)
    packed = x[order//8]
    restore = order.argsort().view(32,8)
    offsets = torch.cat([torch.zeros(1,dtype=torch.int64),ids.flatten().bincount(minlength=32).cumsum(0)])
    yield 25,"moe_token_permute",packed
    yield 25,"restore",restore
    yield 25,"offsets",offsets
    yield 25,"moe_token_unpermute",(packed[restore]*weights[:,:,None]).sum(1)
    yield 26,"online_attention",F.scaled_dot_product_attention(sample(26,32,64),sample(126,32,64),sample(226,32,64))
    yield 27,"rms_batch",F.rms_norm(sample(27,32,128),(128,),eps=1e-6)
    codes,scales = pack(sample(28,32,128))
    yield 28,"int8",codes
    yield 28,"scales",scales
    codes,scales = pack(sample(129,32,64))
    yield 29,"dequant_linear",F.linear(sample(29,32,64),codes.float()*scales)
    scores = sample(30,8,256,1024)
    yield 30,"greedy",scores.argmax(-1,keepdim=True)
    values,ids = scores.sort(stable=True,descending=True)
    cdf = (values/.7).softmax(-1).cumsum(-1)
    last = (cdf < .9).sum(-1,keepdim=True)
    target = cdf.gather(-1,last)*torch.rand((8,1),generator=torch.Generator().manual_seed(42))
    yield 31,"nucleus",ids.gather(-1,(cdf <= target).sum(-1,keepdim=True).minimum(last))
    teacher = sample(32,4,256)
    teacher[0,7],teacher[2,3] = 10,9
    draft = torch.tensor([[7],[2],[4],[255]])
    probs = teacher.softmax(-1).gather(1,draft)
    accepted = probs >= .5
    yield 32,"speculative_decode",torch.where(accepted,draft,teacher.argmax(-1,keepdim=True))
    yield 32,"accept_probability",probs
    yield 32,"accepted",accepted
    projection = sample(133,4*64,256,32768).view(4,64,256)
    yield 33,"mtp_draft_head",torch.einsum("id,hdv->hv",sample(33,1,64),projection)


def compare(compiler, backend, cases):
    cmd = ["run",PROJECT] if backend == "native" else ["gpu","run",PROJECT,"--backend",backend]
    raw = subprocess.check_output([compiler,*cmd,"--release","--","--trace"],text=True,timeout=600)
    lines = iter(raw.splitlines())
    total = 0
    max_error = (0.,"")
    for case,name,tensor in cases:
        shape = "x".join(map(str,tensor.shape))
        header = f"{case}|{name}|{DTYPES[tensor.dtype]}|{shape}"
        line = next(lines,None)
        if line != header:
            raise SystemExit(f"{backend} expected {header}, got {line}")
        expected = tensor.flatten().double().numpy()
        actual = np.fromiter(lines,dtype=np.float64,count=expected.size)
        if tensor.is_floating_point():
            matches = np.isclose(actual,expected,rtol=2e-5,atol=5e-6)
            finite = np.isfinite(expected)
            err = np.abs(actual[finite]-expected[finite])
            max_error = max(max_error,(err.max(initial=0.),name))
        else:
            matches = actual == expected
        if not np.all(matches):
            i = np.flatnonzero(~matches)[0]
            raise SystemExit(f"{backend} #{case} {name}[{i}] expected {expected[i]}, got {actual[i]}")
        total += expected.size
    if next(lines,None) is not None:
        raise SystemExit(f"{backend} unexpected extra output")
    print(f"{backend}: 33 cases, {len(cases)} tensors, {total} values, max absolute error "
          f"{max_error[0]:.3g} at {max_error[1]}",flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler",type=Path)
    parser.add_argument("--backend",choices=("native","cpu",*TARGETS),action="append")
    args = parser.parse_args()
    torch.set_num_threads(1)
    cases = list(reference())
    if {i for i,_,_ in cases} != set(range(1,34)):
        raise SystemExit("Expected all 33 tile-rs examples")
    print(f"CPU PyTorch reference {torch.__version__}",flush=True)
    for backend in args.backend or ("native","cpu"):
        compare(args.compiler.resolve(),backend,cases)


if __name__ == "__main__":
    main()
