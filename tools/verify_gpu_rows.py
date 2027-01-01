"""Execute emitted row and matrix bodies against CPU models of SIMT and Ascend C.

This deliberately bypasses the vendor headers, launch syntax and driver ABI.
It can detect faulty indexing, missed chunks and reductions in generated code.
Use the vendor toolchain and on-device tests for actual device validation.
"""
import argparse
import ctypes
import re
from pathlib import Path
import subprocess
import tempfile

from verify_gpu_mlir import (
    ACTIVATIONS, CHANNELS, MOMENTS, NORM_ARGS, OPTIMIZERS, ROOT, tile_arity, verify_activations, verify_attention,
    verify_batch_matrices, verify_casts, verify_channels, verify_distance, verify_indices, verify_log_reductions, verify_matrices,
    MATRIX_LAYOUTS, verify_mla, verify_moments, verify_movement, verify_norms,
    RECURRENT, verify_recurrent, verify_grouped, verify_row_blend, verify_columns, verify_optimizer, verify_projection, verify_quantized, verify_rotary, verify_rows, verify_training_updates,
)

SIMT = """
#include <cassert>
#include <math.h>
#include "runtime/gpu/cpu.hpp"
#define CSXX_FP_INLINE inline
#include "runtime/gpu/reduced.hpp"
template <class T>
struct CheckedInput {
    const T* input;
    int64_t count;
    std::atomic<int64_t>* loads;
    T operator[](int64_t i) const {
        assert(i >= 0 && i < count);
        loads->fetch_add(1, std::memory_order_relaxed);
        return input[i];
    }
};
using CheckedRow = CheckedInput<float>;
#define __global__
#define __shared__ static
#define __ubuf__ static
#include "tests/gpu/mma_model.hpp"
#define asc_syncthreads __syncthreads
#define asc_shfl(value, src, width) __shfl_sync(0xffffffffu, (value), (src), (width))
"""
VECTOR = '#include "tests/gpu/ascend_vector.hpp"\n'
VECTOR += '#define CSXX_FP_INLINE inline\n#include "runtime/gpu/reduced.hpp"\n'
VECTOR += 'extern "C" uint64_t dma_calls() { return AscendC::dma_calls; }\n'


def emulate_mma(body, name):
    # Replace just the warp instruction. Retain generated loads, packing,
    # both CTA barriers, grid stride, guards, rounding and scatter code.
    kind = "f16" if name.endswith("Half") else "bf16"
    assert f"mma.sync.aligned.m16n8k16.row.col.f32.{kind}.{kind}.f32" in body
    def replace(match):
        regs = re.findall(r'"(?:\+f|r)"\((\w+)\)', match.group())
        assert len(regs) == 10
        assert "{%0,%1,%2,%3}, {%4,%5,%6,%7}, {%8,%9}, {%0,%1,%2,%3}" in match.group()
        return f"mma_model<{'true' if kind == 'bf16' else 'false'}>({', '.join(regs)});"

    body, count = re.subn(r'asm volatile\("mma\.sync\..*?\)\);', replace, body, flags=re.DOTALL)
    assert count == 1
    return "#define __CUDA_ARCH__ 800\n" + body.replace("gpu_" + name, "gpu_Mma" + name) + "\n#undef __CUDA_ARCH__"


