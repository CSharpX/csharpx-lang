"""Lower CSharpX tile MLIR with a local LLVM/MLIR installation and execute it."""
import argparse
import ctypes
import ctypes.util
import math
import struct
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PASSES = (
    # LLVM 22's MathToLLVM expands log1p and expm1 to ordinary log/exp
    # plus a rounded add/sub. Use libm before that lossy rewrite.
    "--canonicalize", "--cse", "--convert-scf-to-cf", "--convert-math-to-libm",
    "--convert-math-to-llvm", "--convert-arith-to-llvm", "--convert-index-to-llvm", "--finalize-memref-to-llvm",
    "--convert-cf-to-llvm", "--convert-func-to-llvm", "--reconcile-unrealized-casts",
)


def compile_ir(args, temp, project, source=None):
    def tool(name):
        return args.llvm_bin / name if args.llvm_bin else name

    module = subprocess.check_output([
        args.compiler, "gpu", "mlir", source or ROOT / "examples" / project, "--backend", args.backend,
    ])
    llvm = subprocess.check_output([tool("mlir-opt"), *PASSES], input=module)
    ir = subprocess.check_output([tool("mlir-translate"), "--mlir-to-llvmir"], input=llvm)
    library = temp / (project + ".so")
    subprocess.run([tool("clang"), "-shared", "-fPIC", "-O2", "-x", "ir", "-",
                    "-lm", "-o", library], input=ir, check=True)
    return ctypes.CDLL(str(library))


def verify_uniform(library):
    """Check launch-wide choices mixed with per-lane masks and output aliases."""
    f32, index, flag = ctypes.c_float, ctypes.c_int64, ctypes.c_bool
    ptr = ctypes.POINTER(f32)
    memref = [ptr,ptr,index,index,index]
    library.Choose.argtypes = memref*3+[flag,ctypes.c_int32]
    library.Mixed.argtypes = memref*4+[flag,flag,ctypes.c_int32]
    library.Choose.restype = library.Mixed.restype = None
    edge = [-0.,0.,-3.,7.,math.nan,math.inf,-math.inf,-1.]
    def same(got, expected):
        if math.isnan(expected):
            assert math.isnan(got)
        else:
            assert struct.pack("f",got) == struct.pack("f",expected)
    for n in (1,63,65,1024,1025,3279):
        def refs(*tensors):
            return [v for t in tensors for v in (t,t,0,n,1)]
        a = [edge[j%8] for j in range(n)]
        b = [edge[(j+3)%8] for j in range(n)]
        buf = f32*(n+1)
        for first in (False,True):
            for clamp in (False,True):
                x,y = buf(*a,77.),buf(*b,79.)
                out,other = buf(*([83.]*(n+1))),buf(*([89.]*(n+1)))
                library.Choose(*refs(x,y,out),first,n)
                library.Mixed(*refs(x,y,x,other),first,clamp,n)
                assert (x[n],y[n],out[n],other[n]) == (77.,79.,83.,89.)
                for j in range(n):
                    selected = a[j] if first else b[j]
                    same(out[j], selected)
                    same(x[j], 0. if clamp and selected < 0. else selected)
                    same(other[j], b[j]+1. if first else a[j]-1.)
    print("Passed uniform tile choices, nested masks and in-place outputs.")


def verify_real(library):
    """Compare lowered scalar and AIV graphs with the platform FP32 libm."""
    f32, index = ctypes.c_float, ctypes.c_int64
    ptr = ctypes.POINTER(f32)
    libm = ctypes.CDLL(ctypes.util.find_library("m"))
    names = ("asin", "acos", "atan", "asinh", "acosh", "atanh", "sinh", "cosh",
             "tan", "exp2", "log2", "log10", "rsqrt", "atan2")
    edges = [math.nan, math.inf, -math.inf, -0., 0., 1., -1., -.5, .5, 1.0000001,
             .99999994, -.99999994, 1.e-40, -1.e-40, 1.e-7, -1.e-7, 89., -89.,
             -150., -149., 127.99999, 128., -1.e35, 1.e35, float.fromhex("0x1.f02bc8p-4")]
    pairs = [(x, y) for x in edges for y in edges]
    pairs.extend(((i-1013)/907, (i % 251-125)/101) for i in range(2013))
    n = len(pairs)
    for name in names:
        binary = name == "atan2"
        kernel = getattr(library, "Test" + name.capitalize())
        kernel.argtypes = [ptr, ptr, index, index, index]*(3 if binary else 2) + [ctypes.c_int32]
        kernel.restype = None
        reference = getattr(libm, ("sqrt" if name == "rsqrt" else name)+"f")
        reference.argtypes = [f32]*(2 if binary else 1)
        reference.restype = f32
        a = (f32*(n+1))(*(x for x, _ in pairs), 77.)
        b = (f32*(n+1))(*(y for _, y in pairs), 79.)
        z = (f32*(n+1))(*([0.]*n), 83.)
        for dest in (z, a):
            operands = [a,b,dest] if binary else [a,dest]
            args = [v for t in operands for v in (t,t,0,n,1)]
            kernel(*args, n)
            assert (a[n],b[n],z[n]) == (77.,79.,83.)
            for i, (x,y) in enumerate(pairs):
                want = reference(x,y) if binary else reference(x)
                if name == "rsqrt":
                    want = math.copysign(math.inf, want) if want == 0 else f32(1./want).value
                got = dest[i]
                if math.isnan(want) and math.isnan(got):
                    continue
                def bits(v):
                    return struct.unpack("I",struct.pack("f",v))[0]
                if bits(want) == bits(got):
                    continue
                if (math.isfinite(want) and math.isfinite(got) and want != 0 and got != 0
                        and math.copysign(1.,want) == math.copysign(1.,got)
                        and abs(bits(want)-bits(got)) <= 5):
                    continue
                raise AssertionError(f"{name}({x},{y}) expected {want} got {got}")
    print(f"Passed {len(names)} real math kernels, {n} samples each, in-place and disjoint.")


def verify_row_blend(kernel, mlir=True):
    f32, index, i32 = ctypes.c_float, ctypes.c_int64, ctypes.c_int32
    ptr = ctypes.POINTER(f32)
    kernel.argtypes = ([ptr, ptr, index, index, index] if mlir else [ptr])*4 + [i32, i32]
    kernel.restype = None if mlir else ctypes.c_int
    for rows, width in ((0,0),(0,11),(1,1),(17,3),(5,31),(3,65),(3,1025),(5,2051),(2,8197)):
        n = rows*width
        shared = width if n else 0
        # These three regions touch. An extent computed from the batch
        # size instead of the row width would report a spurious overlap.
        guard = [-1234.0]*11
        gains = [(j%13-5)/8 for j in range(shared)]
        bias = [(j%19+1)/32 for j in range(3*shared)]
        x = [(i%113-56)/16 for i in range(n)]
        values = gains+bias+x+guard
        buf = (f32*len(values))(*values)
        def at(i):
            return ctypes.cast(ctypes.byref(buf,i*4),ptr)
        a, b, matrix = at(0), at(shared), at(4*shared)
        args = [matrix,a,b,matrix]
        if mlir:
            args = [v for t,k in zip(args,(n,shared,shared*3,n)) for v in (t,t,0,k,1)]
        elif n:
            before = list(buf)
            for dst in (a,b,at(4*shared-1)):
                assert kernel(matrix,a,b,dst,width,n)==1
            assert kernel(matrix,a,b,matrix,2**31-1,2**31-1)==1
            assert kernel(matrix,a,b,matrix,0,n)==1 and list(buf)==before
        status = kernel(*args,width,n)
        assert mlir or status==0
        for i in range(n):
            j = i%width
            expected = (x[i]+bias[j])*gains[j]+bias[2*width+j]
            assert matrix[i]==expected,(rows,width,i,matrix[i],expected)
        assert list(buf[:4*shared])==gains+bias and list(buf[-11:])==guard
    print("RowBlend passed nine shapes with adjacent broadcast rows, aliases and guards.")


def verify_grouped(kernel, mlir=True):
    f32, index, i32 = ctypes.c_float, ctypes.c_int64, ctypes.c_int32
    ptr = ctypes.POINTER(f32)
    kernel.argtypes = ([ptr, ptr, index, index, index] if mlir else [ptr])*3 + [i32, i32]
    kernel.restype = None if mlir else ctypes.c_int
    for rows,width in ((0,0),(1,1),(7,3),(3,31),(2,64),(4,65),(3,1025),(5,2051),(2,8197)):
        n = rows*width
        def values(k):
            return (f32*(k*n+13))(*[(i%89-44+(3-k)*13)/8 for i in range(k*n)], *([-789.]*13))
        a,b,c = (values(k) for k in (3,2,1))
        args = [v for k,t in [(3,a),(2,b),(1,c)] for v in (t,t,0,k*n,1)] if mlir else [a,b,c]
        if not mlir and n>0:
            tail = ctypes.cast(ctypes.byref(a,8*n),ptr)
            assert kernel(a,b,c,0,n)==1
            assert kernel(a,b,c,1,2**31-1)==1
            assert kernel(a,b,c,n+1,n)==1
            assert kernel(a,a,c,width,n)==1
            assert kernel(a,b,tail,width,n)==1
            assert kernel(a,b,b,width,n)==1
        status = kernel(*args,width,n)
        assert mlir or status==0
        for i in range(n):
            offset = i//width*width
            x,y = i+2*offset,i+offset
            first = a[x]+a[x+width]
            second = a[x+2*width]-(y%89-31)/8
            assert (b[y],b[y+width],c[i])==(first,second,first+second),(i,width)
        assert all(t[-13:]==[-789]*13 for t in [a,b,c])
    print("GroupMix passed nine shapes with separate group pitches and in-place updates.")


RECURRENT = tuple(cell+bias+"Gate"+grad for cell in ("Gru","Lstm")
                  for bias in ("","Bias") for grad in ("","Grad"))


