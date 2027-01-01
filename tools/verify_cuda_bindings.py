#!/usr/bin/env python3
"""Check CSharpX imports against Clang's CUDA 12.6 host ABI and exercise each call.

This needs headers and a native C compiler, but does not load a device library.
Only a temporary copy of the runtime uses the generated test library.
"""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from verify_cuda_layout import FILES, ROOT

IMPORT = re.compile(
    r'\[DllImport\("cudart"(?:,\s*EntryPoint\s*=\s*"(\w+)")?\)\]\s*'
    r'(?:public|private|internal)\s+static\s+(?:unsafe\s+)?extern\s+(\w+)\s+(\w+)\s*\(([^)]*)\)\s*;'
)
THREAD_ALIASES = {
    "cudaThreadExit": "cudaDeviceReset",
    "cudaThreadSynchronize": "cudaDeviceSynchronize",
    "cudaThreadSetLimit": "cudaDeviceSetLimit",
    "cudaThreadGetLimit": "cudaDeviceGetLimit",
    "cudaThreadSetCacheConfig": "cudaDeviceSetCacheConfig",
    "cudaThreadGetCacheConfig": "cudaDeviceGetCacheConfig",
}
SYNTHESIZED = {"cudaCreateChannelDesc", *THREAD_ALIASES}
SCALARS = {"int": "int", "unsigned int": "uint", "float": "float", "double": "double",
           "unsigned long": "ulong", "unsigned long long": "ulong"}
ALIASES = {"cudaStreamAttrValue": "cudaLaunchAttributeValue",
           "cudaKernelNodeAttrValue": "cudaLaunchAttributeValue"}


def clang_api(cc, includes):
    command = [cc, "-isystem", includes, "-std=c11", "-x", "c",
               "-Xclang", "-ast-dump=json", "-fsyntax-only", "-"]
    source = ('#include <cuda_runtime_api.h>\n'
              '#if CUDART_VERSION != 12060\n#error This check targets CUDA 12.6\n#endif\n'
              '_Static_assert(sizeof(void*)==8 && sizeof(long)==8,"LP64 required");\n')
    tree = json.loads(subprocess.check_output(command, input=source, text=True, timeout=90))
    aliases, api = {}, {}
    for node in tree["inner"]:
        kind, name = node["kind"], node.get("name", "")
        if kind == "TypedefDecl":
            typ = node["type"]
            aliases[name] = typ.get("desugaredQualType", typ["qualType"])
        if kind == "FunctionDecl" and name.startswith("cuda"):
            result = node["type"]["qualType"].split("(", 1)[0].strip()
            params = [a["type"]["qualType"] for a in node.get("inner", []) if a["kind"] == "ParmVarDecl"]
            api[name] = (result, params)
    if len(api) != 303:
        raise SystemExit(f"expected 303 CUDART 12.6 exports, found {len(api)}")
    return aliases, api


def shape(typ, aliases):
    if typ in SCALARS:
        return SCALARS[typ]
    if "*" in typ:
        return "nint"
    if typ.startswith("enum "):
        return "int"
    if typ.startswith(("struct ", "union ")):
        return typ.split()[1]
    if typ in aliases and aliases[typ] != typ:
        return shape(aliases[typ], aliases)
    raise ValueError("unknown C type " + typ)


def managed_params(args):
    for arg in args.split(","):
        if not arg.strip():
            continue
        parts = arg.partition("=")[0].split()
        mode, typ = ("", parts[0]) if len(parts) == 2 else parts[:2]
        if mode not in ("", "ref", "out") or len(parts) not in (2, 3):
            raise ValueError("unexpected CSharpX parameter " + arg)
        yield mode, typ


def verify_types(name, native, cs, aliases):
    result, args = native
    ret, _, params = cs
    if shape(result, aliases) != ret or len(args) != len(params):
        raise ValueError(f"{name} signature mismatch: {native} vs {cs}")
    for i, (raw, (mode, typ)) in enumerate(zip(args, params)):
        c = raw
        if mode:
            if not c.endswith("*"):
                raise ValueError(f"{name} argument {i} is passed by value in C")
            if mode == "out" and c.startswith("const ") and c.count("*") == 1:
                raise ValueError(f"{name} argument {i} cannot be out")
            c = c[:-1].strip().removeprefix("const ")
            if c == "void" and name == "cudaGraphMemFreeNodeGetParams":
                # C spells the address of the output pointer as void *.
                c = "void *"
        expected = shape(c, aliases)
        actual = shape(typ, aliases) if typ in aliases else ALIASES.get(typ, typ)
        if expected != actual:
            raise ValueError(f"{name} argument {i}: {raw} vs {mode} {typ}")


def source_runtime(work, library):
    imports = {}
    for file in FILES:
        path = ROOT / "runtime" / "gpu" / (file + ".csxx")
        src = path.read_text()
        matches = IMPORT.findall(src)
        if len(matches) != src.count('[DllImport("cudart"'):
            raise ValueError("unparsed DllImport in " + file)
        for entry, ret, method, args in matches:
            key = entry or method
            if key in imports:
                raise ValueError(f"duplicate binding {key}")
            imports[key] = (ret, method, list(managed_params(args)))
        (work / path.name).write_text(src.replace('"cudart"', f'"{library}"'))
    return imports