def attention_model(text, vector, strided=False):
    name = "AttentionStrided" if strided else "Attention"
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    end = text.index("\n}\n", start) + 3
    body = text[start:end]
    if not vector:
        for param in ("q", "k", "v"):
            body = body.replace(f"float* {param},", f"CheckedRow {param},", 1)
    wrapper = """
extern "C" void Attention(float* q, float* k, float* v, float* y, int heads, int groups,
                          int rows, int keys, int depth, int width, int causal, float scale) {
    int64_t reads = int64_t(heads) * rows * depth;
    const int jobs = rows == 1 && !causal && keys >= 128 ? (heads/groups) * ((groups+1)/2) : heads;
    for (int i = 0; i < rows; ++i)
        reads += int64_t(jobs) * (causal == 2 ? keys - rows + i + 1 : causal && i < keys ? i+1 : keys) * (depth + width);
"""
    if vector:
        wrapper += """
    AscendC::read_bytes = 0;
    AscendC::blocks = 3;
    for (AscendC::block = 0; AscendC::block < AscendC::blocks; ++AscendC::block)
        gpu_Attention(q,k,v,y,heads,groups,rows,keys,depth,width,causal,scale);
    assert(AscendC::read_bytes == uint64_t(reads) * 4);
"""
    else:
        wrapper += """
    std::atomic<int64_t> count{0};
    CheckedRow Q{q, int64_t(heads)*rows*depth, &count};
    CheckedRow K{k, int64_t(heads/groups)*keys*depth, &count};
    CheckedRow V{v, int64_t(heads/groups)*keys*width, &count};
    int status = gpu_launch(dim3(1), dim3(128), true, [=] {
        gpu_Attention(Q,K,V,y,heads,groups,rows,keys,depth,width,causal,scale);
    });
    assert(!status && count.load() == reads);
"""
    if strided:
        fields = ["kvHeads"] + [p + field for p in "qkv" for field in ("Offset", "Batch", "Head", "Row", "Capacity")]
        wrapper = wrapper.replace("Attention(", "AttentionStrided(")
        wrapper = wrapper.replace("float scale)", "float scale, int " + ", int ".join(fields) + ")")
        wrapper = wrapper.replace(",scale);", ",scale," + ",".join(fields) + ");")
        for p, size in zip("qkv", ("int64_t(heads)*rows*depth", "int64_t(heads/groups)*keys*depth",
                                   "int64_t(heads/groups)*keys*width")):
            wrapper = wrapper.replace(size, p + "Capacity")
    return body + wrapper + "}\n"


def channel_model(text, vector, name):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    end = text.index("\n}\n", start) + 3
    body = text[start:end]
    params = ", ".join(f"float* b{i}" for i in range(6))
    args = ", ".join(f"b{i}" for i in range(6))
    call = f"gpu_{name}({args}, n, c, s, g, flags, eps);"
    wrapper = f'extern "C" void {name}({params}, int n, int c, int s, int g, int flags, float eps) {{\n'
    if vector:
        wrapper += f"""    AscendC::blocks = 2;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        {call}
"""
    else:
        rows = "c" if name == "ChannelParamGrad" else "(g ? n * g : c)"
        launcher = text.index('extern "C" int gpu_launch_' + name, end)
        decl = text.index("const int lanes = ", launcher)
        lanes = text[decl:text.index(";", decl)+1]
        wrapper += f"""    const int width = n*c*s / {rows};
    {lanes}
    int status = gpu_launch(dim3(1), dim3(lanes), true, [=] {{ {call} }});
    assert(status == 0);
"""
    return body + "\n" + wrapper + "}\n"


def norm_model(text, vector, name, buffers):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    end = text.index("\n}\n", start) + 3
    body = text[start:end]
    control = "int correction" if name in MOMENTS else "float eps"
    params = ", ".join("float* " + b for b in buffers) + ", int rows, int width, " + control
    args = ", ".join(buffers) + ", rows, width, " + control.split()[1]
    call = f"gpu_{name}({args});"
    header = f'extern "C" void {name}({params}) {{'
    long_scans = 3 if name.startswith("Layer") else 2
    if vector:
        extra = len(set(buffers) & {"residual", "weight", "bias"})
        wrapper = f"""{header}
    AscendC::read_bytes = 0;
    AscendC::blocks = 2;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        {call}
    assert(AscendC::read_bytes == uint64_t(rows) * width * 4 * ({extra} + (width <= 2048 ? 1 : {long_scans})));
}}"""
    else:
        launcher = text.index('extern "C" int gpu_launch_' + name, end)
        decl = text.index("const int lanes = ", launcher)
        lanes = text[decl:text.index(";", decl)+1]
        body = body.replace("float* x,", "CheckedRow x,", 1)
        call = call.replace("(x,", "(data,", 1)
        scans = "1" if "residual" in buffers else f"(width <= 2048 ? 1 : {long_scans})"
        wrapper = f"""{header}
    {lanes}
    std::atomic<int64_t> reads{{0}};
    CheckedRow data{{x, int64_t(rows)*width, &reads}};
    int status = gpu_launch(dim3(1), dim3(lanes), true, [=] {{ {call} }});
    assert(status == 0);
    assert(reads.load() == int64_t(rows) * width * {scans});
}}"""
    return body + "\n" + wrapper


