"""Run the same synthetic single-layer decoder against an independent PyTorch model."""
import argparse
from pathlib import Path
import subprocess

import numpy as np
import torch
import torch.nn.functional as F

ROOT = Path(__file__).resolve().parents[1]


def weight(rows, cols, seed):
    # Integer fixture, no dependence on a specific torch RNG implementation.
    scale = np.float32(1 / 32768) / np.sqrt(np.float32(cols))
    data = np.empty(rows * cols, np.float32)
    for off in range(0, data.size, 1 << 20):
        stop = min(off + (1 << 20), data.size)
        u = np.arange(off, stop, dtype=np.uint32)
        u = u * np.uint32(2654435761) + np.uint32((seed * 2246822519) & 0xffffffff)
        u = (u ^ (u >> 16)) * np.uint32(3266489917)
        data[off:stop] = ((u ^ (u >> 13)) & 65535).astype(np.float32) - 32768
    data *= scale
    return torch.from_numpy(data.reshape(rows, cols))


def reference(wide):
    width, hidden, ffn = (128, 1536, 8960) if wide else (8, 96, 224)
    kv = 2 * width
    projection = hidden + 2 * kv
    table = weight(257, hidden, 1)
    qkv = weight(projection, hidden, 2)
    bias = weight(1, projection, 3).flatten()
    out = weight(hidden, hidden, 4)
    gu = weight(2 * ffn, hidden, 5)
    down = weight(hidden, ffn, 6)
    head = weight(257, hidden, 7)
    frequency = 10000. ** (-torch.arange(0, width, 2, dtype=torch.float64) / width)
    tokens = torch.tensor([13])
    keys, values, trace = [], [], []
    for step in range(4):
        def rotate(v):
            a, b = v.chunk(2, -1)
            angle = step * frequency
            c, s = angle.cos().float(), angle.sin().float()
            return torch.cat([a*c-b*s, b*c+a*s], -1)

        x = F.embedding(tokens, table)
        projected = F.linear(F.rms_norm(x, [hidden], eps=1e-6), qkv, bias)
        q, k, v = projected.split([hidden, kv, kv], dim=-1)
        keys.append(rotate(k.view(1, 2, 1, width)))
        values.append(v.view(1, 2, 1, width))
        context = F.scaled_dot_product_attention(
            rotate(q.view(1, 12, 1, width)), torch.cat(keys, -2), torch.cat(values, -2), enable_gqa=True)
        skip = x + F.linear(context.view(1, hidden), out)
        gate, up = F.linear(F.rms_norm(skip, [hidden], eps=1e-6), gu).chunk(2, -1)
        final = skip + F.linear(F.silu(gate)*up, down)
        scores = F.linear(F.rms_norm(final, [hidden], eps=1e-6), head)
        tokens = scores.argmax(-1)
        trace.append((tokens.item(), scores.flatten()))
    return trace


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", action="append", choices=("native", "cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"))
    parser.add_argument("--wide", action="store_true")
    args = parser.parse_args()
    torch.set_num_threads(1)
    trace = reference(args.wide)
    print("PyTorch", torch.__version__, "tokens", [t for t, _ in trace], flush=True)
    for backend in args.backend or ["native", "cpu"]:
        project = ROOT / "examples/TorchTransformer"
        cmd = ["run", project] if backend == "native" else ["gpu", "run", project, "--backend", backend]
        cmd.extend(["--release", "--", "--trace"])
        if args.wide:
            cmd.append("--wide")
        raw = subprocess.check_output([args.compiler, *cmd], text=True, timeout=600).splitlines()
        if len(raw) != len(trace)*258:
            raise SystemExit(f"{backend} returned {len(raw)} outputs")
        worst = 0.
        for i, (token, scores) in enumerate(trace):
            start = i * 258
            predicted = int(raw[start])
            if predicted != token:
                raise SystemExit(f"{backend} step {i} expected {token}, got {predicted}")
            actual = torch.tensor([float(v) for v in raw[start+1:start+258]])
            torch.testing.assert_close(actual, scores, rtol=3e-5, atol=1e-5)
            worst = max(worst, float((actual - scores).abs().max()))
        print(f"{backend} passed 4 tokens, 1028 logits, max absolute error {worst:.3g}", flush=True)


if __name__ == "__main__":
    main()