def argument(name, raw, mode, typ, index):
    """Return the C expectation, CSharpX setup, actual argument and writeback check."""
    var = f"a{index}"
    if not mode and typ in ("nint", "ulong", "uint", "int"):
        number = {"nint": 0x100000000, "ulong": 0xE000000000000000,
                  "uint": 0xC0000000, "int": 0x5000}[typ] + index + 1
        literal = f"new IntPtr({number}L)" if typ == "nint" else str(number) + {
            "int": "", "uint": "U", "ulong": "UL"}[typ]
        return [f"assert((uint64_t){var} == {number}ULL);"], [], literal, []
    setup = [f"{typ} {var} = default;"]
    checks, after = [], []
    source, changed = 25 + index, 99 + index
    addr = var if mode else "&" + var
    size = "sizeof(*" + var + ")" if mode else "sizeof(" + var + ")"
    if mode and raw == "void *":
        size = "sizeof(void*)"
    if mode:
        checks.append(f"assert({var});")
    if mode != "out":
        setup.append(f"Fill((byte*)(&{var}),sizeof({typ}),{source});")
        checks.append(f"expect({addr},{size},{source},\"{name}\",{index});")
    if mode and not (raw.startswith("const ") and raw.count("*") == 1):
        checks.append(f"memset({var},{changed},{size});")
        after.append(f'Expect((byte*)(&{var}),sizeof({typ}),{changed},"{name} arg {index}");')
    return checks, setup, (mode + " " + var).strip(), after


def generate(imports, api, aliases):
    c = ["""#include <cuda_runtime_api.h>
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static void expect(const void *p, size_t n, unsigned char pattern, const char *symbol, int arg) {
    const unsigned char *s=p;
    for (size_t i=0; i<n; ++i) {
        if (s[i]!=pattern) {
            fprintf(stderr,"%s argument %d, byte %zu expected %u, got %u\\n",symbol,arg,i,pattern,s[i]);
            exit(2);
        }
    }
}"""]
    cs = ["""using System;
Cuda.VerifyImports();
Console.WriteLine("PASS");

public static partial class Cuda
{
    private static unsafe void Fill(byte* p,int size,int expected)
    {
        for (int i=0;i<size;i++) p[i]=(byte)expected;
    }
    private static unsafe void Expect(byte* p,int size,int expected,string message)
    {
        for (int i=0;i<size;i++) if (p[i]!=expected) throw new Exception(message);
    }"""]
    calls = []
    ids = {key: i for i, key in enumerate(sorted(imports))}
    for idx, public in enumerate([*sorted(imports), *THREAD_ALIASES]):
        name = THREAD_ALIASES.get(public, public)
        verify_types(public, api[public], imports[name], aliases)
        ret, method, params = imports[name]
        result, args = api[public]
        decl = ", ".join(f"{q} a{i}" for i, q in enumerate(args)) or "void"
        actual, setup, after = [], [], []
        body = [f"{result} {name}({decl}) {{"]
        for i, (raw, (mode, typ)) in enumerate(zip(args, params)):
            check, before, var, writeback = argument(public, raw, mode, typ, i)
            body += ["    " + line for line in check]
            setup += before
            actual.append(var)
            after += writeback
        status = (0x300000000 if ret == "nint" else 1100) + ids[name]
        body += [f"    return ({result}){status}ULL;", "}"]
        if name == public:
            c.extend(body)
        else:
            method = public
        value = f"new IntPtr({status}L)" if ret == "nint" else str(status)
        setup.append(f'if ({method}({", ".join(actual)}) != {value}) throw new Exception("{public} return");')
        cs += [f"    private static unsafe void Probe{idx}()", "    {"]
        cs += ["        " + line for line in setup + after]
        cs.append("    }")
        calls.append(f"        Probe{idx}();")
    cs.extend(["    internal static void VerifyImports()", "    {", *calls,
               "        var d = cudaCreateChannelDesc(1,2,3,4,2);",
               "        if (d.x!=1 || d.y!=2 || d.z!=3 || d.w!=4 || d.f!=2)",
               '            throw new Exception("cudaCreateChannelDesc");', "    }", "}"])
    return "\n".join(c) + "\n", "\n".join(cs) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--cuda-include", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    args = parser.parse_args()
    aliases, api = clang_api(args.clang, args.cuda_include)
    with tempfile.TemporaryDirectory(prefix="csxx-cudart-") as tmp:
        work = Path(tmp)
        library = work / ("libmock.dylib" if sys.platform == "darwin" else "libmock.so")
        imports = source_runtime(work, library)
        if set(api) ^ set(imports) != SYNTHESIZED or set(imports) - set(api):
            raise SystemExit(f"unexpected exports {sorted(set(imports) ^ (set(api)-SYNTHESIZED))}")
        c, cs = generate(imports, api, aliases)
        (work / "Program.csxx").write_text(cs)
        (work / "Probe.csxxproj").write_text(
            '<Project Sdk="CSharpX.Sdk"><PropertyGroup><DefineConstants>CSXX_NVIDIA</DefineConstants>'
            '</PropertyGroup></Project>\n')
        subprocess.run([args.clang, "-std=c11", "-isystem", args.cuda_include, "-shared", "-fPIC",
                        "-Werror", "-x", "c", "-", "-o", library], input=c, text=True,
                       check=True, timeout=90)
        print(f"PASS {len(imports)} preprocessed CUDA imports, {len(api)} host names", flush=True)
        for flags in ([], ["--release"]):
            result = subprocess.check_output([args.compiler, "run", work, *flags], text=True, timeout=180)
            if result.strip() != "PASS":
                raise SystemExit(f"unexpected result {result}")
            kind = "Release" if flags else "Debug"
            print(f"PASS {kind} {len(imports)} native calls, {len(THREAD_ALIASES)} thread aliases, 1 constructor",
                  flush=True)


if __name__ == "__main__":
    main()