def verify_recurrent(library, mlir=True):
    """Independent two-sided finite differences of scalar cell outputs."""
    f32, index = ctypes.c_float, ctypes.c_int64
    ptr = ctypes.POINTER(f32)

    def launch(name, width, n, *buffers):
        kernel = getattr(library, name)
        sig = [ptr, ptr, index, index, index] if mlir else [ptr]
        kernel.argtypes = sig*len(buffers)+[ctypes.c_int32]*2
        kernel.restype = None if mlir else ctypes.c_int
        args = [x for t in buffers for x in (t,t,0,len(t)-13,1)] if mlir else buffers
        status = kernel(*args,width,n)
        assert mlir or status==0
        assert all(t[-13:]==[-789.]*13 for t in buffers)

    def sigma(t):
        return 1/(1+math.exp(-t))
    for gates,name in [(3,"GruGate"),(4,"LstmGate"),(3,"GruBiasGate"),(4,"LstmBiasGate")]:
        for width in (1,3,65,511,512,513,2051):
            n = width*3
            def buf(k, phase=None):
                a = (f32*(n*k+13))()
                if phase is not None:
                    a[:n*k] = [((j*17+phase)%53-26)/32 for j in range(n*k)]
                a[-13:] = [-789.]*13
                return a
            x,h,old = buf(gates,2),buf(gates,19),buf(1,30)
            out,cell,do,dc = buf(1),buf(1),buf(1,13),buf(1,7)
            dx,dh,ds = buf(gates),buf(gates),buf(1)
            extra = []
            if "Bias" in name:
                length = gates*width
                extra = [(f32*(length+13))(*[((j*11+phase)%17-8)/32 for j in range(length)],*([-789.]*13))
                         for phase in (2,7)]
            if gates==3:
                launch(name,width,n,x,h,old,*extra,out)
                launch(name+"Grad",width,n,x,h,old,*extra,do,dx,dh,ds)
            else:
                launch(name,width,n,x,h,old,*extra,out,cell)
                launch(name+"Grad",width,n,x,h,old,*extra,do,dc,dx,ds)
                dh=dx
            for j in range(n):
                offsets = [j+(j//width*(gates-1)+gate)*width for gate in range(gates)]
                args = [x[i] for i in offsets]+[h[i] for i in offsets]+[old[j]]
                for side,bias in enumerate(extra):
                    for gate in range(gates):
                        args[side*gates+gate] += bias[gate*width+j%width]
                def forward(values):
                    a,b,s = values[:gates],values[gates:-1],values[-1]
                    p = [u+v for u,v in zip(a,b)]
                    if gates==3:
                        r,z = sigma(p[0]),sigma(p[1])
                        return (1-z)*math.tanh(a[2]+r*b[2])+z*s,0
                    c = sigma(p[1])*s+sigma(p[0])*math.tanh(p[2])
                    return sigma(p[3])*math.tanh(c),c
                y,c = forward(args)
                assert abs(y-out[j])<3e-6 and abs(c-cell[j])<3e-6,(name,width,j)
                if j%37 and j%width not in (0,width-1):
                    continue
                actual = [dx[i] for i in offsets]+[dh[i] for i in offsets]+[ds[j]]
                for k,got in enumerate(actual):
                    step = 1e-5
                    args[k] += step
                    yp,cp = forward(args)
                    args[k] -= 2*step
                    ym,cm = forward(args)
                    args[k] += step
                    expected = ((yp-ym)*do[j]+(cp-cm)*dc[j])/(2*step)
                    assert abs(got-expected)<4e-6,(name,width,j,k,got,expected)
    print("GRU and LSTM gates with and without bias passed seven widths, directional gradients and guards.")


def verify_optimizer(kernel, mlir=True):
    f32, index = ctypes.c_float, ctypes.c_int64
    ptr = ctypes.POINTER(f32)
    kernel.argtypes = ([ptr, ptr, index, index, index] if mlir else [ptr]) * 4 + [f32, f32, ctypes.c_int32]
    kernel.restype = None if mlir else ctypes.c_int
    for n in (0, 1, 63, 64, 65, 1023, 1024, 1025, 2051, 16391):
        storage = f32 * (n + 17)
        values = [storage(*((i % 29 - 14) / 8 for i in range(n))),
                  storage(*((i % 13 - 6) / 16 for i in range(n))),
                  storage(), storage()]
        for buffer in values:
            buffer[n:] = [-2345] * 17
        args = [x for buffer in values for x in (buffer, buffer, 0, n, 1)] if mlir else values
        if not mlir and n > 1:
            p, g, m, v = values
            shifted = ctypes.cast(ctypes.byref(p, 4), ptr)
            assert kernel(p, g, m, m, 1, 1, n) == 1
            assert kernel(p, shifted, m, v, 1, 1, n) == 1
        for step in range(1, 6):
            status = kernel(*args, 0.01 / (1 - 0.9**step), 1 - 0.999**step, n)
            assert mlir or status == 0
        for i in range(n):
            p, g = (i % 29 - 14) / 8, (i % 13 - 6) / 16
            expected = (p - 0.05 * g / (abs(g) + 1e-8), g,
                        g * (1 - 0.9**5), g * g * (1 - 0.999**5))
            for buffer, ref in zip(values, expected):
                assert abs(buffer[i] - ref) < 2e-6, (i, buffer[i], ref)
        assert all(buf[n:] == [-2345] * 17 for buf in values)
    print("AdamStep passed 10 lengths, five steps, three mutable outputs and guards.")


# Number of saved tensors and the scalar launch arguments. Nonzero states,
# negative gradients and nontrivial bias correction expose swapped ABI slots.
OPTIMIZERS = {
    "OptimSGD": (0, (.03, -1, .125)),
    "OptimMomentum": (1, (.03, -1, .125, .625, 1, 1)),
    "OptimAdam": (2, (.04, -1, .125, 1, .25, .875, .125, .5, 1e-6)),
    "OptimAmsgrad": (3, (.04, -1, 0, .99, .25, .875, .125, .5, 1e-6)),
    "OptimAdagrad": (1, (.03, .125, 1e-6)),
    "OptimAdadelta": (2, (.125, -1, .125, .875, .125, 1e-6)),
    "OptimRMS": (1, (.03, -1, .125, .875, .125, 1e-6)),
    "OptimRMSCentered": (2, (.03, -1, .125, .875, .125, 1e-6)),
    "OptimRMSMomentum": (2, (.03, -1, .125, .875, .125, 1e-6, .625)),
    "OptimRMSCenteredMomentum": (3, (.03, -1, .125, .875, .125, 1e-6, .625)),
    "OptimASGD": (1, (.03, .375, .99, -1, .125)),
    "OptimRprop": (2, (-1, .5, 1.25, .04, .15)),
    "OptimAdamax": (2, (.04, .125, .25, .875, 1e-6)),
    "OptimRAdam": (2, (.04, .125, .25, .875, .125, 1e-6, 1)),
    "OptimNAdam": (2, (.025, .04, .125, .25, .875, .125, .5, 1e-6)),
}


def training_update(name, p, g, a=0, b=0, c=0):
    """One scalar step with the fixed hyperparameters above."""
    e = 1e-6
    d = .125*p - g
    if name == "OptimSGD":
        return p-.03*d, g
    if name == "OptimMomentum":
        m = .625*a + d
        return p-.03*(d+.625*m), g, m
    if name == "OptimASGD":
        q = .99*p - .03*d
        return q, g, .625*a+.375*q
    if name == "OptimRprop":
        rate = b*(.5 if a*g > 0 else 1.25 if a*g < 0 else 1)
        rate = min(.15, max(.04, rate))
        kept = 0 if a*g > 0 else -g
        return p-((kept > 0)-(kept < 0))*rate, g, kept, rate
    if name == "OptimAdadelta":
        v = .875*a + .125*d*d
        delta = math.sqrt((b+e)/(v+e))*d
        return p-.125*delta, g, v, .875*b+.125*delta*delta
    if name.startswith("OptimRMS"):
        v = .875*a + .125*d*d
        m = .875*b + .125*d if "Centered" in name else 0
        state = [v, m] if "Centered" in name else [v]
        delta = d/(math.sqrt(v-m*m)+e)
        if "Momentum" in name:
            delta += .625*(c if "Centered" in name else b)
            state.append(delta)
        return p-.03*delta, g, *state
    if name == "OptimAmsgrad":
        d = -g
    elif name != "OptimAdam":
        d = g + .125*p
    if name == "OptimAdagrad":
        acc = a + d*d
        return p-.03*d/(math.sqrt(acc)+e), g, acc
    m = .75*a + .25*d
    v = .875*b + .125*d*d
    if name == "OptimAdamax":
        s = max(.875*b, abs(d)+e)
        return p-.04*m/s, g, m, s
    if name == "OptimRAdam":
        return p-.04*m/(math.sqrt(v)+e), g, m, v
    if name == "OptimNAdam":
        return p-(.025*d+.04*m)/(math.sqrt(2*v)+e), g, m, v
    if name == "OptimAmsgrad":
        peak = max(c, v)
        return .99*p-.04*m/(2*math.sqrt(peak)+e), g, m, v, peak
    assert name == "OptimAdam"
    return p-.04*m/(2*math.sqrt(v)+e), g, m, v


def verify_training_updates(library, mlir=True):
    f32, index = ctypes.c_float, ctypes.c_int64
    ptr = ctypes.POINTER(f32)
    for name, (slots, scalars) in OPTIMIZERS.items():
        kernel = getattr(library, name)
        pointers = ([ptr, ptr, index, index, index] if mlir else [ptr]) * (2+slots)
        kernel.argtypes = pointers + [f32]*len(scalars) + [ctypes.c_int32]
        kernel.restype = None if mlir else ctypes.c_int
        for n in (0, 1, 63, 64, 65, 1023, 1024, 1025, 2051, 16391):
            samples = [((i%29-14)/8, (i%13-6)/16, (i%7+1)/8, (i%11+1)/64,
                        (i%5+1)/32)[:2+slots] for i in range(n)]
            storage = f32 * (n+17)
            buffers = [storage(*(v[j] for v in samples), *([-2345]*17)) for j in range(2+slots)]
            if name in ("OptimAmsgrad", "OptimAdamax") and n == 65:
                buffers[-1][0] = math.nan
                samples[0] = (*samples[0][:-1], math.nan)
            if not mlir and n > 1:
                shifted = ctypes.cast(ctypes.byref(buffers[0], 4), ptr)
                assert kernel(buffers[0], shifted, *buffers[2:], *scalars, n) == 1
                if slots:
                    assert kernel(*buffers[:-1], buffers[0], *scalars, n) == 1
            args = [x for buf in buffers for x in (buf, buf, 0, n, 1)] if mlir else buffers
            status = kernel(*args, *scalars, n)
            assert mlir or status == 0, (name, status)
            if n and not mlir and hasattr(library, "dma_calls"):
                expected = (3+2*slots)*((n+1023)//1024)
                assert library.dma_calls() == expected, (name, n, library.dma_calls(), expected)
            for i, sample in enumerate(samples):
                for j, ref in enumerate(training_update(name, *sample)):
                    actual = buffers[j][i]
                    ok = math.isnan(actual) if math.isnan(ref) else abs(actual-ref) < 1e-6
                    assert ok and (j != 1 or ref == actual), (name, n, i, j, actual, ref)
            assert all(buf[n:] == [-2345]*17 for buf in buffers)
    print(f"{len(OPTIMIZERS)} optimizer kernels passed 10 lengths, gradients, state and guards.")


def verify(kernel):
    # MLIR's unranked arguments are not used here. Each ranked 1D memref
    # expands to allocated, aligned, offset, size and stride in the LLVM ABI.
    f32 = ctypes.c_float
    pointer = ctypes.POINTER(f32)
    index = ctypes.c_int64
    kernel.argtypes = [pointer, pointer, index, index, index] * 3 + [f32, ctypes.c_int32]
    kernel.restype = None
    for n in (0, 1, 63, 64, 65, 1023, 1024, 1025, 2051, 16391):
        storage = f32 * (n + 17)
        left = storage(*(i % 31 - 16 for i in range(n + 17)))
        bias = storage(*(i % 7 for i in range(n + 17)))
        out = storage(*([-123.0] * (n + 17)))
        memrefs = [arg for buf in (left, bias, out) for arg in (buf, buf, 0, n, 1)]
        kernel(*memrefs, 2.0, n)
        for i, value in enumerate(out):
            expected = max(0, 2 * left[i] + bias[i]) if i < n else -123.0
            if value != expected:
                raise SystemExit(f"n={n}, index={i}: expected {expected}, got {value}")
    print("MLIR AffineRelu passed 10 lengths including all guard elements.")


UNARY_ACTIVATIONS = {
    "Erf": math.erf, "Erfc": math.erfc, "Tanh": math.tanh, "Sin": math.sin, "Cos": math.cos,
    "Gelu": lambda x: x*.5*(1 + math.erf(x/math.sqrt(2))),
    "GeluTanh": lambda x: x*.5*(1 + math.tanh(math.sqrt(2/math.pi)*(x+.044715*x**3))),
    "QuickGelu": lambda x: x / (1 + math.exp(-1.702*x)),
    "Ndtr": lambda x: .5 * math.erfc(-x/math.sqrt(2)),
}


def positive(x):
    return max(x, 0.) + math.log1p(math.exp(-abs(x)))


def real_log1p(x):
    if x == -1.:
        return -math.inf
    return math.nan if x < -1. else math.log1p(x)


def real_log1p_grad(x, g):
    if x == -1.:
        return math.copysign(math.inf, g) if g else math.nan
    return g / (1.+x)


# Each case supplies scalar kernel arguments and an independent scalar
# reference. Gradient kernels take a second tensor of non-constant weights.
ACTIVATIONS = {name: ((), f) for name, f in UNARY_ACTIVATIONS.items()}
ACTIVATIONS.update({
    "Log1p": ((), real_log1p),
    "Logit": ((.125,.875,1.), lambda x: math.log(min(max(x,.125),.875)/(1.-min(max(x,.125),.875)))),
    "LogitGrad": ((.125,.875,0.), lambda x,g: g/(x*(1.-x)) if .125 <= x <= .875 else 0.),
    "Log1pGrad": ((), real_log1p_grad),
    "Expm1": ((), math.expm1),
    "Expm1Grad": ((), lambda result,g: g*(result+1.)),
    "LeakyRelu": ((.125,), lambda x: x if x > 0 else .125*x),
    "LeakyReluGrad": ((.125,), lambda x,g: g if x > 0 else .125*g),
    "Elu": ((.75, 1.125, .5), lambda x: .84375*math.expm1(.5*x) if x <= 0 else 1.125*x),
    "EluGrad": ((.75, 1.125, .5), lambda x,g: g*(.421875*math.exp(.5*x) if x <= 0 else 1.125)),
    "HardSigmoid": ((), lambda x: min(max(x+3, 0.), 6.)/6),
    "HardSigmoidGrad": ((), lambda x,g: g/6 if abs(x) < 3 else 0.),
    "HardSwish": ((), lambda x: x*min(max(x+3, 0.), 6.)/6),
    "HardSwishGrad": ((), lambda x,g: 0. if x <= -3 else g*(x/3+.5) if x < 3 else g),
    "HardTanh": ((-1., 2.), lambda x: min(max(x, -1.), 2.)),
    "HardTanhGrad": ((-1., 2.), lambda x,g: 0. if x <= -1 or x >= 2 else g),
    "ClampGrad": ((-1., 2., 3.), lambda x,g: g if -1 < x < 2 else 0.),
    "Threshold": ((.5, -.25), lambda x: -.25 if x <= .5 else x),
    "ThresholdGrad": ((.5,), lambda x,g: 0. if x <= .5 else g),
    "HardShrink": ((.5,), lambda x: 0. if abs(x) <= .5 else x),
    "SoftShrink": ((.5,), lambda x: 0. if abs(x) <= .5 else x + (.5 if x < 0 else -.5)),
    "ShrinkGrad": ((.5,), lambda x,g: 0. if abs(x) <= .5 else g),
    "SoftSign": ((), lambda x: x / (1 + abs(x))),
    "SoftSignGrad": ((), lambda x,g: g / (1 + abs(x))**2),
    "TanhShrink": ((), lambda x: x - math.tanh(x)),
    "TanhShrinkGrad": ((), lambda x,g: g * math.tanh(x)**2),
    "SoftPlus": ((1.25, 2.5), lambda x: x if x > 2 else positive(1.25*x)/1.25),
    "SoftPlusGrad": ((1.25, 2.5), lambda x,g: g if x > 2 else g/(1+math.exp(-1.25*x))),
    "Mish": ((), lambda x: x * math.tanh(positive(x))),
    "MishGrad": ((), lambda x,g: g*(math.tanh(positive(x)) + x/(1+math.exp(-x))/math.cosh(positive(x))**2)),
})


def real_log(x):
    if x == 0.:
        return -math.inf
    return math.nan if x < 0. else math.log(x)


def xlog(x, t, shift=False, grad=False):
    if not x and not math.isnan(t) and (not grad or t <= (-1. if shift else 0.)):
        return 0.
    return (1. if grad else x) * (real_log1p(t) if shift else real_log(t))


def pair_divide(x, y):
    if y:
        return x/y
    if not x or math.isnan(x):
        return math.nan
    return math.copysign(math.inf, x * math.copysign(1., y))


def hinge(x, t):
    return (max(.5-x, 0.) if t != 1. else 0.) + (x if t != -1. else 0.)


def huber_grad(x, t):
    return min(max(x-t,-.5),.5)


def logit_entropy(x, t):
    # ATen materializes log_sigmoid and the product in the input dtype
    # before their subtraction. Rounding matters near cancellation.
    return ctypes.c_float((1.-t)*x).value + ctypes.c_float(positive(-x)).value


PAIR_TILES = {
    "XLogY": ((), xlog),
    "XLog1pY": ((), lambda x,t: xlog(x,t,True)),
    "Huber": ((.5,), lambda x,t: .5*min(abs(x-t),.5)**2 + .5*max(abs(x-t)-.5,0.)),
    "SmoothL1": ((.5,), lambda x,t: min(abs(x-t),.5)**2 + max(abs(x-t)-.5,0.)),
    "BinaryEntropy": ((), lambda p,t: -t*max(real_log(p),-100.) - (1.-t)*max(real_log1p(-p),-100.)),
    "LogitEntropy": ((), logit_entropy),
    "Hinge": ((.5,), hinge),
    "SoftMargin": ((), lambda x,t: positive(-x*t)),
    "KLDivergence": ((), lambda x,t: xlog(t,t)-t*x),
    "LogKLDivergence": ((), lambda x,t: math.exp(t)*(t-x)),
    "BinaryEntropyTargetGrad": ((), lambda p,g: g*(real_log1p(-p)-real_log(p))),
    "NegativeProductGrad": ((), lambda x,g: -x*g),
    "LogKLGrad": ((), lambda t,g: -math.exp(t)*g),
}
TRIPLE_TILES = {
    "XLogYGrad": ((), lambda x,t,g: g*xlog(x,t,grad=True)),
    "XLog1pYGrad": ((), lambda x,t,g: g*xlog(x,t,True,True)),
    "XLogTargetGrad": ((1.,), lambda x,t,g: pair_divide(g*x,t+1.)),
    "HuberGrad": ((.5,-1.), lambda x,t,g: -g*huber_grad(x,t)),
    "SmoothL1Grad": ((.5,1.), lambda x,t,g: g*2*huber_grad(x,t)),
    "BinaryEntropyGrad": ((), lambda p,t,g: g*(p-t)/max(p*(1.-p),1e-12)),
    "LogitEntropyGrad": ((), lambda x,t,g: g*(1./(1.+math.exp(-x))-t)),
    "HingeGrad": ((.5,), lambda x,t,g: g*((t != -1.)-(x < .5 and t != 1.))),
    "SoftMarginGrad": ((), lambda x,t,g: -g*t/(1.+math.exp(x*t))),
    "KLTargetGrad": ((), lambda x,t,g: g*(real_log(t)+1.-x) if t else math.nan),
    "LogKLTargetGrad": ((), lambda x,t,g: g*math.exp(t)*(t-x+1.)),
}
ACTIVATIONS.update(PAIR_TILES)
ACTIVATIONS.update(TRIPLE_TILES)


def tile_arity(name):
    if name in TRIPLE_TILES:
        return 3
    return 2 if name.endswith("Grad") or name in PAIR_TILES else 1


def verify_activations(library, mlir=True):
    f32, i64 = ctypes.c_float, ctypes.c_int64
    fp = ctypes.POINTER(f32)
    lengths = (0, 1, 7, 63, 64, 65, 509, 511, 512, 513, 1025, 4096, 4103, 8271)
    edges = [-3., -1., -.5, -.000001, -0., 0., .5, 1., 2., 3., math.nan]
    for name, (scalars, operation) in ACTIVATIONS.items():
        kernel = getattr(library, name)
        arity = tile_arity(name)
        entry = [fp, fp, i64, i64, i64] if mlir else [fp]
        kernel.argtypes = entry*(1+arity) + [f32]*len(scalars) + [ctypes.c_int32]
        kernel.restype = None
        for n in lengths:
            source = [((i*73+1) % 997 - 496)/37 for i in range(n)]
            if n >= len(edges):
                source[-len(edges):] = edges
            if name.startswith(("Expm1", "Log1p")):
                close = [-.12500002, -.125, -.12499999, .12499999, .125, .12500002,
                         -0., 0., -1e-28, 1e-28, -1e-14, 1e-14, -1e-8, 1e-8, -1., -.99999994]
                source[:min(len(close), n)] = close[:n]
            if name.startswith("BinaryEntropy"):
                source = [(i*7 % 33)/32 for i in range(n)]
            x = (f32*(n+1))(*source, -99)
            y = (f32*(n+1))(*([91.]*(n+1)))
            g = (f32*(n+1))(*[((i*17)%33 - 16)/16 for i in range(n)], -97)
            w = (f32*(n+1))(*[((i*3)%17 - 8)/8 for i in range(n)], -96)
            if name.startswith("BinaryEntropy") and name != "BinaryEntropyTargetGrad":
                for i in range(n):
                    g[i] = (g[i]+1.)*.5
            elif n >= 7 and name.startswith("XLog"):
                x[:7] = [0.,0.,0.,0.,0.,1.,1.]
                g[:7] = [math.nan,0.,-1.,-2.,1.,-0.,-1.]
            inputs = [x,g,w][:arity]
            expected = [operation(*(t[i] for t in inputs)) for i in range(n)]
            for dst in (y, x):
                tensors = inputs + [dst]
                args = [v for a in tensors for v in (a,a,0,n,1)] if mlir else tensors
                kernel(*args, *scalars, n)
                if y[n] != 91 or x[n] != -99 or g[n] != -97 or w[n] != -96:
                    raise AssertionError(f"{name} wrote beyond {n}")
                for j, want in enumerate(expected):
                    if math.isnan(want) and math.isnan(dst[j]):
                        continue
                    if name in ("Expm1", "Log1p") and abs(want) < .01:
                        if (not math.isclose(dst[j], want, rel_tol=3e-7) or
                                math.copysign(1., dst[j]) != math.copysign(1., want)):
                            raise AssertionError(f"{name} tiny value: expected {want}, got {dst[j]}")
                    if not math.isclose(dst[j], want, rel_tol=6e-7, abs_tol=7e-7):
                        raise AssertionError(f"{name} n={n} i={j}, expected {want} got {dst[j]}")
    print(f"Passed {len(ACTIVATIONS)} activation kernels at {len(lengths)} lengths with in-place and tail guards.")


def verify_quantized(library, mlir=True):
    f32, i8, index = ctypes.c_float, ctypes.c_int8, ctypes.c_int64
    pack, project = library.QuantizeWeights, library.DequantLinear
    for fn, types, dims in [(pack, (f32,i8,f32), 2), (project, (f32,i8,f32,f32), 3)]:
        args = []
        for t in types:
            ptr = ctypes.POINTER(t)
            args.extend([ptr,ptr,index,index,index] if mlir else [ptr])
        fn.argtypes = args + [ctypes.c_int32]*dims
        fn.restype = None

    def invoke(fn, arrays, *dims):
        args = [v for a in arrays for v in (a,a,0,len(a)-1,1)] if mlir else arrays
        fn(*args, *dims)
        assert all(a[-1] == -93 for a in arrays)

    def data(t, values):
        values = list(values)
        return (t*(len(values)+1))(*values, -93)

    cases = [(0,8,3),(1,0,0),(2,0,3),(4,1,4),(5,17,9),(7,31,3),
             (9,33,8),(32,64,32),(1,128,32),(3,1024,2),(5,1031,5)]
    for m, k, n in cases:
        values = [((j*41+i*11)%255-127)*(.016 if i % 2 else .125) for i in range(n) for j in range(k)]
        if n > 1:
            values[:k] = [0.]*k
        if k >= 9 and n > 1:
            values[k:2*k] = ([127., -126.5, -1.5, -.5, .5, 2.5, math.nan, math.inf, -math.inf] +
                             [0.]*(k-9))
        if k > 5 and n > 2:
            values[2*k:3*k] = [1e-38]*k
        weight = data(f32, values)
        codes = data(i8, [-92]*(k*n))
        scales = data(f32, [-91]*n)
        invoke(pack,[weight,codes,scales],n,k)
        for i in range(n):
            row = weight[i*k:i*k+k]
            peak = max((abs(a) for a in row if math.isfinite(a)), default=0.)
            scale = f32(max(2**-126, peak/127.) if peak else 1.).value
            if scales[i] != scale:
                raise ValueError(f"row {i} scale {scales[i]} vs {scale} for {m,k,n}")
            for j,a in enumerate(row):
                r = f32(a/scale).value
                expected = round(max(-127,min(127,r))) if not math.isnan(r) else 0
                if codes[i*k+j] != expected:
                    raise ValueError(f"pack {m,k,n}, {i,j}: {codes[i*k+j]} vs {expected}")
        if k and n:
            codes[0] = -128  # A caller can supply the entire signed range.
        x = data(f32, ((j*37%61-30)/128. for j in range(m*k)))
        y = data(f32, [math.nan]*(m*n))
        invoke(project,[x,codes,scales,y],m,k,n)
        for i in range(m):
            for c in range(n):
                expected = sum(x[i*k+j]*f32(codes[c*k+j]*scales[c]).value for j in range(k))
                if not math.isclose(y[i*n+c], expected, rel_tol=4e-5, abs_tol=3e-5):
                    raise ValueError(f"linear {m,k,n} at {i,c}: {y[i*n+c]} vs {expected}")
    print(f"INT8 row scales, codes and fused projection passed {len(cases)} shapes.")


def verify_casts(library, mlir=True):
    u16, u32, i64, i32 = ctypes.c_uint16, ctypes.c_uint32, ctypes.c_int64, ctypes.c_int32
    fbits = lambda f: int.from_bytes(struct.pack("<f", f), "little")
    cast_count = 0

    def run(name, source, dest, values):
        nonlocal cast_count
        size = len(values)
        src = (source*(size+1))(*values, 49)
        out = (dest*(size+1))(*([0x5b]*size), 87)
        ps, pd = ctypes.POINTER(source), ctypes.POINTER(dest)
        fn = getattr(library, name)
        if mlir:
            fn.argtypes = [ps,ps,i64,i64,i64,pd,pd,i64,i64,i64,i32]
            fn.restype = None
            fn(src,src,0,size,1,out,out,0,size,1,size)
        else:
            fn.argtypes = [ps,pd,i32]
            fn.restype = i32
            assert fn(src,out,size) == 0
            assert fn(src,out,-1) == 1
            if size:
                assert fn(src,ctypes.cast(src,pd),size) == 1
        assert list(src) == list(values)+[49] and out[-1] == 87
        cast_count += size
        return out[:-1]

    for name, exponent, max_power in (("Half", 0x7c00, 16), ("BFloat", 0x7f80, 128)):
        def value(raw):
            if name == "Half":
                return struct.unpack("<e", raw.to_bytes(2, "little"))[0]
            return struct.unpack("<f", (raw << 16).to_bytes(4, "little"))[0]

        for size in (0,1,31,32,33,63,64,65,127,129,2047,2048,2049,65536):
            codes = [(i*131+17) & 65535 for i in range(size)]
            wide = run("Unpack"+name, u16, u32, codes)
            for k, actual in zip(codes, wide):
                if k & 0x7fff > exponent:
                    assert actual & 0x7fffffff > 0x7f800000
                else:
                    assert actual == fbits(value(k)), (name, hex(k), hex(actual))
            narrow = run("Pack"+name, u32, u16, wide)
            for k, actual in zip(codes, narrow):
                if k & 0x7fff > exponent:
                    assert actual & 0x7fff > exponent
                else:
                    assert actual == k, (name, hex(k), hex(actual))
        # Exhaust every adjacent finite pair and the overflow midpoint.
        # The midpoint itself is exactly representable as a binary32 value.
        cases, expected = [], []
        for lo in range(exponent):
            upper = value(lo+1) if lo+1 < exponent else 2.**max_power
            mid = fbits((value(lo) + upper) / 2)
            for sign in (0, 0x8000):
                cases.extend((sign << 16) | (mid+d) for d in (-1,0,1))
                expected.extend((sign | lo, sign | (lo+(lo&1)), sign | (lo+1)))
        actual = run("Pack"+name, u32, u16, cases)
        for v, a, b in zip(cases, actual, expected):
            assert a == b, (name, hex(v), hex(a), hex(b))
    values = list(range(-128,128))*9
    assert run("UnpackInt8", ctypes.c_int8, u32, values) == [fbits(x) for x in values]
    print(f"Casts passed {cast_count} elements, all 16-bit patterns and both sides of every rounding midpoint", flush=True)


def verify_movement(library, mlir=True):
    i32, i64 = ctypes.c_int32, ctypes.c_int64
    checks = 0
    for bits in (8, 16, 32, 64):
        word = getattr(ctypes, f"c_uint{bits}")
        mask = (1 << bits) - 1
        fill_type = ctypes.c_uint64 if bits == 64 else ctypes.c_uint32

        def call(name, operands, params, status=0):
            nonlocal checks
            fn = getattr(library, f"{name}{bits}")
            pointers = [ctypes.POINTER(a._type_) for a in operands]
            if mlir:
                types = [v for p in pointers for v in (p, p, i64, i64, i64)]
                args = [v for a in operands for v in (a, a, 0, len(a)-1, 1)]
            else:
                types, args = pointers, operands
            fn.argtypes = types + [i32]*(len(params)-1) + [fill_type if name == "Triangle" else i32]
            fn.restype = None if mlir else i32
            result = fn(*args, *params)
            assert mlir or result == status, (name, bits, params, result)
            checks += 1

        def storage(values, dtype=word):
            values = list(values)
            return (dtype*(len(values)+1))(*values, 71)

        def payload(n, salt):
            # Signed zero, NaNs with payloads, subnormals and arbitrary integer bits.
            raw = [0x8000000080008000, 0x7ff0ffff7fc01123, 0x000000007f801234, 0, mask]
            return storage((raw[i] if i < len(raw) else salt + i*0x517cc1b727220a95) & mask for i in range(n))

        for rows, width in ((0,7), (9,1), (521,3), (3,32768//bits+5), (7,33)):
            n = rows*width
            src = payload(5*width, 1831)
            base = payload(n, 2599)
            result = storage([29]*n)
            for name in ("Index", "Write", "Token"):
                if name == "Token" and bits == 8:
                    continue
                token = name == "Token"
                keys = ([3, 0, 4, 4, -1, 5, 1 << 33, -(1 << 63), (1 << 63)-1] if token else
                        [width, 4*width, 0, 4*width, -1, 4*width+1, 1, -(1 << 31), (1 << 31)-1])
                table = storage((keys[i%len(keys)] for i in range(rows)), i64 if token else i32)
                operands = ([base] if name == "Write" else []) + [src, table, result]
                for available in (5*width, 0):
                    before = [bytes(v) for v in operands[:-1]]
                    expected = []
                    for r in range(rows):
                        p = table[r] * (width if token else 1)
                        if 0 <= p <= available-width:
                            expected.extend(src[p:p+width])
                        elif name == "Write":
                            expected.extend(base[r*width:(r+1)*width])
                        else:
                            expected.extend([0]*width)
                    result[:n] = [v ^ 1 for v in expected]
                    call(name, operands, [available, rows, width])
                    assert list(result) == expected + [71], (name, bits, rows, width, available)
                    assert before == [bytes(v) for v in operands[:-1]]
            height = 3 if rows % 3 == 0 else rows
            for upper in (0, 1):
                for edge in (-(1 << 31), -1, 0, 2, (1 << 31)-1):
                    fill = 0xfff00000ff8000f1 if edge else 0
                    expected = []
                    for j in range(n):
                        d = j%width - j//width%height
                        keep = d >= edge if upper else d <= edge
                        expected.append(base[j] if keep else fill & mask)
                    result[:n] = [v ^ 1 for v in expected]
                    call("Triangle", [base, result], [rows,width,height,edge,upper,fill])
                    assert list(result) == expected + [71], ("Triangle", bits, rows, width, edge, upper)
        rows = 1024
        src = payload(rows, 77)
        result = storage([0]*rows)
        for name in ("Index", "Write", "Token"):
            if name == "Token" and bits == 8:
                continue
            for order, calls in ((range(rows), 12), (reversed(range(rows)), 2052), ([-1]*rows, 12 if name == "Write" else 8)):
                table = storage(order, i64 if name == "Token" else i32)
                operands = ([src] if name == "Write" else []) + [src, table, result]
                call(name, operands, [rows, rows, 1])
                expected = [src[p] if p >= 0 else src[r] if name == "Write" else 0 for r, p in enumerate(table[:-1])]
                assert list(result) == expected + [71], (bits, name, calls)
                if not mlir and hasattr(library, "dma_calls"):
                    assert library.dma_calls() == calls, (bits, name, library.dma_calls(), calls)
        if not mlir:
            # Use the emitted host checks, replacing only the launch expression.
            table = storage([0], i32)
            call("Index", [src, table, src], [1,1,1], 1)
            call("Write", [base, src, table, base], [1,1,1], 1)
            call("Index", [src, table, result], [1,2147483647,2], 1)
            call("Triangle", [base,result], [1,1,0,0,0,0], 1)
            call("Triangle", [base,result], [3,1,2,0,0,0], 1)
            call("Triangle", [base,result], [1,1,1,0,2,0], 1)
    print(f"Row movement passed {checks} calls at 8/16/32/64 bits, bit-exact", flush=True)


def verify_distance(library, mlir=True):
    f32, i64 = ctypes.c_float, ctypes.c_int64
    fp = ctypes.POINTER(f32)
    direct, finish = library.L2Distance, library.L2Finish
    for fn in (direct, finish):
        fn.argtypes = ([fp, fp, i64, i64, i64]*3 if mlir else [fp]*3) + [ctypes.c_int32]*4
        fn.restype = None

    def invoke(fn, x, y, z, mode):
        args = [v for a in (x, y, z) for v in (a, a, 0, len(a)-1, 1)] if mlir else [x, y, z]
        fn(*args, batches, rows, cols, mode)
        assert x[-1] == y[-1] == z[-1] == -193

    def data(values):
        values = list(values)
        return (f32*(len(values)+1))(*values, -193)

    def check(output, expected):
        for i, v in enumerate(expected):
            if not math.isclose(output[i], v, rel_tol=3e-6, abs_tol=1e-6):
                raise ValueError(f"distance {batches}x{rows}x{cols}x{depth} index {i}: {output[i]} vs {v}")

    cases = ((0,3,4,3), (1,0,3,4), (2,3,0,5), (2,3,4,0), (1,1,1,1),
             (2,3,7,31), (1,32,32,64), (3,2,5,65), (1,3,2,1025), (1,2,1025,3))
    for batches, rows, cols, depth in cases:
        x = data(((i*9+5)%23-11)/16 for i in range(batches*rows*depth))
        y = data(((i*7+3)%19-9)/8 for i in range(batches*cols*depth))
        nx = data(sum(v*v for v in x[i*depth:(i+1)*depth]) for i in range(batches*rows))
        ny = data(sum(v*v for v in y[i*depth:(i+1)*depth]) for i in range(batches*cols))
        values = []
        products = []
        for i in range(batches*rows*cols):
            a = i // cols * depth
            b = (i // (rows*cols) * cols + i % cols) * depth
            values.append(sum((x[a+j]-y[b+j])**2 for j in range(depth)))
            products.append(sum(x[a+j]*y[b+j] for j in range(depth)))
        out = data([math.nan]*len(values))
        invoke(direct, x, y, out, depth)
        check(out, map(math.sqrt, values))
        for squared in (0, 1):
            z = data(products)
            invoke(finish, nx, ny, z, squared)
            check(z, values if squared else map(math.sqrt, values))
    batches = rows = cols = 1
    z = data([1.000001])
    invoke(finish, data([1]), data([1]), z, 0)
    assert z[0] == 0
    print(f"L2 distance and Gram epilogue passed {len(cases)} shapes and negative-roundoff clamp.")


def verify_projection(library, mlir=True):
    f32 = ctypes.c_float
    fp = ctypes.POINTER(f32)
    i64 = ctypes.c_int64
    kernel = library.SiluProjection
    kernel.argtypes = ([fp, fp, i64, i64, i64]*4 if mlir else [fp]*4) + [ctypes.c_int32]*3
    kernel.restype = None
    cases = [(0, 7, 5), (2, 7, 0), (3, 0, 9), (1, 1, 1), (1, 31, 7), (2, 33, 8),
             (3, 257, 9), (1, 1024, 16), (1, 1536, 17), (1, 1537, 129), (2, 2051, 5)]
    for rows, k, n in cases:
        def data(size, a, b):
            return (f32 * (size + 1))(*(((i * a + b) % 31 - 15) / 32 for i in range(size)), math.nan)
        x = data(rows*k, 19, 13)
        gate = data(n*k, 7, 11)
        up = data(n*k, 5, 23)
        out = (f32 * (rows*n + 16))(*([-999] * (rows*n + 16)))
        y = ctypes.cast(ctypes.byref(out, 32), fp)
        args = [x, gate, up, y]
        if mlir:
            args = [arg for buf, size in zip(args, (rows*k, n*k, n*k, rows*n))
                    for arg in (buf, buf, 0, size, 1)]
        kernel(*args, rows, k, n)
        for i in range(rows*n):
            def dot(weight):
                return sum(x[i//n*k+t] * weight[i%n*k+t] for t in range(k))
            g, u = dot(gate), dot(up)
            expected = g / (1 + math.exp(-g)) * u
            if not math.isclose(y[i], expected, abs_tol=2e-6, rel_tol=2e-6):
                raise SystemExit(f"SiluProjection {(rows,k,n)} [{i}] got {y[i]}, expected {expected}")
        if list(out[:8]) + list(out[-8:]) != [-999] * 16:
            raise SystemExit(f"SiluProjection {(rows,k,n)} overwrote a guard")
    print(f"SiluProjection passed {len(cases)} shapes, K tails and both guards.", flush=True)


def verify_mla(library, mlir=True):
    for interleaved in (False, True):
        verify_mla_layout(library, mlir, interleaved)


def verify_mla_layout(library, mlir, interleaved):
    f32 = ctypes.c_float
    fp = ctypes.POINTER(f32)
    i64 = ctypes.c_int64
    name = "MlaPrepareInterleaved" if interleaved else "MlaPrepare"
    kernel = getattr(library,name)
    kernel.argtypes = ([fp, fp, i64, i64, i64]*4 if mlir else [fp]*4) + [ctypes.c_int32]*5 + [f32]
    kernel.restype = None
    cases = ((1,1,1,2), (2,3,19,14), (1,32,32,8), (3,1,65,32), (2,5,256,128), (1,2,7,2050))
    for heads, seq, content, rotary in cases:
        rows, width, span = heads*seq, content + rotary, rotary//2
        n, size = rows*width, seq*span
        values = [0 if i // width == 0 and i % width < content else (i % 43 - 21) * .125 for i in range(n)]
        cs = (f32*size)(*(math.cos(i*.25) for i in range(size)))
        sn = (f32*size)(*(math.sin(i*.25) for i in range(size)))
        for normalize in (0,1):
            expected = []
            for row in range(rows):
                base = row * width
                prefix = values[base:base+content]
                scale = 1 / math.sqrt(sum(x*x for x in prefix) / content + 1e-6) if normalize else 1
                expected.extend(x * scale for x in prefix)
                for j in range(rotary):
                    at = row % seq * span + (j//2 if interleaved else j%span)
                    pos = base + content + j
                    if interleaved:
                        other = values[pos-1] if j%2 else -values[pos+1]
                    else:
                        other = -values[pos+span] if j < span else values[pos-span]
                    expected.append(values[pos]*cs[at] + other*sn[at])
            for inplace in (False, True):
                x = (f32*(n+2))(*values, -707, -707)
                output = x if inplace else (f32*(n+2))(*([-707]*(n+2)))
                args = [x, cs, sn, output]
                if mlir:
                    args = [p for buf, count in zip(args, (n,size,size,n)) for p in (buf,buf,0,count,1)]
                kernel(*args, rows, seq, rotary, content, normalize, 1e-6)
                for i, want in enumerate(expected):
                    if not math.isclose(output[i], want, rel_tol=1.5e-6, abs_tol=7e-7):
                        raise SystemExit(f"{name} {(rows,seq,content,rotary)} index {i}: got {output[i]}, expected {want}")
                assert output[n] == output[n+1] == -707
    print(f"{name} passed {len(cases)} shapes, query/key, in-place and guards.", flush=True)


def verify_rotary(library, mlir=True):
    for interleaved in (False, True):
        verify_rotary_layout(library, mlir, interleaved)


def verify_rotary_layout(library, mlir, interleaved):
    f32 = ctypes.c_float
    fp = ctypes.POINTER(f32)
    i64 = ctypes.c_int64
    name = "RotaryInterleaved" if interleaved else "Rotary"
    kernel = getattr(library,name)
    kernel.argtypes = ([fp, fp, i64, i64, i64]*4 if mlir else [fp]*4) + [ctypes.c_int32]*3
    kernel.restype = None
    cases = ((1,1,2), (2,3,14), (12,1,128), (12,5,128), (2,1,2048), (3,7,2050), (1,2,4110))
    for heads, seq, width in cases:
        rows = heads * seq
        n, span = rows * width, width//2
        size = seq * span
        values = [(i % 43 - 21) * .125 for i in range(n)]
        cs = (f32*size)(*(math.cos(i*.25) for i in range(size)))
        sn = (f32*size)(*(math.sin(i*.25) for i in range(size)))
        for inplace in (False, True):
            x = (f32*(n+2))(*values, -707, -707)
            output = x if inplace else (f32*(n+2))(*([-707]*(n+2)))
            args = [x, cs, sn, output]
            if mlir:
                args = [p for buf, count in zip(args, (n,size,size,n)) for p in (buf,buf,0,count,1)]
            kernel(*args, rows, seq, width)
            for i in range(n):
                row, j = divmod(i, width)
                at = (row%seq)*span + (j//2 if interleaved else j%span)
                if interleaved:
                    partner = values[i-1] if j%2 else -values[i+1]
                else:
                    partner = -values[i+span] if j < span else values[i-span]
                expected = values[i]*cs[at] + partner*sn[at]
                if not math.isclose(output[i], expected, rel_tol=1e-6, abs_tol=5e-7):
                    raise SystemExit(f"{name} {(rows,seq,width)} index {i}: got {output[i]}, expected {expected}")
            assert output[n] == output[n+1] == -707
    print(f"{name} passed {len(cases)} shapes, shared tables, in-place and guards.", flush=True)


def verify_indices(library, mlir=True):
    f32 = ctypes.c_float
    index = ctypes.c_int64
    fp = ctypes.POINTER(f32)
    ip = ctypes.POINTER(index)
    sizes = (1, 3, 31, 32, 33, 63, 65, 127, 129, 255, 256, 257, 1023, 1024, 1025, 2051, 151936)
    for name in ("RowArgMax", "RowArgMin", "RowMax", "RowMin", "RowMaxWithIndex", "RowMinWithIndex"):
        kernel = getattr(library, name)
        pair = name.endswith("WithIndex")
        indexed = name.startswith("RowArg") or pair
        dest = ip if indexed else fp
        kernel.argtypes = (([fp, fp, index, index, index, dest, dest, index, index, index]
                            if mlir else [fp, dest]) + [ctypes.c_int32] * 2
                           + (([fp, fp, index, index, index] if mlir else [fp]) if pair else []))
        kernel.restype = None
        for n in sizes:
            # Tie across warps, ties across chunks, all-infinite rows,
            # signed zero and a NaN arriving after another lane's later NaN.
            pivot = min(31, n-1)
            finite = [float((i*31) % 17 - 8) for i in range(n)]
            skew = finite.copy()
            skew[pivot] = skew[-1] = 17.0
            low = [-x for x in skew]
            unordered = skew.copy()
            unordered[n//2] = unordered[-1] = math.nan
            cases = [finite, skew, low, unordered, [-math.inf]*n, [math.inf]*n,
                     [(-0.0 if j%2 else 0.0) for j in range(n)],
                     [(0.0 if j%2 else -0.0) for j in range(n)]]
            rows = len(cases)
            data = (f32 * (rows*n))(*(v for row in cases for v in row))
            index_store = (index * (rows+6))(*([-3] * (rows+6)))
            value_store = (f32 * (rows+6))(*([-777] * (rows+6)))
            out = ctypes.cast(ctypes.byref(index_store, 3*ctypes.sizeof(index)), ip)
            values = ctypes.cast(ctypes.byref(value_store, 3*ctypes.sizeof(f32)), fp)
            y = out if indexed else values
            args = [data, data, 0, rows*n, 1, y, y, 0, rows, 1] if mlir else [data, y]
            extra = ([values, values, 0, rows, 1] if mlir else [values]) if pair else []
            kernel(*args, rows, n, *extra)
            extreme = max if "Max" in name else min
            for r, row in enumerate(cases):
                expected = n//2 if r == 3 else extreme(range(n), key=row.__getitem__)
                if indexed and out[r] != expected:
                    raise SystemExit(f"{name} n={n} row={r}: expected {expected}, got {out[r]}")
                if not indexed or pair:
                    a, b = row[expected], values[r]
                    if math.isnan(a) and math.isnan(b):
                        continue
                    if a != b or math.copysign(1, a) != math.copysign(1, b):
                        raise SystemExit(f"{name} n={n} row={r}: expected value {a}, got {b}")
            assert index_store[:3] == index_store[-3:] == [-3]*3
            assert value_store[:3] == value_store[-3:] == [-777]*3
        print(f"{name} passed {len(sizes)} widths, ties, NaNs, infinities and guards.", flush=True)


def verify_log_reductions(library, mlir=True):
    f32, i32, i64 = ctypes.c_float, ctypes.c_int32, ctypes.c_int64
    fp, ip = ctypes.POINTER(f32), ctypes.POINTER(i32)
    sizes = (1, 7, 32, 63, 129, 256, 257, 1024, 1025, 2051, 32000)
    for ce in (False, True):
        name = "RowCrossEntropy" if ce else "RowLogSumExp"
        kernel = getattr(library,name)
        kernel.restype = None
        kernel.argtypes = ([fp,fp,i64,i64,i64]*2 if mlir else [fp,fp]) + [i32,i32]
        if ce:
            kernel.argtypes += [ip,ip,i64,i64,i64] if mlir else [ip]
        for width in sizes:
            targets = (0,width-1,width//2,-1,width,width-1,0,0,width//2)
            rows = len(targets)
            indices = (i32*rows)(*targets)
            expected = []
            x = (f32*(width*rows))()
            for i,t in enumerate(targets):
                baseline = (1e6 if i == 1 else (i-4)*50) if ce else i-4
                row = [baseline + ((j*7)%23-11)*.125 for j in range(width)]
                if i == 2:
                    row[-1] += 14
                if i == 5 and width > 1024:
                    row[:1024] = [-math.inf]*1024
                if i == 6:
                    row = [-math.inf]*width
                if i == 7:
                    row[-1] = math.inf
                if i == 8:
                    row[t] = math.nan
                x[i*width:(i+1)*width] = row
                peak = max(row)
                if ce and not 0 <= t < width:
                    expected.append(0.)
                elif not math.isfinite(peak):
                    expected.append(math.nan if ce else peak)
                else:
                    log_sum = math.log(math.fsum(math.exp(a-peak) for a in row))
                    expected.append((peak - row[t] if ce else peak)+log_sum)
            output = (f32*(rows+2))(*([-707]*(rows+2)))
            args = [x,x,0,rows*width,1,output,output,0,rows,1] if mlir else [x,output]
            args.extend((rows,width))
            if ce:
                args.extend([indices,indices,0,rows,1] if mlir else [indices])
            kernel(*args)
            for i,want in enumerate(expected):
                if math.isnan(want) and math.isnan(output[i]):
                    continue
                if not math.isclose(want,output[i],rel_tol=3e-6,abs_tol=4e-6):
                    raise SystemExit(f"{name} width {width} row {i}: expected {want}, got {output[i]}")
            assert output[rows] == output[rows+1] == -707
        print(f"{name} passed {len(sizes)} widths, ignored labels, extreme logits and guards.",flush=True)


def verify_columns(library, mlir=True):
    f32, index, i32 = ctypes.c_float, ctypes.c_int64, ctypes.c_int32
    ptr = ctypes.POINTER(f32)
    for name in ("ColumnSum", "ColumnMean"):
        kernel = getattr(library,name)
        kernel.argtypes = ([ptr,ptr,index,index,index] if mlir else [ptr])*2+[i32,i32]
        kernel.restype = None if mlir else ctypes.c_int
        for rows,cols in ((0,0),(7,0),(1,1),(3,7),(5,31),(7,33),(2,65),(63,195),
                          (64,260),(3,1023),(2,1024),(17,1025),(9,2051),(11,8197)):
            n = rows*cols
            guard = [-193.]*13
            data = [((i*11)%93-46)/16 for i in range(n)]
            if cols>31:
                data[0] = math.nan
                data[n-2] = math.inf
                data[cols-1] = -math.inf
                if rows>1:
                    data[n-1] = math.inf
            source = (f32*(n+13))(*data,*guard)
            output = (f32*(cols+13))(*([-200.]*cols),*guard)
            if mlir:
                kernel(source,source,0,n,1,output,output,0,cols,1,cols,rows)
            else:
                if cols:
                    tail = ctypes.cast(ctypes.byref(source,4*(n-1)),ptr)
                    assert kernel(source,source,cols,rows)==1 and kernel(source,tail,cols,rows)==1
                    assert kernel(source,output,cols,0)==1 and kernel(source,output,2**30,2)==1
                    assert kernel(source,output,-1,1)==1 and kernel(source,output,1,-1)==1
                assert kernel(source,output,cols,rows)==0
            for i in range(cols):
                expected = sum(data[i::cols])/(rows if name=="ColumnMean" else 1)
                if math.isnan(expected):
                    assert math.isnan(output[i])
                else:
                    assert math.isclose(output[i],expected,abs_tol=1e-6,rel_tol=2e-6),(name,rows,cols,i,expected,output[i])
            assert list(source[-13:])==guard and list(output[-13:])==guard
    print("ColumnSum and ColumnMean passed 14 shapes including tails, NaNs, infinities and guards.")


def verify_rows(library, mlir=True):
    f32 = ctypes.c_float
    index = ctypes.c_int64
    pointer = ctypes.POINTER(f32)
    memref = [pointer, pointer, index, index, index]
    sizes = (1, 7, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257, 1023, 1024, 1025, 2051)
    for name in ("RowSum", "RowSumSquares", "RowMean", "RowProd", "RowSoftmax", "RowSafeSoftmax", "RowLogSoftmax"):
        kernel = getattr(library, name)
        kernel.restype = None
        kernel.argtypes = (memref * 2 if mlir else [pointer, pointer]) + [ctypes.c_int32] * 2
        for width in sizes:
            rows = 9
            n = rows * width
            x = (f32 * n)()
            expected = []
            for i in range(rows):
                base = (i - 4) * 500
                row = [base + (j % 13) - 6 for j in range(width)]
                row[-1 if i % 2 else 0] += 10
                if name == "RowSumSquares":
                    row = [((3*j + 23*i) % 41 - 20)/16 for j in range(width)]
                    if i == 3:
                        row[width//2] = math.nan
                    if i == 7:
                        row[-1] = -math.inf
                if name == "RowProd":
                    # Exact powers of two keep the result finite regardless
                    # of folding order. A few markers catch skipped tails.
                    row = [(-1.0 if (i+j) % 5 else 1.0) for j in range(width)]
                    row[(257*i) % width] *= 2.0
                    row[-1] *= 0.5 if i % 2 else 4.0
                    if i == 2:
                        row[width//2] = 0.0
                    if i == 7:
                        row[-1] = math.nan
                if "Softmax" in name and width > 1024:
                    if i == 1:
                        row[:1024] = [-math.inf] * 1024
                    if i == 2:
                        row[1024:] = [-math.inf] * (width - 1024)
                    if i == 3:
                        row[1024] = base + 20
                    if i == 4:
                        row = [-math.inf] * width
                    if i == 5:
                        row[-1] = math.inf
                    if i == 6:
                        row[0] = math.nan
                if "Softmax" in name:
                    if i == 4 or i == 7 or i == 8:
                        row = [-math.inf] * width
                    if i == 7:
                        row[width//2] = math.nan
                    if i == 8:
                        row[-1] = -float.fromhex("0x1.fffffep127")
                    if i == 5:
                        row[0] = math.inf
                x[i * width:(i + 1) * width] = row
                if name == "RowSum":
                    expected.append(sum(row))
                elif name == "RowSumSquares":
                    expected.append(sum(v*v for v in row))
                elif name == "RowMean":
                    expected.append(sum(row) / width)
                elif name == "RowProd":
                    expected.append(math.prod(row))
                else:
                    peak = max(row)
                    weights = [math.exp(v - peak) for v in row]
                    total = sum(weights)
                    if name == "RowSafeSoftmax" and all(x == -math.inf for x in row):
                        expected.extend([0.0] * width)
                    elif name in ("RowSoftmax", "RowSafeSoftmax"):
                        expected.extend(w / total for w in weights)
                    else:
                        expected.extend((v - peak) - math.log(total) for v in row)
            count = len(expected)
            guard = [-271.0] * 17
            y = (f32 * (count + len(guard)))(*([-999.0] * count + guard))
            if mlir:
                kernel(x, x, 0, n, 1, y, y, 0, count, 1, rows, width)
            else:
                kernel(x, y, rows, width)
            for i, value in enumerate(expected):
                if math.isnan(y[i]) and math.isnan(value):
                    continue
                if not math.isclose(y[i], value, rel_tol=3e-6, abs_tol=2e-5):
                    raise SystemExit(f"{name}[{i}] width {width} expected {value}, got {y[i]}")
            if list(y[count:]) != guard:
                raise SystemExit(f"{name} overwrote a guard at width {width}")
    print(f"Seven row operations passed {len(sizes)} widths with shifted logits and row guards.")


def project_attention(source, batches, heads, length, width, broadcast=False):
    """Represent a dense reference as a sequence-major window with poisoned gaps."""
    head = width + 3
    token = heads * head * 2
    batch = 0 if broadcast else (length + 5) * token
    origin = token + 7
    capacity = origin + (batches - 1) * batch + max(0, length - 1) * token + (heads - 1) * head + width
    backing = (ctypes.c_float * capacity)(*([math.nan] * capacity))
    for b in range(batches):
        for h in range(heads):
            for t in range(length):
                index = ((b * heads + h) * length + t) * width
                dst = origin + b * batch + h * head + t * token
                if broadcast and b:
                    source[index:index+width] = backing[dst:dst+width]
                else:
                    backing[dst:dst+width] = source[index:index+width]
    return backing, [origin, batch, head, token, capacity]


def verify_attention(kernel, mlir=True, strided=False, decode=False):
    f32, index = ctypes.c_float, ctypes.c_int64
    pointer = ctypes.POINTER(f32)
    kernel.restype = None
    memref = [pointer, pointer, index, index, index]
    kernel.argtypes = (memref * 4 if mlir else [pointer] * 4) + [ctypes.c_int32] * 7 + [f32]
    if strided:
        kernel.argtypes += [ctypes.c_int32] * 16
    shapes = [
        # H, group, L, S, key width, value width, causal
        (2, 1, 3, 9, 40, 32, 2), (6, 3, 4, 17, 11, 7, 2),
        (1, 1, 1, 0, 1, 1, 0), (1, 1, 3, 1, 33, 31, 1),
        (6, 3, 2, 5, 7, 9, 0), (6, 3, 3, 5, 7, 9, 1),
        (4, 2, 7, 3, 32, 64, 1), (2, 1, 2, 9, 255, 256, 0),
        (12, 6, 1, 7, 128, 128, 0), (1, 1, 1, 33, 256, 1, 0),
        (1, 1, 1, 128, 256, 256, 0), (2, 2, 1, 129, 17, 33, 0),
        (6, 3, 1, 131, 7, 11, 0), (2, 2, 1, 129, 16, 17, 1),
    ]
    if mlir:
        shapes.append((2, 2, 1, 1031, 33, 65, 0))
    if decode:
        shapes = [(12, 6, 1, 257, 128, 128, 0)]
    for shape in shapes:
        heads, groups, rows, keys, depth, width, causal = shape
        def data(size, step, modulus, denom):
            return (f32 * size)(*((i * step % modulus - modulus // 2) / denom for i in range(size)))
        q = data(heads * rows * depth, 13, 31, 8)
        k = data(heads // groups * keys * depth, 3, 37, 8)
        v = data(heads // groups * keys * width, 11, 41, 16)
        # A common shift that would overflow a naive implementation.
        if keys == 33:
            for i in range(len(q)):
                q[i] = 1
            for i in range(len(k)):
                k[i] += 128
        if keys == 129 and not causal:
            # Make a different shard dominate each head by hundreds of log units.
            for i in range(depth):
                q[i] = 1
                q[i+depth] = -1
            for i in range(len(k)):
                k[i] += 64 * ((i // depth) * 4 // keys - 2)
        size = heads * rows * width
        guard = [-1987.0] * 17
        out = (f32 * (size + len(guard)))(*([-999.0] * size + guard))
        args = [q, k, v, out]
        layout = []
        if strided:
            batches = 2 if (heads // groups) % 2 == 0 else 1
            kv_heads = heads // groups // batches
            layout = [kv_heads]
            for i, (h, length, channels) in enumerate(((heads // batches, rows, depth),
                                                        (kv_heads, keys, depth), (kv_heads, keys, width))):
                args[i], view = project_attention(args[i], batches, h, length, channels, broadcast=i == 1)
                layout.extend(view)
        if mlir:
            args = [x for buf in args for x in (buf, buf, 0, size if buf is out else len(buf), 1)]
        scale = f32(1 / math.sqrt(depth)).value
        kernel(*args, *shape, scale, *layout)
        for row in range(heads * rows):
            base = row // rows // groups * keys
            count = keys - rows + row % rows + 1 if causal == 2 else min(keys, row % rows + 1) if causal else keys
            logits = [scale * sum(q[row * depth + d] * k[(base + j) * depth + d] for d in range(depth))
                      for j in range(count)]
            peak = max(logits, default=0)
            weights = [math.exp(x - peak) for x in logits]
            denom = sum(weights) or 1
            for c in range(width):
                expected = sum(w * v[(base + j) * width + c] for j, w in enumerate(weights)) / denom
                actual = out[row * width + c]
                if not math.isclose(actual, expected, rel_tol=2e-5, abs_tol=6e-6):
                    raise SystemExit(f"Attention {shape} [{row},{c}] expected {expected}, got {actual}")
        if out[size:] != guard:
            raise SystemExit(f"Attention {shape} overwrote a guard")
    mode = "Strided" if strided else "Dense"
    if decode:
        print(f"{mode} GQA decode passed 12 query heads, 2 KV heads and 257 tokens.")
    else:
        print(f"{mode} online attention passed {len(shapes)} shapes including GQA, causal, empty KV and tails.")


CHANNELS = ("ChannelNorm", "ChannelEval", "ChannelGrad", "ChannelParamGrad")


def verify_channels(library, mlir=True):
    f32, index, i32 = ctypes.c_float, ctypes.c_int64, ctypes.c_int32
    ptr = ctypes.POINTER(f32)
    memref = [ptr, ptr, index, index, index]
    guard = [-1381.0] * 11
    # Every statistic is formed by a partition of the physical addresses.
    # This oracle does not invert the kernel's (row, j) indexing formula.
    shapes = [(3,4,1,0,3), (2,5,19,0,0), (3,6,137,0,2), (2,3,17,3,1),
              (2,6,31,2,3), (2,4,5,1,2), (1,3,2048,3,3), (1,2,2049,2,0),
              (2,3,257,0,3), (2,3,3,3,7), (2,4,1,4,3), (3,4,15,0,3)]
    for case, (n,c,s,groups,flags) in enumerate(shapes):
        count = n*c*s
        rows = n*groups if groups else c
        eps = 0.0 if flags & 4 else 0.002
        width = count // rows
        def buf(values):
            return (f32 * (len(values) + len(guard)))(*(values + guard))
        def empty(size):
            return buf([float("nan")]*size)
        def check(label, result, expected):
            if result[len(expected):] != guard:
                raise SystemExit(f"{label} {case} guard overwritten")
            for k, v in enumerate(expected):
                if not math.isclose(result[k],v,rel_tol=5e-5,abs_tol=6e-5):
                    raise SystemExit(f"{label} {case} at {k} expected {v}, got {result[k]}")
        def call(name, buffers, mode):
            kernel = getattr(library,name)
            kernel.restype = None
            kernel.argtypes = (memref if mlir else [ptr])*6 + [i32]*5 + [f32]
            args = buffers
            if mlir:
                args = [item for b in buffers for item in (b,b,0,len(b)-len(guard),1)]
            kernel(*args,n,c,s,groups,mode,eps)
        w = buf([(.5-i*.375) for i in range(c)])
        b = buf([(.25+i*.5) for i in range(c)])
        x = buf([7.0 if flags & 4 else ((i*7)%23-11)*.125 + (65536 if case==11 else 0) for i in range(count)])
        dy = buf([((i*13)%17-8)*.125 for i in range(count)])
        channel = [i//s % c for i in range(count)]
        stat = [i//s*groups//c if groups else channel[i] for i in range(count)]
        partition = [[] for _ in range(rows)]
        for i,t in enumerate(stat):
            partition[t].append(x[i])
        means = [math.fsum(row) / width for row in partition]
        variances = [math.fsum((a-m)**2 for a in row)/width for m,row in zip(means,partition)]
        mean, var, y = empty(rows), empty(rows), empty(count)
        call("ChannelNorm",[x,w,b,mean,var,y],flags)
        check("mean",mean,means)
        check("variance",var,variances)
        for fixed in (False,True):
            if fixed:
                if groups or case == 11:
                    continue
                mean = buf([.25-i*.75 for i in range(c)])
                var = buf([.5+i*.5 for i in range(c)])
                y = empty(count)
                call("ChannelEval",[x,w,b,mean,var,y],flags)
            inv = [0.0 if eps == 0 and v == 0 else 1/math.sqrt(v+eps) for v in var[:rows]]
            z = [(x[i]-mean[t])*inv[t] for i,t in enumerate(stat)]
            scale = [w[k] if flags & 1 else 1 for k in channel]
            shift = [b[k] if flags & 2 else 0 for k in channel]
            check("eval" if fixed else "train",y,[z[i]*scale[i]+shift[i] for i in range(count)])
            d = [dy[i]*scale[i] for i in range(count)]
            dsum, dot = [0.]*rows, [0.]*rows
            gw, gb = [0.]*c, [0.]*c
            for i,t in enumerate(stat):
                if not fixed:
                    dsum[t] += d[i]
                    dot[t] += d[i]*z[i]
                gw[channel[i]] += dy[i]*z[i]
                gb[channel[i]] += dy[i]
            dx, dw, db = empty(count), empty(c), empty(c)
            mode = flags + (8 if fixed else 0)
            call("ChannelGrad",[x,dy,w,mean,var,dx],mode)
            call("ChannelParamGrad",[x,dy,mean,var,dw,db],mode)
            check("dx",dx,[(d[i]-(dsum[t]+z[i]*dot[t])/width)*inv[t] for i,t in enumerate(stat)])
            check("dw",dw,gw)
            check("db",db,gb)
    print(f"ChannelNorm train/eval, dx, dw, db and guards passed {len(shapes)} layouts.")


MOMENTS = ("RowVarMean", "RowStdMean")


def verify_moments(library, mlir=True):
    f32, index, i32 = ctypes.c_float, ctypes.c_int64, ctypes.c_int32
    ptr = ctypes.POINTER(f32)
    memref = [ptr, ptr, index, index, index]
    widths = (1, 2, 17, 32, 33, 65, 127, 256, 513, 1536, 2048, 2049, 4113, 151936)
    guard = [-777.0] * 13
    rows = 3
    for name in MOMENTS:
        kernel = getattr(library, name)
        kernel.restype = None
        kernel.argtypes = (memref if mlir else [ptr]) * 3 + [i32] * 3
        for width in widths:
            # At this offset E[x*x]-E[x]**2 loses all the low-order bits.
            src = [3.5] * width + [65536 + (i % 11 - 5) / 64 for i in range(width)]
            src += [((i * 17) % 53 - 26) / 16 for i in range(width)]
            x = (f32 * len(src))(*src)
            for correction in (0, 1):
                stat = (f32 * (rows + len(guard)))(*([-999.] * rows + guard))
                avg = (f32 * (rows + len(guard)))(*([-999.] * rows + guard))
                args = (x, stat, avg)
                if mlir:
                    args = [arg for buf, size in zip(args, (len(src), rows, rows))
                            for arg in (buf, buf, 0, size, 1)]
                kernel(*args, rows, width, correction)
                if stat[rows:] != guard or avg[rows:] != guard:
                    raise SystemExit(f"{name} wrote past the output")
                for row in range(rows):
                    values = src[row * width:(row + 1) * width]
                    center = math.fsum(values) / width
                    ss = math.fsum((v - center) ** 2 for v in values)
                    expected = ss / (width - correction) if width > correction else math.nan
                    if name == "RowStdMean":
                        expected = math.sqrt(expected)
                    close = math.isnan(stat[row]) if math.isnan(expected) else math.isclose(
                        stat[row], expected, rel_tol=3e-4, abs_tol=2e-7)
                    if not close or not math.isclose(avg[row], center, rel_tol=1e-7, abs_tol=3e-6):
                        raise SystemExit(f"{name} width={width} correction={correction} row={row}: "
                                         f"got {stat[row]}, {avg[row]}, expected {expected}, {center}")
    print(f"Variance and std with mean passed both corrections at {len(widths)} widths.")


NORM_ARGS = {
    "RmsNormPlain": ("x", "y"),
    "RmsNorm": ("x", "weight", "y"),
    "LayerNormPlain": ("x", "y"),
    "LayerNormWeight": ("x", "weight", "y"),
    "LayerNorm": ("x", "weight", "bias", "y"),
    "AddRmsNorm": ("x", "residual", "weight", "sum", "y"),
}


def verify_norms(library, mlir=True):
    f32 = ctypes.c_float
    index = ctypes.c_int64
    pointer = ctypes.POINTER(f32)
    memref = [pointer, pointer, index, index, index]
    widths = (1, 17, 32, 33, 127, 259, 1536, 2048, 2049, 4113)
    rows, eps = 3, 1e-5
    for name, buffers in NORM_ARGS.items():
        kernel = getattr(library, name)
        kernel.restype = None
        kernel.argtypes = (memref if mlir else [pointer]) * len(buffers) + [ctypes.c_int32] * 2 + [f32]
        for width in widths:
            n = rows * width
            guard = [-1234.0] * 17
            data = {
                "x": (f32*n)(*((0 if i < width else ((i*17) % 53 - 26) / 16) for i in range(n))),
                "residual": (f32*n)(*((i%7 - 3) / 16 for i in range(n))),
                "weight": (f32*width)(*((i%5 - 1) / 4 for i in range(width))),
                "bias": (f32*width)(*((i%3 + 1) / 8 for i in range(width))),
                "sum": (f32*(n+len(guard)))(*([-777.0] * n + guard)),
                "y": (f32*(n+len(guard)))(*([-999.0] * n + guard)),
            }
            args = [data[key] for key in buffers]
            if mlir:
                args = [arg for buf in args for arg in (buf, buf, 0, min(n, len(buf)), 1)]
            kernel(*args, rows, width, eps)
            for row in range(rows):
                start = row * width
                x = data["x"][start:start+width]
                if "sum" in buffers:
                    x = [a + b for a, b in zip(x, data["residual"][start:start+width])]
                    if data["sum"][start:start+width] != x:
                        raise SystemExit(f"{name} residual mismatch at row {row} width {width}")
                mean = sum(x) / width if name.startswith("Layer") else 0
                scale = 1 / math.sqrt(sum((a-mean)**2 for a in x) / width + eps)
                for j, a in enumerate(x):
                    value = (a-mean) * scale
                    if "weight" in buffers:
                        value *= data["weight"][j]
                    if "bias" in buffers:
                        value += data["bias"][j]
                    actual = data["y"][start+j]
                    if not math.isclose(value, actual, rel_tol=4e-5, abs_tol=2e-5):
                        raise SystemExit(f"{name} width {width} [{row},{j}] expected {value}, got {actual}")
            if data["y"][n:] != guard or data["sum"][n:] != guard:
                raise SystemExit(f"{name} width {width} overwrote a guard")
    print(f"{len(NORM_ARGS)} feature normalizations passed {len(widths)} widths including decode and tails.")


def matrix_bits(value, dtype):
    if dtype == "f32":
        return value
    if dtype == "f16":
        return int.from_bytes(struct.pack("<e", value), "little")
    # All test values are finite. BF16 takes the high 16 bits of FP32,
    # rounding to the nearest representable value with ties to even.
    u = int.from_bytes(struct.pack("<f", value), "little")
    return (u + 0x7fff + ((u >> 16) & 1)) >> 16


MATRIX_LAYOUTS = (("", False, False), ("T", False, True),
                  ("LeftT", True, False), ("BothT", True, True))


def verify_matrix(kernel, mlir=True, dtype="f32", transposed=False, left_transposed=False):
    scalar = ctypes.c_float if dtype == "f32" else ctypes.c_uint16
    index = ctypes.c_int64
    pointer = ctypes.POINTER(scalar)
    memref = [pointer, pointer, index, index, index]
    kernel.argtypes = (memref * 3 if mlir else [pointer] * 3) + [ctypes.c_int32] * 3
    kernel.restype = None
    shapes = ((0, 3, 9), (2, 0, 9), (2, 3, 0), (1, 1, 1), (3, 5, 7), (1, 129, 63), (1, 0, 19), (1, 1536, 33),
              (15, 16, 17), (31, 15, 31), (32, 32, 32), (33, 17, 35),
              (37, 34, 1), (65, 48, 63), (97, 5, 66))
    for m, k, n in shapes:
        # Products are exact in FP32. An implementation that spills narrowed
        # partial sums into C will disagree on the longer contractions.
        left = [((i * 31) % 137 - 68) / 64 for i in range(m*k)]
        right = [((i * 41) % 133 - 66) / 64 for i in range(k*n)]
        a = (scalar * (m*k))(*(matrix_bits(x, dtype) for x in left))
        b = (scalar * (k*n))(*(matrix_bits(x, dtype) for x in right))
        if m == k == n:
            right, b = left, a
        guard = [matrix_bits(-9876.0, dtype)] * 19
        c = (scalar * (m*n + len(guard)))(*([matrix_bits(-999.0, dtype)] * (m*n) + guard))
        args = (a, b, c)
        if mlir:
            args = [arg for buf, size in zip(args, (m*k, k*n, m*n))
                    for arg in (buf, buf, 0, size, 1)]
        kernel(*args, m, k, n)
        for i in range(m*n):
            r, j = divmod(i, n)
            value = sum(left[p*m+r if left_transposed else r*k+p] *
                        right[j*k+p if transposed else p*n+j] for p in range(k))
            expected = matrix_bits(value, dtype)
            if c[i] != expected:
                raise SystemExit(f"Matmul {dtype} {m,k,n} [{i}] expected {expected}, got {c[i]}")
        if list(c[m*n:]) != guard:
            raise SystemExit(f"Matmul {dtype} {m,k,n} overwrote a guard")
    layout = ("T" if left_transposed else "N") + ("T" if transposed else "N")
    print(f"Matrix {layout} {dtype} passed {len(shapes)} shapes including tails and shared reads.")


def verify_broadcast_matrices(library, mlir=True, mma=False):
    # Use explicit (i,j) coordinates, independent of the lowered flattened
    # batch loop. Zeros broadcast against 1 to zero, not to max(0,1).
    cases = ((2,1,1,3,3,5,7), (1,3,2,1,1,33,35), (2,3,2,1,33,17,5),
             (2,1,2,3,2,0,4), (0,1,1,3,2,5,7), (2,1,1,0,2,3,4),
             (2,3,1,3,0,5,2), (2,1,1,3,3,5,0), (2,2,1,2,3,5,7))
    for suffix,dtype in (("", "f32"), ("Half","f16"), ("BFloat","bf16")):
        if mma and not suffix:
            continue
        scalar = ctypes.c_float if dtype == "f32" else ctypes.c_uint16
        ptr, index = ctypes.POINTER(scalar), ctypes.c_int64
        for layout,ta,tb in MATRIX_LAYOUTS:
            name = ("Mma" if mma else "") + "BroadcastMatmul" + layout + suffix
            fn = getattr(library,name)
            fn.argtypes = ([ptr,ptr,index,index,index]*3 if mlir else [ptr]*3) + [ctypes.c_int32]*7
            fn.restype = None if mlir else ctypes.c_int32
            for a0,a1,b0,b1,m,k,n in cases:
                outer = b0 if a0 == 1 else a0
                inner = b1 if a1 == 1 else a1
                size = outer*inner*m*n
                a = [(i*5%17-8)/8 for i in range(a0*a1*m*k)]
                b = [(i*7%13-6)/8 for i in range(b0*b1*k*n)]
                guard = [matrix_bits(-981,dtype)]*7
                x = (scalar*len(a))(*(matrix_bits(z,dtype) for z in a))
                y = (scalar*len(b))(*(matrix_bits(z,dtype) for z in b))
                out = (scalar*(size+7))(*([matrix_bits(-77,dtype)]*size+guard))
                args = [x,y,out]
                if mlir:
                    args = [v for z,l in zip(args,(len(a),len(b),size)) for v in (z,z,0,l,1)]
                elif k == 0:
                    args[:2] = [None,None]
                status = fn(*args,m,k,n,a0,a1,b0,b1)
                assert mlir or status == 0, (name,status)
                for i in range(outer):
                    for j in range(inner):
                        left = ((i%a0)*a1+j%a1)*m*k
                        right = ((i%b0)*b1+j%b1)*k*n
                        for r in range(m):
                            for c in range(n):
                                value = sum(a[left+(p*m+r if ta else r*k+p)] *
                                            b[right+(c*k+p if tb else p*n+c)] for p in range(k))
                                pos = ((i*inner+j)*m+r)*n+c
                                assert out[pos] == matrix_bits(value,dtype), (name,i,j,r,c,out[pos],value)
                assert list(out[size:]) == guard
            if not mlir:
                before = list(out)
                offset = ctypes.cast(ctypes.byref(y,ctypes.sizeof(scalar)),ptr)
                assert fn(x,y,offset,3,5,7,2,1,1,2) == 1
                for prefix in ((2,1,3,1),(1,3,2,2),(-1,2,1,1),(1,0,2,-1),
                               (65536,1,1,65536),(2147483647,1,1,1)):
                    assert fn(x,y,out,3,5,7,*prefix) == 1
                assert list(out) == before
        print(f"{'MMA ' if mma else ''}BroadcastMatmul {dtype} passed {len(cases)*len(MATRIX_LAYOUTS)} cases",flush=True)


def verify_batch_matrices(library, mlir=True, mma=False):
    verify_broadcast_matrices(library,mlir,mma)
    # The reference addresses operands independently. Check K=0, empty
    # broadcast, both singleton choices, transposed weights and MTP.
    cases = ((0,1,3,4,5), (1,0,3,4,5), (2,2,0,5,1), (2,1,2,0,3),
             (2,2,3,5,7), (1,3,1,33,35), (2,1,33,17,19), (1,4,1,64,256))
    for suffix, dtype in (("", "f32"), ("Half","f16"), ("BFloat","bf16")):
        if mma and not suffix:
            continue
        scalar = ctypes.c_float if dtype == "f32" else ctypes.c_uint16
        ptr, index = ctypes.POINTER(scalar), ctypes.c_int64
        for layout, left_t, transpose in MATRIX_LAYOUTS:
            name = ("Mma" if mma else "") + "BatchMatmul" + layout + suffix
            fn = getattr(library,name)
            fn.argtypes = ([ptr,ptr,index,index,index]*3 if mlir else [ptr]*3) + [ctypes.c_int32]*5
            fn.restype = None if mlir else ctypes.c_int32
            for left, right, m, k, n in cases:
                batches = right if left == 1 else left
                a = [(i*23%83-41)/32 for i in range(left*m*k)]
                b = [(i*17%71-35)/32 for i in range(right*k*n)]
                guard = [matrix_bits(-981,dtype)]*11
                x = (scalar*len(a))(*(matrix_bits(z,dtype) for z in a))
                y = (scalar*len(b))(*(matrix_bits(z,dtype) for z in b))
                size = batches*m*n
                output = (scalar*(size+11))(*([matrix_bits(-13,dtype)]*size+guard))
                data = [x,y,output]
                if mlir:
                    data = [v for z,l in zip(data,(len(a),len(b),size)) for v in (z,z,0,l,1)]
                status = fn(*data,m,k,n,left,right)
                assert mlir or status == 0
                for i in range(size):
                    batch, pos = divmod(i,m*n)
                    row, col = divmod(pos,n)
                    base0 = (batch%left)*m*k
                    base1 = (batch%right)*k*n
                    value = sum(a[base0+(p*m+row if left_t else row*k+p)] *
                                b[base1+(col*k+p if transpose else p*n+col)] for p in range(k))
                    expected = matrix_bits(value,dtype)
                    assert output[i] == expected, (name, left,right,m,k,n,i,output[i],expected)
                assert list(output[size:]) == guard
            if not mlir:
                assert fn(x,y,output,1,3,2,2,3) == 1
                assert fn(x,y,output,1,3,2,1,2147483647) == 1
                assert fn(x,y,ctypes.cast(ctypes.byref(y,6*ctypes.sizeof(scalar)),ptr),1,3,2,1,2) == 1
        print(f"{'MMA ' if mma else ''}BatchMatmul {dtype} passed {len(cases)*len(MATRIX_LAYOUTS)} cases including MTP and NN/NT/TN/TT",flush=True)


def verify_matrices(library, mlir=True, mma=False):
    for layout, left_t, right_t in MATRIX_LAYOUTS:
        for suffix, dtype in (("", "f32"), ("Half", "f16"), ("BFloat", "bf16")):
            if mma and not suffix:
                continue
            name = ("Mma" if mma else "") + "Matmul" + layout + suffix
            verify_matrix(getattr(library, name), mlir, dtype, right_t, left_t)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", choices=("cpu","nvidia","ascend","ascend-a2","ascend-a3"),
                        default="nvidia", help="Select the tile lowering before executing on the host")
    parser.add_argument("--llvm-bin", type=Path, help="Directory with mlir-opt, mlir-translate and clang")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-mlir-") as temp:
        verify_uniform(compile_ir(args, Path(temp), "TileUniform", ROOT / "tests/gpu/TileUniform.csxx"))
        verify_real(compile_ir(args, Path(temp), "TileReal", ROOT / "tests/gpu/TileReal.csxx"))
        verify(compile_ir(args, Path(temp), "GpuTile").AffineRelu)
        grouped = compile_ir(args, Path(temp), "GpuGroupedTiles")
        verify_grouped(grouped.GroupMix)
        verify_row_blend(grouped.RowBlend)
        verify_optimizer(compile_ir(args, Path(temp), "GpuOptimizer").AdamStep)
        library = compile_ir(args, Path(temp), "TorchMatmul")
        verify_recurrent(library)
        verify_training_updates(library)
        verify_quantized(library)
        verify_casts(library)
        verify_movement(library)
        verify_distance(library)
        verify_activations(library)
        verify_projection(library)
        verify_rotary(library)
        verify_mla(library)
        verify_columns(library)
        verify_rows(library)
        verify_log_reductions(library)
        verify_indices(library)
        verify_channels(library)
        verify_norms(library)
        verify_moments(library)
        verify_batch_matrices(library)
        verify_matrices(library)
        verify_attention(library.Attention)
        verify_attention(library.AttentionStrided, strided=True)


if __name__ == "__main__":
    main()