def projection_model(text, vector):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_SiluProjection(")
    body = text[start:text.index("\n}\n", start) + 3]
    wrapper = ('extern "C" void SiluProjection(float* x, float* gate, float* up, float* y, '
               'int rows, int k, int n) {\n    if (!rows || !n) return;')
    if vector:
        wrapper += """
    const int groups = (n + 7) / 8;
    AscendC::read_bytes = 0;
    AscendC::blocks = rows * groups < 3 ? rows * groups : 3;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_SiluProjection(x, gate, up, y, rows, k, n);
    assert(AscendC::read_bytes == uint64_t(rows) * k * (groups + 2 * n) * 4);
}"""
    else:
        body = body.replace("float* x, float* gate, float* up,", "CheckedRow x, CheckedRow gate, CheckedRow up,")
        wrapper += """
    std::atomic<int64_t> input{0}, weights{0};
    CheckedRow data{x, int64_t(rows)*k, &input};
    CheckedRow g{gate, int64_t(n)*k, &weights};
    CheckedRow u{up, int64_t(n)*k, &weights};
    int status = gpu_launch(dim3(1), dim3(128), true, [=] {
        gpu_SiluProjection(data, g, u, y, rows, k, n);
    });
    assert(status == 0 && input.load() == int64_t(rows)*n*k);
    assert(weights.load() == 2*int64_t(rows)*n*k);
}"""
    return body + "\n" + wrapper


def rotary_model(text, vector, name):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    end = text.index("\n}\n", start) + 3
    body = text[start:end]
    wrapper = 'extern "C" void Rotary(float* x, float* cs, float* sn, float* y, int rows, int seq, int width) {'
    if vector:
        wrapper += """
    AscendC::read_bytes = 0;
    AscendC::blocks = rows < 8 ? rows : 8;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_Rotary(x, cs, sn, y, rows, seq, width);
    assert(AscendC::read_bytes == int64_t(rows) * width * 8);
}"""
    else:
        body = body.replace("float* x, float* cs, float* sn,", "CheckedRow x, CheckedRow cs, CheckedRow sn,")
        wrapper += """
    std::atomic<int64_t> loads{0};
    CheckedRow data{x, int64_t(rows) * width, &loads};
    CheckedRow cosine{cs, seq * width / 2, &loads};
    CheckedRow sine{sn, seq * width / 2, &loads};
    int status = gpu_launch(dim3(2), dim3(256), false, [=] {
        gpu_Rotary(data, cosine, sine, y, rows, seq, width);
    });
    assert(status == 0 && loads.load() == int64_t(rows) * width * 2);
}"""
    return body + "\n" + wrapper.replace("Rotary", name)


def activation_model(text, vector, name):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    body = text[start:text.index("\n}\n", start)+3]
    arity = tile_arity(name)
    scalars = [f"p{i}" for i in range(len(ACTIVATIONS[name][0]))]
    args = ["x", "g", "w"][:arity] + ["y"]
    params = [f"float* {v}" for v in args] + [f"float {v}" for v in scalars] + ["int n"]
    call = ",".join(args + scalars + ["n"])
    wrapper = f'extern "C" void {name}({", ".join(params)}) {{\n'
    if vector:
        sizes = [int(v) for v in re.findall(r'InitBuffer\(\w+, (\d+)\)', body)]
        assert 0 < sum(sizes) <= 65536 and all(v % 32 == 0 for v in sizes)
        assert len(sizes) == 1 + ("mathTmp" in body) + ("maskTmp" in body)
        wrapper += f"""
    AscendC::read_bytes = 0;
    AscendC::blocks = 8;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_{name}({call});
    assert(AscendC::read_bytes == uint64_t(n)*{4*arity});
}}"""
    else:
        wrapper += "    std::atomic<int64_t> loads{0};\n"
        for i, key in enumerate(args[:-1]):
            body = body.replace(f"float* v{i},", f"CheckedRow v{i},")
            wrapper += f"    CheckedRow input{i}{{{key}, n, &loads}};\n"
            args[i] = f"input{i}"
        call = ",".join(args + scalars + ["n"])
        wrapper += f"""
    int status = gpu_launch(dim3(2), dim3(32), false, [=] {{ gpu_{name}({call}); }});
    assert(status == 0 && loads.load() == int64_t(n)*{arity});
}}"""
    return body + "\n" + wrapper


def quantized_model(text, vector, pack):
    name = "QuantizeWeights" if pack else "DequantLinear"
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    body = text[start:text.index("\n}\n", start)+3]
    params = "float* x, int8_t* q, float* scale, " + ("int m, int k" if pack else "float* y, int m, int k, int n")
    args = "x,q,scale,m,k" if pack else "x,q,scale,y,m,k,n"
    wrapper = f'extern "C" void {name}({params}) {{\n'
    wrapper += '    if (!m) return;\n' if pack else '    if (!m || !n) return;\n'
    if vector:
        expected = 'm*k*4*(k>1024 ? 2 : 1)' if pack else 'm*n*k*4 + ((m+3)/4)*n*(k+4)'
        assert re.search(r"InitBuffer\(tmp, (5152|15392)\)", body)
        wrapper += f"""
    AscendC::read_bytes = 0;
    AscendC::blocks = 3;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_{name}({args});
    assert(AscendC::read_bytes == uint64_t({expected}));
}}"""
    else:
        body = body.replace("float* x,", "CheckedRow x,")
        wrapper += """
    std::atomic<int64_t> inputs{0};
    CheckedRow a{x, m*k, &inputs};
"""
        if not pack:
            body = body.replace("int8_t* q,", "CheckedInput<int8_t> q,")
            wrapper += """
    std::atomic<int64_t> weights{0};
    CheckedInput<int8_t> b{q, n*k, &weights};
"""
        args = "a,q,scale,m,k" if pack else "a,b,scale,y,m,k,n"
        checks = "inputs.load() == m*k*2" if pack else "inputs.load() == m*n*k && weights.load() == ((m+3)/4)*n*k"
        wrapper += f"""
    int status = gpu_launch(dim3(1), dim3(128), true, [=] {{ gpu_{name}({args}); }});
    assert(status == 0 && {checks});
}}"""
    return body + "\n" + wrapper


def distance_model(text, vector, name):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    body = text[start:text.index("\n}\n", start)+3]
    direct = name == "L2Distance"
    wrapper = f'extern "C" void {name}(float* x, float* y, float* z, int b, int m, int n, int k) {{\n'
    wrapper += '    if (!b || !m || !n) return;\n'
    if vector:
        reads = "2*b*m*n*k" if direct else "b*m*(2*n+1)"
        wrapper += f"""
    AscendC::read_bytes = 0;
    AscendC::blocks = 2;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_{name}(x,y,z,b,m,n,k);
    assert(AscendC::read_bytes == uint64_t({reads}) * 4);
}}"""
    else:
        body = body.replace("float* x, float* y,", "CheckedRow x, CheckedRow y,")
        width = "k" if direct else "1"
        wrapper += f"""
    std::atomic<int64_t> loads{{0}};
    CheckedRow a{{x, b*m*{width}, &loads}}, d{{y, b*n*{width}, &loads}};
    int status = gpu_launch(dim3(1), dim3(128), {'true' if direct else 'false'}, [=] {{
        gpu_{name}(a,d,z,b,m,n,k);
    }});
    assert(status == 0 && loads.load() == 2*b*m*n*{width});
}}"""
    return body + "\n" + wrapper


def mla_model(text, vector, name):
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    end = text.index("\n}\n", start) + 3
    body = text[start:end]
    wrapper = """
extern "C" void MlaPrepare(float* x, float* cs, float* sn, float* y, int rows,
                           int seq, int width, int content, int normalize, float eps) {
    const int64_t reads = int64_t(rows) * (content + 2 * width);
"""
    if vector:
        wrapper += """
    AscendC::read_bytes = 0;
    AscendC::blocks = rows < 8 ? rows : 8;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_MlaPrepare(x, cs, sn, y, rows, seq, width, content, normalize, eps);
    assert(AscendC::read_bytes == reads * 4);
}"""
    else:
        body = body.replace("float* x, float* cs, float* sn,", "CheckedRow x, CheckedRow cs, CheckedRow sn,")
        wrapper += """
    std::atomic<int64_t> loads{0};
    CheckedRow data{x, int64_t(rows) * (width+content), &loads};
    CheckedRow cosine{cs, seq * width / 2, &loads};
    CheckedRow sine{sn, seq * width / 2, &loads};
    int status = gpu_launch(dim3(1), dim3(64), true, [=] {
        gpu_MlaPrepare(data, cosine, sine, y, rows, seq, width, content, normalize, eps);
    });
    assert(status == 0 && loads.load() == reads);
}"""
    return body + "\n" + wrapper.replace("MlaPrepare", name)


def flat_model(text, vector, name):
    """Preserve the generated ABI guards and replace just the vendor launch."""
    prefix = "__global__ __vector__" if vector else "__global__"
    start = text.index(f"{prefix} void gpu_{name}(")
    launch = text.index(f'extern "C" int gpu_launch_{name}(', start)
    code = text[start:launch]
    wrapper = text[launch:text.index("\n}\n", launch)+3]
    match = re.search(r"    gpu_\w+<<<.*>>>\((.*)\);", wrapper)
    args = match.group(1)
    wrapper = wrapper[:match.start()].replace("gpu_launch_"+name, name).replace(", void* stream)", ")")
    if vector:
        wrapper += f"""
    AscendC::dma_calls = 0;
    AscendC::blocks = 2;
    for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)
        gpu_{name}({args});
    return 0;
}}"""
    else:
        wrapper += f"""
    return gpu_launch(dim3(1), dim3(32), false, [=] {{ gpu_{name}({args}); }});
}}"""
    return code + wrapper


def batch_model(text, name, mma):
    start = text.index(f"__global__ void gpu_{name}(")
    launch = text.index(f'extern "C" int gpu_launch_{name}(',start)
    body = text[start:launch]
    wrapper = text[launch:text.index("\n}\n",launch)+3]
    wrapper = wrapper[:wrapper.index("    const int tiles")].replace("gpu_launch_"+name,name).replace(", void* stream)",")")
    # Cap grid Y at one to force reuse of the same physical worker across
    # batches. The matvec path must continue rather than return after row 0.
    axes = ("leftOuter,leftInner,rightOuter,rightInner" if name.startswith("Broadcast")
            else "leftBatches,rightBatches")
    wrapper += f"""
    return gpu_launch(dim3(1, 1), dim3(16, 16), true, [=] {{
        gpu_{name}(a,b,c,m,k,n,{axes});
    }});
}}"""
    if mma:
        return emulate_mma(body,name) + "\n" + wrapper.replace(name,"Mma"+name)
    return body + "\n" + wrapper


def model(compiler, clang, temp, backend):
    text = subprocess.check_output([
        compiler, "gpu", "emit", ROOT / "examples" / "TorchMatmul", "--backend", backend,
    ], text=True)
    vector = backend == "ascend-a2"
    parts = [VECTOR if vector else SIMT, projection_model(text, vector)]
    adam = subprocess.check_output([
        compiler, "gpu", "emit", ROOT / "examples" / "GpuOptimizer", "--backend", backend,
    ], text=True)
    parts.append(flat_model(adam, vector, "AdamStep"))
    grouped = subprocess.check_output([
        compiler, "gpu", "emit", ROOT / "examples" / "GpuGroupedTiles", "--backend", backend,
    ], text=True)
    parts.append(flat_model(grouped, vector, "GroupMix"))
    parts.append(flat_model(grouped, vector, "RowBlend"))
    parts.extend(flat_model(text,vector,name) for name in ("ColumnSum","ColumnMean"))
    parts.extend(flat_model(text, vector, name) for name in (*OPTIMIZERS, *RECURRENT))
    for name in ("PackHalf", "PackBFloat", "UnpackHalf", "UnpackBFloat", "UnpackInt8"):
        parts.append(flat_model(text, vector, name))
    for bits in (8,16,32,64):
        for op in ("Triangle", "Index", "Write", "Token"):
            if op != "Token" or bits != 8:
                parts.append(flat_model(text, vector, f"{op}{bits}"))
    for suffix in ("", "Interleaved"):
        parts.append(rotary_model(text, vector, "Rotary"+suffix))
        parts.append(mla_model(text, vector, "MlaPrepare"+suffix))
    parts.extend(quantized_model(text, vector, pack) for pack in (True,False))
    parts.extend(distance_model(text, vector, name) for name in ("L2Distance","L2Finish"))
    parts.extend(activation_model(text, vector, name) for name in ACTIVATIONS)
    parts.extend(channel_model(text, vector, name) for name in CHANNELS)
    for name, buffers in NORM_ARGS.items():
        parts.append(norm_model(text, vector, name, buffers))
    for name in MOMENTS:
        parts.append(norm_model(text, vector, name, ("x", "stat", "avg")))
    parts.append(attention_model(text, vector))
    parts.append(attention_model(text, vector, strided=True))
    for name in ("RowSum", "RowSumSquares", "RowMean", "RowProd", "RowSoftmax", "RowSafeSoftmax", "RowLogSoftmax", "RowArgMax", "RowArgMin",
                 "RowMax", "RowMin", "RowMaxWithIndex", "RowMinWithIndex", "RowLogSumExp", "RowCrossEntropy"):
        prefix = "__global__ __vector__" if vector else "__global__"
        start = text.index(f"{prefix} void gpu_{name}(")
        end = text.index("\n}\n", start) + 3
        body = text[start:end]
        if not vector:
            body = body.replace("float* v0,", "CheckedRow v0,", 1)
        parts.append(body)
        pair = name.endswith("WithIndex")
        result_type = "int64_t" if name.startswith("RowArg") or pair else "float"
        extra = ", float* values" if pair else ""
        tail = ", values" if pair else ""
        ce = name == "RowCrossEntropy"
        if ce:
            extra,tail = ", int32_t* targets",", targets"
        parts.append(f'extern "C" void {name}(float* x, {result_type}* y, int rows, int cols{extra}) {{')
        if vector:
            parts.append("  AscendC::read_bytes = 0;")
            parts.append("  AscendC::blocks = rows < 8 ? rows : 8;")
            parts.append("  for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)")
            parts.append(f"    gpu_{name}(x, y, rows, cols{tail});")
            scans = "(cols <= 1024 ? 1 : 2)" if "Softmax" in name else "1"
            parts.append(f"  assert(AscendC::read_bytes == uint64_t(rows) * (cols * {scans} + {int(ce)}) * 4);")
        else:
            # Force one block to process multiple rows and reuse shared memory.
            launcher = text.index("extern \"C\" int gpu_launch_" + name, end)
            decl = text.index("const int lanes = ", launcher)
            parts.append("  int v3 = cols; " + text[decl:text.index(";", decl) + 1])
            parts.append("  assert(lanes >= 32 && lanes <= 256 && (lanes & (lanes-1)) == 0);")
            parts.append("  assert(lanes == 256 || lanes >= cols);")
            parts.append("  assert(lanes == 32 || cols > lanes / 2);")
            parts.append("  std::atomic<int64_t> reads{0}; CheckedRow data{x, int64_t(rows) * cols, &reads};")
            parts.append("  int status = gpu_launch(dim3(1), dim3(lanes), true, [=] {")
            parts.append(f"    gpu_{name}(data, y, rows, cols{tail});")
            parts.append("  }); assert(status == 0);")
            scans = "(cols <= lanes ? 1 : 2)" if "Softmax" in name else "1"
            if ce:
                parts.append("  int extra = 0; for (int i=0; i<rows; ++i) extra += targets[i]>=0 && targets[i]<cols;")
                parts.append("  assert(reads.load() == int64_t(rows) * cols + extra);")
            else:
                parts.append(f"  assert(reads.load() == int64_t(rows) * cols * {scans});")
        parts.append("}")
    if not vector:
        # Run a single block even for multi-tile outputs to exercise the
        # barrier at the end of every contraction, including the last chunk.
        variants = (("Matmul" + layout + suffix, scalar, right_t)
                    for layout, _, right_t in MATRIX_LAYOUTS
                    for suffix, scalar in (("", "float"), ("Half", "uint16_t"), ("BFloat", "uint16_t")))
        for name, scalar, right_t in variants:
            for prefix in ("Batch", "Broadcast"):
                parts.append(batch_model(text, prefix+name, False))
                if backend == "nvidia" and scalar == "uint16_t":
                    parts.append(batch_model(text, prefix+name, True))
            start = text.index(f"__global__ void gpu_{name}(")
            end = text.index("\n}\n", start) + 3
            checked = f"CheckedInput<{scalar}>"
            body = text[start:end].replace(f"{scalar}* a, {scalar}* b,",
                                           f"{checked} a, {checked} b,", 1)
            parts.append(body)
            wrapper = f"""
extern "C" void {name}({scalar}* a, {scalar}* b, {scalar}* c, int m, int k, int n) {{
    if (!m || !n) return;
    std::atomic<int64_t> al{{0}}, bl{{0}};
    {checked} left{{a, int64_t(m)*k, &al}}, right{{b, int64_t(k)*n, &bl}};
    int status = gpu_launch(dim3(1), dim3(16, 16), true, [=] {{
        gpu_{name}(left, right, c, m, k, n);
    }});
    assert(status == 0);
    const bool decode = {"true" if right_t else "false"} && m == 1;
    assert(al.load() == int64_t(m)*k*(decode ? n : (n+31)/32));
    assert(bl.load() == int64_t(k)*n*((m+31)/32));
}}
"""
            parts.append(wrapper)
            if backend == "nvidia" and scalar == "uint16_t":
                parts.append(emulate_mma(body, name))
                parts.append(wrapper.replace(name, "Mma" + name))
    source = temp / f"{backend}.cpp"
    source.write_text("\n".join(parts), encoding="utf-8")
    output = source.with_suffix(".so")
    subprocess.run([clang, "-std=c++17", "-O2", "-pthread", "-shared", "-fPIC", "-I", ROOT,
                    source, "-o", output], check=True)
    return ctypes.CDLL(str(output))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--clang", default="clang++")
    parser.add_argument("--backend", choices=("nvidia", "ascend", "ascend-a2"), action="append")
    parser.add_argument("--attention-only", action="store_true")
    parser.add_argument("--quantized-only", action="store_true")
    parser.add_argument("--distance-only", action="store_true")
    parser.add_argument("--activation-only", action="store_true")
    parser.add_argument("--mla-only", action="store_true")
    parser.add_argument("--channel-only", action="store_true")
    parser.add_argument("--moments-only", action="store_true")
    parser.add_argument("--movement-only", action="store_true")
    parser.add_argument("--batch-only", action="store_true")
    parser.add_argument("--matrices-only", action="store_true", help="Check all single and batched matrix layouts")
    parser.add_argument("--cast-only", action="store_true")
    parser.add_argument("--loss-only", action="store_true")
    parser.add_argument("--grouped-only", action="store_true")
    parser.add_argument("--optimizer-only", action="store_true")
    parser.add_argument("--decode", action="store_true", help="Run just 12 query heads, two KV heads, 257 tokens")
    args = parser.parse_args()
    matrix_only = args.matrices_only or args.batch_only
    if matrix_only and args.backend and set(args.backend) == {"ascend-a2"}:
        parser.error("Ascend A2 uses ACLNN for batch matmul. Run the ascend_ffi test instead.")
    with tempfile.TemporaryDirectory(prefix="csxx-rows-") as tmp:
        for backend in args.backend or ["ascend-a2", "nvidia", "ascend"]:
            if matrix_only and backend == "ascend-a2":
                continue
            print(f"CPU model of {backend}", flush=True)
            library = model(args.compiler.resolve(), args.clang, Path(tmp), backend)
            if args.grouped_only:
                verify_grouped(library.GroupMix, mlir=False)
                verify_row_blend(library.RowBlend, mlir=False)
                verify_columns(library,mlir=False)
                verify_recurrent(library, mlir=False)
                continue
            if args.optimizer_only:
                verify_optimizer(library.AdamStep, mlir=False)
                verify_training_updates(library, mlir=False)
                continue
            if matrix_only:
                for mma in ([False, True] if backend == "nvidia" else [False]):
                    verify_batch_matrices(library, mlir=False, mma=mma)
                    if args.matrices_only:
                        verify_matrices(library, mlir=False, mma=mma)
                continue
            if args.cast_only:
                verify_casts(library, mlir=False)
                continue
            if args.movement_only:
                verify_movement(library, mlir=False)
                continue
            if args.loss_only:
                verify_log_reductions(library, mlir=False)
                continue
            if args.quantized_only:
                verify_quantized(library, mlir=False)
                continue
            if args.distance_only:
                verify_distance(library, mlir=False)
                verify_rows(library, mlir=False)
                continue
            if args.activation_only:
                verify_activations(library, mlir=False)
                continue
            if args.mla_only:
                verify_rotary(library, mlir=False)
                verify_mla(library, mlir=False)
                continue
            if args.channel_only:
                verify_channels(library, mlir=False)
                continue
            if args.moments_only:
                verify_moments(library, mlir=False)
                continue
            verify_attention(library.Attention, mlir=False, decode=args.decode)
            verify_attention(library.AttentionStrided, mlir=False, strided=True, decode=args.decode)
            if args.attention_only or args.decode:
                continue
            verify_grouped(library.GroupMix, mlir=False)
            verify_row_blend(library.RowBlend, mlir=False)
            verify_columns(library,mlir=False)
            verify_recurrent(library, mlir=False)
            verify_optimizer(library.AdamStep, mlir=False)
            verify_training_updates(library, mlir=False)
            verify_activations(library, mlir=False)
            verify_quantized(library, mlir=False)
            verify_movement(library, mlir=False)
            verify_casts(library, mlir=False)
            verify_distance(library, mlir=False)
            verify_projection(library, mlir=False)
            verify_log_reductions(library, mlir=False)
            verify_rotary(library, mlir=False)
            verify_mla(library, mlir=False)
            verify_rows(library, mlir=False)
            verify_indices(library, mlir=False)
            verify_channels(library, mlir=False)
            verify_norms(library, mlir=False)
            verify_moments(library, mlir=False)
            if backend != "ascend-a2":
                verify_matrices(library, mlir=False)
                verify_batch_matrices(library, mlir=False)
            if backend == "nvidia":
                verify_batch_matrices(library, mlir=False, mma=True)
                print("CPU model of sm_80 fragment packing, instruction and stores", flush=True)
                verify_matrices(library, mlir=False, mma=True)


if __name__ == "__main__":
    main()
