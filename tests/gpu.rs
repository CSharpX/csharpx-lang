use std::{fs, path::Path, process::Command};

fn gpu(action: &str, path: &Path, backend: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.args(["gpu", action])
        .arg(path)
        .args(["--backend", backend]);
    cmd
}

fn success(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?} failed: {out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn independent_blocks_preserve_3d_geometry_and_check_buffers_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuBlocks").join(file), root.join(file)).unwrap();
    }
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let buffers = &plan["block_plans"]["RotateAdd"];
        assert_eq!(buffers["staging_bytes"], 9216);
        assert_eq!(buffers["spans"]["1"]["access"], "read");
        assert_eq!(buffers["spans"]["2"]["access"], "write");
        assert!(
            buffers["spans"]["2"]["elements"]
                .as_str()
                .unwrap()
                .contains("v3_0_1")
        );
        assert!(
            buffers["spans"]["2"]["elements"]
                .as_str()
                .unwrap()
                .contains("v3_1 ?")
        );
        assert_eq!(
            plan["launch_abi"]["RotateAdd"]["effects"]["reads"],
            serde_json::json!([0, 1])
        );
        let code = success(&mut gpu("emit", root, backend));
        assert!(code.contains("csxx_span_mul(") && code.contains("ptr2 < end0"));
        if !backend.starts_with("ascend-a") {
            assert!(!code.contains("CsxxBlockWriter"));
            continue;
        }
        assert_eq!(plan["dispatch"]["RotateAdd"], "ascend-block-dma");
        assert!(!code.contains("serial_RotateAdd") && code.contains("io2.Flush();"));
        if backend == "ascend-a2" {
            let start = code.find("struct GpuDim ").unwrap();
            let stop = code.find("extern \"C\" int gpu_launch_RotateAdd(").unwrap();
            fs::write(root.join("blocks.hpp"), &code[start..stop]).unwrap();
            let model = root.join("model");
            let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
            success(
                Command::new(clang)
                    .args(["--driver-mode=g++", "-std=c++17", "-O2", "-Werror", "-I"])
                    .arg(root)
                    .arg("tests/gpu/blocks_model.cpp")
                    .arg("-o")
                    .arg(&model),
            );
            success(&mut Command::new(model));
        }
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "42 independent blocks and 84 padding elements passed\n"
    );
}

#[test]
fn optional_staged_ranges_use_the_same_launch_only_boolean_guard_on_all_backends() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("Optional.csxx");
    fs::write(
        &input,
        r#"
static unsafe class Kernels {
    public struct Shape { public int size; public bool narrow; }
    public static void Optional(int* x, int* dst, Shape p, bool extra, int stride) {
        BlockRead(x, (stride==0 && !p.narrow || extra && stride!=0) ? p.size : 0);
        BlockWrite(dst,p.size);
        int i = blockIdx.x*blockDim.x+threadIdx.x;
        if (i<p.size) dst[i] = (stride==0 && !p.narrow || extra && stride!=0) ? x[i] : 0;
    }
}
"#,
    )
    .unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &input, backend))).unwrap();
        let span = &plan["block_plans"]["Optional"]["spans"]["0"]["elements"];
        let guard = span
            .as_str()
            .unwrap_or_else(|| panic!("no range in {plan}"));
        for term in ["&&", "||", "!", "!= 0", "== 0"] {
            assert!(guard.contains(term), "{guard}");
        }
        success(&mut gpu("emit", &input, backend));
    }
}

#[test]
fn staged_blocks_reject_partial_contracts_escaping_pointers_and_invalid_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("Bad.csxx");
    let decl = "BlockRead(x,n); BlockWrite(y,n);";
    for (body, reason) in [
        (
            "BlockRead(x,n,0); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "windows must be a constant 1 or 2",
        ),
        (
            "BlockRead(x,n); BlockWrite(y,n,3); y[0]=x[0];".to_string(),
            "windows must be a constant 1 or 2",
        ),
        (
            "BlockRead(x,n,n); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "windows must be a constant 1 or 2",
        ),
        (
            "BlockWrite(y,n); y[0]=x[0];".to_string(),
            "missing BlockRead",
        ),
        (
            "BlockRead(x,n); BlockRead(x,n); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "duplicate",
        ),
        (
            "BlockRead(x,n++); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "invalid block extent",
        ),
        (
            "BlockRead(x,threadIdx.x); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "invalid block extent",
        ),
        (
            "BlockRead(x, n!=0 && threadIdx.x==0 ? n : 0); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "invalid block extent",
        ),
        (
            "BlockRead(x,n==0 || n++==0 ? n : 0); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "invalid block extent",
        ),
        (
            format!("if (n>0) {{ {decl} }} y[0]=x[0];"),
            "unconditional prefix",
        ),
        (format!("{decl} y[0]+=x[0];"), "write-only"),
        (format!("{decl} x[1]=x[0]; y[0]=x[0];"), "read-only"),
        (format!("{decl} float* p=x; y[0]=p[0];"), "direct indexed"),
        (format!("{decl} y[0]=Get(x);"), "direct indexed"),
        (
            "BlockRead(x,n); BlockUpdate(y,n); y[0]=x[0];".to_string(),
            "incompatible block effects",
        ),
        (
            "BlockUpdate(x,n); BlockWrite(y,n); y[0]=x[0];".to_string(),
            "incompatible block effects",
        ),
        (
            "BlockUpdate(x,n); BlockWrite(y,n); x[0]++; y[0]=Get(x);".to_string(),
            "direct indexed",
        ),
    ] {
        fs::write(&input,format!("static unsafe class Kernels {{ static float Get(float* x) => x[0]; public static void Bad(float* x, float* y, int n) {{ {body} }} }}")).unwrap();
        let result = gpu("emit", &input, "ascend-a2").output().unwrap();
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && message.contains(reason),
            "{body}: {message}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn private_arrays_preserve_aiv_address_spaces_through_helpers_and_temporaries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuScratch").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let cpp = success(&mut gpu("emit", root, backend));
        assert!(cpp.contains("private_0[4] = {};"));
        assert!(!cpp.contains("__shared__") && !cpp.contains("__ubuf__"));
        if backend != "ascend-a2" {
            continue;
        }
        let start = cpp.find("struct GpuDim").unwrap();
        let end = cpp.find("extern \"C\" int gpu_launch_").unwrap();
        fs::write(root.join("aiv_body.hpp"), &cpp[start..end]).unwrap();
        let model = root.join("reference");
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
        success(
            Command::new(clang)
                .args(["-std=c++17", "-Werror", "-O2", "-I"])
                .arg(root)
                .arg("tests/gpu/aiv_scratch.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(model));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Private arrays and helper aliases passed\n"
    );
}

#[test]
fn aiv_address_inference_separates_instantiations_and_rejects_mixed_slots() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    let source = |body: &str| {
        format!(
            r#"static unsafe class Kernels {{
    public static void Copy(int* data, int n) {{
        int* p = stackalloc int[4];
        int* g = data;
        {body}
    }}
    static int* Pick(int* a, int* b, bool first) => first ? a : b;
    static int* Indirect(int* a, int* b) => Pick(a, b, false);
}}"#
        )
    };
    for example in [
        "g = p;",
        "int scalar = 1; g = &scalar;",
        "int* cursor = n == 1 ? g : p;",
        "long distance = g - p;",
        "int* cursor = Indirect(p,g);",
        "int* cursor = g; int* next = cursor; while (n-- > 0) { cursor = next; next = p; }",
    ] {
        fs::write(&file, source(example)).unwrap();
        let result = gpu("check", &file, "ascend-a2").output().unwrap();
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success()
                && error.contains("AIV address space conflict")
                && error.contains("Private")
                && error.contains("Global")
                && error.contains("Kernels.csxx:5:"),
            "{example}: {error}"
        );
    }
    fs::write(
        &file,
        source("int* a = Indirect(p, p+1); int* b = Indirect(g, g+1); *b = *a;"),
    )
    .unwrap();
    let code = success(&mut gpu("emit", &file, "ascend-a2"));
    assert!(code.contains("int32_t* v4;"));
    assert!(code.contains("volatile __gm__ int32_t* v5;"));
    // NVIDIA permits generic address-space joins on the same device.
    fs::write(&file, source("int* cursor = n == 1 ? g : p; *cursor = n;")).unwrap();
    success(&mut gpu("check", &file, "nvidia"));
}

#[test]
fn address_taken_locals_are_private_and_may_vary_after_calls() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    let source = |after: &str| {
        format!(
            r#"static unsafe class Kernels {{
    static int Read(int* p) => *p;
    static int* Alias(int* p) => p;
    static void Set(int* p) {{ *Alias(p) = threadIdx.x; }}
    public static void Local(int* output) {{
        int flag = 0;
        {after}
        output[threadIdx.x] = flag;
    }}
}}"#
        )
    };
    fs::write(&file, source("Set(&flag);")).unwrap();
    let aiv = success(&mut gpu("emit", &file, "ascend-a2"));
    assert!(aiv.contains("(&v1)"));
    fs::write(
        &file,
        source("int before = Read(&flag); if (flag == 0) __syncthreads();"),
    )
    .unwrap();
    for backend in ["nvidia", "ascend"] {
        success(&mut gpu("check", &file, backend));
    }
    fs::write(&file, source("Set(&flag); if (flag != 0) __syncthreads();")).unwrap();
    for backend in ["nvidia", "ascend"] {
        let result = gpu("check", &file, backend).output().unwrap();
        assert!(
            !result.status.success()
                && String::from_utf8_lossy(&result.stderr).contains("possibly divergent"),
            "{backend} {result:?}"
        );
    }
}

#[test]
fn same_source_emits_native_launches_and_rejects_unsupported_operations() {
    let sum = Path::new("examples/GpuReduction/Kernels.csxx");
    let cuda = success(&mut gpu("emit", sum, "nvidia"));
    let ascend = success(&mut gpu("emit", sum, "ascend"));
    for text in [&cuda, &ascend] {
        assert!(text.contains("__global__ void gpu_Sum("));
        assert!(text.contains("threadIdx.x"));
        assert!(text.contains("gpu_Sum<<<dim3("));
        assert!(text.contains("extern \"C\" int gpu_launch_Sum("));
    }
    assert!(cuda.contains("__shared__ int32_t"));
    assert!(cuda.contains("__syncthreads()"));
    assert!(cuda.contains("atomicAdd("));
    assert!(cuda.contains("cudaGetLastError()"));
    assert!(ascend.contains("__ubuf__ int32_t"));
    assert!(ascend.contains("asc_syncthreads()"));
    assert!(ascend.contains("asc_atomic_add("));
    assert!(ascend.contains("aclrtGetLastError("));

    let aiv = success(&mut gpu("emit", sum, "ascend-a2"));
    assert!(aiv.contains("csxx_aiv::field<int32_t>(storage + 0)"));
    assert!(aiv.contains("csxx_grid_add_int("));
    let add = Path::new("examples/GpuVectorAdd/Kernels.csxx");
    let a2 = success(&mut gpu("emit", add, "ascend-a2"));
    assert!(a2.contains("__global__ __vector__ void serial_Add("));
    assert!(a2.contains("serial_Add<<<1, 0, stream>>>"));
    assert!(a2.contains("asc_dcci_entire_out()"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn integer_intrinsics_match_wide_arithmetic_and_preserve_float_bits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("tests/gpu/IntegerOps.csxx");
    let fp64 = Path::new("tests/gpu/DoubleBits.csxx");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    let cuda = success(&mut gpu("emit", source, "nvidia"));
    assert!(cuda.contains("__popcll(") && cuda.contains("__mul64hi("));
    success(&mut gpu("check", fp64, "nvidia"));
    let nested = root.join("Nested.csxx");
    fs::write(&nested,
        "static unsafe class Kernels { public static void F(long* x) { x[0]=__double_as_longlong(__longlong_as_double(x[0])); } }"
    ).unwrap();
    for target in ["ascend", "ascend-a2", "ascend-a3"] {
        for input in [&nested as &Path, fp64] {
            let device = success(&mut gpu("emit", input, target));
            assert!(device.contains("csxx_i_double_as_longlong("));
            assert!(!device.contains("gpu_CsxxF64"));
        }
    }
    for backend in ["cpu", "ascend", "ascend-a2", "ascend-a3"] {
        let code = success(&mut gpu("emit", source, backend));
        let (mut device, mode) = match backend {
            "cpu" => {
                let double = success(&mut gpu("emit", fp64, backend));
                let start = double.find("static void gpu_DoubleBits(").unwrap();
                (code + &double[start..], "-DHOST_EXECUTOR")
            }
            _ => {
                let simt = backend == "ascend";
                let start = code
                    .find(if simt {
                        "#define CSXX_INT_INLINE"
                    } else {
                        "struct GpuDim"
                    })
                    .unwrap();
                let end = code.find("extern \"C\" int gpu_launch_IntegerOps").unwrap();
                (
                    code[start..end].to_owned(),
                    if simt { "-DMODEL_SIMT" } else { "-DMODEL_AIV" },
                )
            }
        };
        device.push('\n');
        fs::write(root.join("integer_generated.hpp"), device).unwrap();
        let model = root.join("integer_ops");
        success(
            Command::new(&clang)
                .args(["-std=c++17", "-Werror", "-O2", "-pthread", mode, "-I"])
                .arg(root)
                .arg("tests/gpu/integer_ops.cpp")
                .arg("-o")
                .arg(&model),
        );
        assert_eq!(
            success(&mut Command::new(&model)),
            "integer intrinsics passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn aiv_math_propagates_workspace_through_nested_helpers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("tests/gpu/AivMath.csxx");
    for backend in ["cpu", "nvidia", "ascend", "ascend-a3"] {
        success(&mut gpu("check", source, backend));
    }
    let code = success(&mut gpu("emit", source, "ascend-a2"));
    assert_eq!(code.matches("pipe.InitBuffer(math, 64)").count(), 1);
    assert_eq!(code.matches("pipe.InitBuffer(advanced, 32768)").count(), 1);
    let start = code.find("struct GpuDim").unwrap();
    let end = code.find("extern \"C\" int gpu_launch_Math").unwrap();
    let mut device = code[start..end].to_owned();
    let rest = code[end..].find("\n}\n").unwrap() + end + 3;
    let copy = code.find("extern \"C\" int gpu_launch_Copy").unwrap();
    device.push_str(&code[rest..copy]);
    device.push_str(&code[code[copy..].find("\n}\n").unwrap() + copy + 3..]);
    fs::write(root.join("aiv_body.hpp"), device).unwrap();
    let model = root.join("aiv_math");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    for contract in ["-ffp-contract=off", "-ffp-contract=fast"] {
        success(
            Command::new(&clang)
                .args(["-std=c++17", "-Werror", "-O2", contract, "-I"])
                .arg(root)
                .arg("tests/gpu/aiv_math.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(&model));
    }
}

#[test]
fn scalar_aiv_remainders_need_no_vector_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Mod.csxx");
    for expr in [
        "return a % b;",
        "a %= b; return a;",
        "return remainderf(a,b);",
        "return nearbyintf(a);",
        "return cbrtf(a)+atan2f(a,b)+atanf(b)+logbf(b)+ldexpf(a,2)+scalbnf(b,-1);",
    ] {
        fs::write(
            &source,
            format!(
                "static unsafe class Kernels {{
            static float Compute(float a, float b) {{ {expr} }}
            public static void Run(float* p) {{ p[2] = Compute(p[0],p[1]); }}
        }}"
            ),
        )
        .unwrap();
        for target in ["ascend-a2", "ascend-a3"] {
            let code = success(&mut gpu("emit", &source, target));
            assert!(code.contains("inline float csxx_aiv_fmodf("));
            assert!(!code.contains("AscendC::TPipe"));
            assert!(!code.contains("kernel_operator.h"));
        }
    }
    fs::write(
        &source,
        "static unsafe class Kernels { public static void Run(float* p) { p[0] = tanf(p[1]); } }",
    )
    .unwrap();
    let code = success(&mut gpu("emit", &source, "ascend-a2"));
    assert_eq!(code.matches("pipe.InitBuffer(math, 64)").count(), 1);
    assert_eq!(code.matches("pipe.InitBuffer(advanced, 32768)").count(), 1);
}

#[test]
fn invalid_kernels_fail_before_emission() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("Bad.csxx");
    for (stmt, error) in [
        ("int* s = SharedInt(n);", "constant length"),
        ("int* s = SharedInt(0);", "48 KiB"),
        (
            "int* s = SharedInt(12000); float* t = SharedFloat(512);",
            "48 KiB",
        ),
        ("int i = checked(n + 1);", "checked+"),
    ] {
        fs::write(
            &input,
            format!("static unsafe class Kernels {{ public static void Bad(int n) {{ {stmt} }} }}"),
        )
        .unwrap();
        let out = gpu("emit", &input, "nvidia").output().unwrap();
        let diagnostic = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{stmt}: {out:?}"
        );
        assert!(
            diagnostic.contains(error) && diagnostic.contains("Bad.csxx:"),
            "{stmt}: {diagnostic}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn aiv_exclusive_grid_checks_entry_ownership_and_atomic_old_values() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Kernels.csxx", "Program.csxx"] {
        fs::copy(
            Path::new("examples/GpuGridAtomics").join(file),
            root.join(file),
        )
        .unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let code = success(&mut gpu("emit", root, backend));
        if backend == "nvidia" || backend == "ascend" {
            assert!(code.contains(if backend == "nvidia" {
                "atomicAdd("
            } else {
                "asc_atomic_add("
            }));
            assert!(!code.contains("csxx_grid_add_float"));
            continue;
        }
        assert!(code.contains("csxx_grid_add_float(") && !code.contains("partitioned_Run"));
        let start = code.find("struct GpuDim").unwrap();
        let end = code.find("extern \"C\" int gpu_launch_Run").unwrap();
        fs::write(root.join("aiv_body.hpp"), &code[start..end]).unwrap();
        let model = root.join("model");
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
        success(
            Command::new(clang)
                .args(["-std=c++17", "-O2", "-Werror", "-I"])
                .arg(root)
                .arg("tests/gpu/aiv_atomic.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(model));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Exclusive atomics passed 4099 tickets and 22 overloads\n"
    );
    let probe = root.join("Bad.csxx");
    for (prefix, helper, reason) in [
        ("p[0] = 1;", "", "cross-grid atomics"),
        ("", "GridExclusive();", "start of a public kernel"),
        (
            "if (threadIdx.x == 0) GridExclusive();",
            "",
            "start of a public kernel",
        ),
        (
            "GridExclusive(); GridExclusive();",
            "",
            "start of a public kernel",
        ),
    ] {
        fs::write(
            &probe,
            format!(
                "static unsafe class Kernels {{
            static void Update(int* p) {{ {helper} atomicAdd(p,1); }}
            public static void Owner(int* p) {{ GridExclusive(); Update(p); }}
            public static void Run(int* p) {{ {prefix} Update(p); }}
        }}"
            ),
        )
        .unwrap();
        let result = gpu("check", &probe, "ascend-a2").output().unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(reason),
            "{result:?}"
        );
    }
}

#[test]
fn atomic_transitions_and_bool_arguments() {
    let root = Path::new("examples/GpuAtomics");
    for (backend, cas, fence) in [
        ("nvidia", "atomicCAS(", "__threadfence_block()"),
        ("ascend", "asc_atomic_cas(", "asc_threadfence_block()"),
    ] {
        let output = success(&mut gpu("emit", root, backend));
        assert!(output.contains(cas));
        assert!(output.contains(fence));
        assert!(output.contains("int32_t v2)"));
        assert!(output.contains("(v2 != 0)"));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    // This particular example requires a SIMT backend.
    if matches!(backend.as_str(), "cpu" | "nvidia" | "ascend") {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Program.csxx", "Kernels.csxx"] {
            fs::copy(root.join(name), dir.path().join(name)).unwrap();
        }
        assert_eq!(
            success(gpu("run", dir.path(), &backend).arg("--release")),
            "Histogram and atomics passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn double_precision_preserves_literals_and_identifies_software_arithmetic() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
static unsafe class Kernels {
    public static void Precision(double* data, double factor, bool useFactor) {
        double value = 16777217.0;
        data[0] = (value % 2.0) + (useFactor ? factor : 0.0);
    }
}"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
Cuda.Check(Cuda.cudaMalloc(out nint memory, 8UL));
try {
    Cuda.Check(Kernels.Precision(1, 1, memory, 0.25, true));
    unsafe {
        double* values = (double*)memory;
        if (values[0] != 1.25) throw new Exception("Precision loss");
    }
    Console.WriteLine("ok");
} finally { Cuda.cudaFree(memory); }
"#,
    )
    .unwrap();
    for backend in ["ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let code = success(&mut gpu("emit", root, backend));
        assert!(code.contains("0x4170000010000000ull"));
        assert!(code.contains("gpu_CsxxF64Rem(") && code.contains("gpu_CsxxF64Add("));
        assert!(!code.contains("gpu_CsxxF64Div(") && !code.contains("gpu_CsxxF64Mul("));
        assert!(code.contains("double* v0, double v1, int32_t v2"));
        assert!(code.contains("reinterpret_cast<uint64_t*>(v0), __builtin_bit_cast(uint64_t, v1)"));
    }
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        assert_eq!(
            plan["launch_abi"]["Precision"]["software_fp64"],
            backend.starts_with("ascend")
        );
    }
    let cuda = success(&mut gpu("emit", root, "nvidia"));
    assert!(cuda.contains("16777217.0") && cuda.contains("fmod("));
    assert_eq!(success(&mut gpu("run", root, "cpu")), "ok\n");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn reference_executor_preserves_indices_order_and_barriers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
static unsafe class Kernels {
    static int Pair(int a, int b) => a * 10 + b;
    static void Barrier() { __syncthreads(); }
    public static void Work(int* data) {
        int block = (blockIdx.z * gridDim.y + blockIdx.y) * gridDim.x + blockIdx.x;
        int lane = (threadIdx.z * blockDim.y + threadIdx.y) * blockDim.x + threadIdx.x;
        int* scratch = SharedInt(8);
        int i = lane;
        scratch[lane] = Pair(i++, i);
        Barrier();
        data[block * 8 + lane] = 100 * block + scratch[7 - lane];
    }
    public static void Diverge() { if (threadIdx.x > 0) Barrier(); }
    public static void Update(int* data) {
        int i = 1;
        int old = atomicAdd(&data[i++], 9);
        data[3] = old;
        data[4] = i;
    }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
Cuda.Check(Cuda.cudaMalloc(out nint data, 256UL));
try {
    var cube = new Dim3(2, 2, 2);
    Cuda.Check(Kernels.Work(cube, cube, data));
    for (int i = 0; i < 64; i++) {
        int expected = (i / 8) * 100 + (7 - i % 8) * 11 + 1;
        if (Marshal.ReadInt32(data, i * 4) != expected) throw new Exception("Wrong index");
    }
    if (Kernels.Work(2, 0, data) != 9) throw new Exception("Invalid block");
    if (Kernels.Work(65536, 8, data) != 9) throw new Exception("Invalid grid");
    if (Kernels.Diverge(1, 8) != 719) throw new Exception("Barrier mismatch");
    Cuda.Check(Kernels.Update(1, 1, data));
    if (Marshal.ReadInt32(data, 4) != 76 || Marshal.ReadInt32(data, 12) != 67 ||
        Marshal.ReadInt32(data, 16) != 2) throw new Exception("Pointer index evaluation");
    Console.WriteLine("ok");
} finally { Cuda.cudaFree(data); }
"#,
    )
    .unwrap();
    assert_eq!(success(&mut gpu("run", root, "cpu")), "ok\n");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn reduce_non_multiple_length_and_never_fallback_to_cpu() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(
            Path::new("examples/GpuReduction").join(name),
            root.join(name),
        )
        .unwrap();
    }
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Sum: 503506\n"
    );
    for (backend, variable) in [("nvidia", "CSXX_NVCC"), ("ascend", "CSXX_BISHENG")] {
        let out = gpu("run", root, backend)
            .env(variable, root.join("missing"))
            .output()
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(variable),
            "{out:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn prepare_torch_project(root: &Path) {
    let library = Path::new("libraries/TorchSharp/TorchSharp.csxxproj")
        .canonicalize()
        .unwrap();
    // Use a relative reference so that paths with spaces remain ordinary XML.
    let module = root.join("Lib");
    fs::create_dir(&module).unwrap();
    for file in fs::read_dir(library.parent().unwrap()).unwrap() {
        let path = file.unwrap().path();
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("csxx" | "csxxproj")
        ) {
            fs::copy(&path, module.join(path.file_name().unwrap())).unwrap();
        }
    }
    fs::write(
        root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><ItemGroup>
        <ProjectReference Include="Lib/TorchSharp.csxxproj"/>
    </ItemGroup></Project>"#,
    )
    .unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn torch_broadcast_matmul_submits_one_product_per_contraction() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    prepare_torch_project(root);
    fs::copy(
        "examples/TorchBatchBroadcast/Program.csxx",
        root.join("Program.csxx"),
    )
    .unwrap();
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    let trace = gpu("run", root, &backend)
        .args(["--release", "--trace-launches"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&trace.stderr);
    assert!(trace.status.success(), "{log}");
    assert_eq!(
        String::from_utf8_lossy(&trace.stdout),
        "Broadcast matmul passed (126 outputs, 150 gradients)\n"
    );
    let forward = log
        .split_once("CSXX_PRODUCT_BEGIN")
        .unwrap()
        .1
        .split_once("CSXX_PRODUCT_END")
        .unwrap()
        .0;
    let launches = |s: &str| {
        s.lines()
            .filter(|line| line.starts_with("CSXX_GPU_LAUNCH|"))
            .count()
    };
    assert_eq!(launches(forward), 1, "{log}");
    let products: Vec<_> = log
        .lines()
        .filter_map(|s| s.strip_prefix("CSXX_GPU_LAUNCH|"))
        .filter(|s| s.contains("Matmul"))
        .collect();
    assert_eq!(
        products,
        [
            "BroadcastMatmul|0",
            "BroadcastMatmulT|0",
            "BroadcastMatmulLeftT|0"
        ],
        "{log}"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchBatchHistory.csxx"),
    )
    .unwrap();
    let history = gpu("run", root, &backend)
        .args(["--release", "--trace-launches"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&history.stderr);
    assert!(history.status.success(), "{log}");
    assert_eq!(
        String::from_utf8_lossy(&history.stdout),
        "Batch history passed\n"
    );
    assert_eq!(
        log.lines()
            .filter(|s| *s == "CSXX_GPU_LAUNCH|BroadcastMatmulDouble|0")
            .count(),
        1,
        "{log}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn torch_device_dispatch_handles_partial_tiles_and_shared_operands() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    prepare_torch_project(root);
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static TorchSharp.torch;
var x = zeros(17, 19);
var y = zeros(19, 23);
for (int i = 0; i < x.values.Length; i++) x.values[i] = i % 11 - 5;
for (int i = 0; i < y.values.Length; i++) y.values[i] = i % 7;
var p = matmul(x, y);
for (int i = 0; i < 17; i++)
    for (int j = 0; j < 23; j++) {
        float sum = 0.0f;
        for (int k = 0; k < 19; k++) sum += x.GetValue(i,k) * y.GetValue(k,j);
        if (p.GetValue(i,j) != sum) throw new Exception("Partial tile");
    }
var s = tensor(new float[] {1, 2, 3, 4}, 2, 2);
if (matmul(s, s).GetValue(1,1) != 22) throw new Exception("Input reuse");
Console.WriteLine("ok");
"#,
    )
    .unwrap();
    for backend in ["nvidia", "ascend", "ascend-a2"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert!(
        matches!(
            backend.as_str(),
            "cpu" | "nvidia" | "ascend" | "ascend-a2" | "ascend-a3"
        ),
        "unknown CSXX_TEST_GPU backend {backend}"
    );
    assert_eq!(success(gpu("run", root, &backend).arg("--release")), "ok\n");

    // Also exercise the user's program on the selected backend. Each program
    // runs in its own process, as it would for an ordinary csxx gpu run.
    fs::copy(
        "examples/TorchMatmul/Program.csxx",
        root.join("Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "matmul: 1024 x 1024\n"
    );
    fs::copy(
        "examples/TorchTrain/Program.csxx",
        root.join("Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "SGD: 24 steps, y = 2x - 1\n"
    );
}

#[test]
fn launch_effects_follow_pointer_origins_through_loops_calls_and_atomics() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    fs::write(
        &file,
        r#"static unsafe class Kernels {
        static int* Select(bool pick,int* a,int* b) => pick ? a : b + 1;
        static int* Advance(int* source) { source++; return source; }
        static void Write(int* target,int value) { target[0] = value; }
        static int Fetch(int* source) => source[0];
        public static void Chain(int* first,int* second,int* third,int* dest,int* ignored,int n) {
            int* p = first;
            int* q = second;
            for (int i = 0; i < n; i++) {
                Write(Advance(dest),Fetch(p));
                p = q;
                q = Advance(third);
            }
            int* scratch = stackalloc int[3];
            Write(Select(n>0,scratch,scratch+1),1);
            if (ignored == null) Write(dest,Fetch(scratch));
        }
        public static void Conditional(int* x,int* y,int* index,bool pick) {
            *Select(pick,x,y) += index[0];
        }
        public static void Reverse(int* x,int* index,int value) {
            *(index[0] + x) = value;
        }
    }"#,
    )
    .unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let abi = &plan["launch_abi"];
        assert_eq!(
            abi["Chain"]["effects"]["reads"],
            serde_json::json!([0, 1, 2])
        );
        assert_eq!(abi["Chain"]["effects"]["writes"], serde_json::json!([3]));
        assert_eq!(
            abi["Conditional"]["effects"]["reads"],
            serde_json::json!([0, 1, 2])
        );
        assert_eq!(
            abi["Conditional"]["effects"]["writes"],
            serde_json::json!([0, 1])
        );
        assert_eq!(abi["Reverse"]["effects"]["reads"], serde_json::json!([1]));
        assert_eq!(abi["Reverse"]["effects"]["writes"], serde_json::json!([0]));
    }
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value = serde_json::from_str(&success(&mut gpu(
            "plan",
            Path::new("examples/GpuReduction"),
            backend,
        )))
        .unwrap();
        let sum = &plan["launch_abi"]["Sum"]["effects"];
        assert_eq!(sum["reads"], serde_json::json!([0, 1]));
        assert_eq!(sum["writes"], serde_json::json!([1]));
        assert_eq!(sum["atomics"], serde_json::json!([1]));
        assert_eq!(sum["block_sync"], true);
    }
}

fn compare_tile_mlir(backend: &str, expected: &str, actual: &str, expand_math: bool) {
    let functions = actual.split("func.func @").collect::<Vec<_>>();
    let baseline = expected.split("func.func @").collect::<Vec<_>>();
    assert_eq!(functions.len(), baseline.len(), "{backend}");
    for (wanted, found) in baseline.into_iter().zip(functions) {
        let header = wanted.lines().next();
        assert_eq!(found.lines().next(), header, "{backend}");
        let mut expanded = false;
        if expand_math {
            for (source, required) in [
                (
                    "math.log1p ",
                    &["math.log ", "arith.select", "math.absf"][..],
                ),
                ("math.expm1 ", &["math.exp ", "arith.select", "math.absf"]),
                ("math.log2 ", &["math.log ", "arith.mulf"]),
                ("math.log10 ", &["math.log ", "arith.mulf"]),
                ("math.exp2 ", &["math.exp ", "arith.mulf"]),
                ("math.tan ", &["math.sin ", "math.cos ", "arith.divf"]),
                ("math.sinh ", &["math.exp ", "arith.select"]),
                ("math.cosh ", &["math.exp ", "arith.select"]),
                ("math.asinh ", &["math.log ", "arith.select"]),
                ("math.acosh ", &["math.log ", "arith.select"]),
                ("math.atanh ", &["math.log ", "arith.select"]),
                ("math.atan ", &["arith.divf", "arith.select"]),
                ("math.atan2 ", &["arith.divf", "arith.select"]),
                ("math.asin ", &["math.sqrt ", "arith.divf"]),
                ("math.acos ", &["math.sqrt ", "arith.divf"]),
                ("%sqrt", &["math.sqrt ", "arith.divf"]),
            ] {
                if wanted.contains(source) {
                    expanded = true;
                    assert!(!found.contains(source), "{header:?}: {source}");
                    for primitive in required {
                        assert!(found.contains(primitive), "{header:?}: {primitive}");
                    }
                }
            }
        }
        if expanded {
            for op in ["memref.load ", "memref.store "] {
                assert_eq!(
                    found.matches(op).count(),
                    wanted.matches(op).count(),
                    "{header:?}: {op}"
                );
            }
        } else {
            assert_eq!(found, wanted, "{backend} {header:?}");
        }
    }
}

#[test]
fn row_tiles_share_a_plan_and_emit_checked_reductions() {
    let root = Path::new("libraries/TorchSharp/Kernels.csxx");
    let ir = success(&mut gpu("mlir", root, "nvidia"));
    let mut vector_ir: Option<String> = None;
    assert!(ir.contains("iter_args(%m") && ir.contains("iter_args(%s"));
    assert!(ir.contains("row dimensions overflow") && ir.contains("row output too small"));
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let actual = success(&mut gpu("mlir", root, backend));
        // A2 and A3 expand real functions before CSE and scratch allocation.
        // Other lowering, including every row reduction, must stay identical.
        let vector = matches!(backend, "ascend-a2" | "ascend-a3");
        let expected = vector_ir
            .as_deref()
            .filter(|_| vector)
            .unwrap_or(ir.as_str());
        compare_tile_mlir(backend, expected, &actual, vector && vector_ir.is_none());
        if vector {
            vector_ir = Some(actual);
        }
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let tiles = plan["tiles"].as_array().unwrap();
        let abi = &plan["launch_abi"];
        for (name, reads, writes) in [
            ("Gelu", vec![0], vec![1]),
            ("RowMaxWithIndex", vec![0], vec![1, 4]),
            ("RowCrossEntropy", vec![0, 4], vec![1]),
            ("ChannelNorm", vec![0, 1, 2], vec![3, 4, 5]),
            ("ChannelEval", vec![0, 1, 2, 3, 4], vec![5]),
            ("ChannelGrad", vec![0, 1, 2, 3, 4], vec![5]),
            ("ChannelParamGrad", vec![0, 1, 2, 3], vec![4, 5]),
            ("Index8", vec![0, 1], vec![2]),
            ("PackHalf", vec![0], vec![1]),
            ("UnpackBFloat", vec![0], vec![1]),
            ("Token16", vec![0, 1], vec![2]),
            ("Write32", vec![0, 1, 2], vec![3]),
            ("Triangle64", vec![0], vec![1]),
            ("RowLogSumExp", vec![0], vec![1]),
            ("AddRmsNorm", vec![0, 1, 2], vec![3, 4]),
            ("QuantizeWeights", vec![0], vec![1, 2]),
            ("L2Finish", vec![0, 1, 2], vec![2]),
            ("Matmul", vec![0, 1], vec![2]),
            ("Attention", vec![0, 1, 2], vec![3]),
        ] {
            assert_eq!(
                abi[name]["effects"]["reads"],
                serde_json::json!(reads),
                "{name}"
            );
            assert_eq!(
                abi[name]["effects"]["writes"],
                serde_json::json!(writes),
                "{name}"
            );
        }
        for (name, bits, bytes) in [
            ("Index8", 8, 9216),
            ("Token16", 16, 10240),
            ("Write32", 32, 5120),
            ("Triangle64", 64, 8192),
        ] {
            let movement = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(movement["storage_bits"], bits);
            assert_eq!(movement["elements_per_tile"], 32768 / bits);
            assert_eq!(movement["scratch_bytes"], bytes);
        }
        let gelu = tiles.iter().find(|t| t["name"] == "Gelu").unwrap();
        let conversion = tiles.iter().find(|t| t["name"] == "PackHalf").unwrap();
        assert_eq!(conversion["source"], "f32");
        assert_eq!(conversion["destination"], "f16");
        assert_eq!(conversion["rounding"], "nearest_even");
        assert_eq!(conversion["scratch_bytes"], 20992);
        assert_eq!(gelu["elements_per_tile"], 512);
        assert_eq!(gelu["math_scratch_bytes"], 32768);
        assert_eq!(gelu["scratch_bytes"], 43008);
        assert_eq!(
            gelu["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|node| node["op"].get("load").is_some())
                .count(),
            1
        );
        let quick = tiles.iter().find(|t| t["name"] == "QuickGelu").unwrap();
        assert_eq!(quick["math_scratch_bytes"], 0);
        assert_eq!(quick["elements_per_tile"], 1024);
        let norm = tiles.iter().find(|t| t["name"] == "AddRmsNorm").unwrap();
        assert_eq!(norm["operation"], "add_rms_norm");
        assert_eq!(norm["scratch_bytes"], 32800);
        assert_eq!(norm["simt_cached_per_lane"], 8);
        for (name, op) in [("RowVarMean", "var_mean"), ("RowStdMean", "std_mean")] {
            let moments = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(moments["operation"], op);
            assert_eq!(moments["buffers"], serde_json::json!(["x", "stat", "avg"]));
            assert_eq!(moments["scratch_bytes"], 32800);
        }
        assert!(ir.contains("moment correction must be zero or one"));
        for (name, op) in [
            ("ChannelNorm", "channel_norm"),
            ("ChannelEval", "channel_eval"),
            ("ChannelGrad", "channel_grad"),
            ("ChannelParamGrad", "channel_param_grad"),
        ] {
            let channel = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(channel["operation"], op);
            assert_eq!(channel["scratch_bytes"], 40992);
            assert_eq!(channel["elements_per_tile"], 2048);
        }
        assert!(ir.contains("groups must divide channels"));
        assert_eq!(
            norm["buffers"],
            serde_json::json!(["x", "residual", "weight", "sum", "y"])
        );
        let row = tiles.iter().find(|t| t["name"] == "RowSoftmax").unwrap();
        for (name, op) in [("ColumnSum", "column_sum"), ("ColumnMean", "column_mean")] {
            let columns = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(columns["operation"], op);
            assert_eq!(columns["scratch_bytes"], 8192);
            assert_eq!(columns["simt_shared_bytes"], 0);
            assert_eq!(
                columns["simt_block_barriers_per_reduction"],
                serde_json::json!([0, 0])
            );
        }
        assert!(ir.contains("column output too small"));
        let safe = tiles
            .iter()
            .find(|t| t["name"] == "RowSafeSoftmax")
            .unwrap();
        assert_eq!(safe["operation"], "safe_softmax");
        assert_eq!(safe["scratch_bytes"], row["scratch_bytes"]);
        assert_eq!(safe["normalization_input_scans"], serde_json::json!([1, 2]));
        let arg = tiles.iter().find(|t| t["name"] == "RowArgMax").unwrap();
        let pair = tiles
            .iter()
            .find(|t| t["name"] == "RowMaxWithIndex")
            .unwrap();
        assert_eq!(pair["index_dtype"], "i64");
        assert_eq!(pair["scratch_bytes"], 4160);
        assert_eq!(pair["simt_shared_bytes"], 64);
        assert!(ir.contains("row values too small"));
        let prod = tiles.iter().find(|t| t["name"] == "RowProd").unwrap();
        assert_eq!(prod["scratch_bytes"], 4128);
        assert_eq!(prod["operation"], "prod");
        let rotary = tiles.iter().find(|t| t["name"] == "Rotary").unwrap();
        assert_eq!(rotary["layout"], "split_half");
        assert_eq!(rotary["scratch_bytes"], 28672);
        assert_eq!(rotary["pairs_per_tile"], 1024);
        let mla = tiles.iter().find(|t| t["name"] == "MlaPrepare").unwrap();
        assert_eq!(mla["operation"], "mla_prepare");
        assert_eq!(mla["layout"], "content_then_split_half");
        assert_eq!(mla["scratch_bytes"], rotary["scratch_bytes"]);
        for (name, layout) in [
            ("RotaryInterleaved", "interleaved"),
            ("MlaPrepareInterleaved", "content_then_interleaved"),
        ] {
            let tile = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(tile["layout"], layout);
            assert_eq!(tile["scratch_bytes"], 45056);
            assert_eq!(tile["pairs_per_tile"], 1024);
            let effects = &plan["launch_abi"][name]["effects"];
            assert_eq!(effects["reads"], serde_json::json!([0, 1, 2]));
            assert_eq!(effects["writes"], serde_json::json!([3]));
        }
        assert!(ir.contains("%interleaved = arith.constant true"));
        assert!(ir.contains("MLA content must be in 1..256"));
        assert!(ir.contains("rotary dimensions overflow") && ir.contains("partial sequence"));
        assert_eq!(arg["index_dtype"], "i64");
        assert_eq!(arg["operation"], "arg_max");
        assert_eq!(arg["scratch_bytes"], 4128);
        assert_eq!(arg["simt_shared_bytes"], 64);
        assert!(ir.contains("memref<?xi64>") && ir.contains("first_nan"));
        assert_eq!(
            row["passes"],
            serde_json::json!(["row_max", "shift_exp_sum", "shift_exp_div"])
        );
        assert_eq!(row["scratch_bytes"], 16416);
        assert_eq!(row["simt_shared_bytes"], 32);
        assert_eq!(
            row["simt_lane_choices"],
            serde_json::json!([32, 64, 128, 256])
        );
        assert_eq!(
            row["simt_block_barriers_per_reduction"],
            serde_json::json!([0, 2])
        );
        let code = success(&mut gpu("emit", root, backend));
        assert!(code.contains("v2 > 2147483647 / v3"));
        if matches!(backend, "nvidia" | "ascend") {
            assert!(code.contains("float work[8]") && code.contains("dim3(lanes)"));
            assert!(code.contains("int32_t indices[8]") && code.contains("at < index"));
            assert!(code.contains(if backend == "ascend" {
                "asc_shfl("
            } else {
                "__shfl_xor_sync("
            }));
        }
        if backend.starts_with("ascend-a") {
            assert!(code.contains("ReduceMax<float>") && code.contains("ReduceSum<float>"));
            assert!(code.contains("AscendC::GlobalTensor<int64_t> output;"));
            assert!(code.contains("sum += result.GetValue(0)"));
            assert!(!code.contains("serial_RowSoftmax"));
            assert!(!code.contains("serial_Triangle32") && !code.contains("serial_Token16"));
            assert!(code.contains("offsets.GetValue(r)") && code.contains("positions[first]"));
            assert!(!code.contains("serial_PackHalf") && !code.contains("serial_UnpackBFloat"));
            assert!(
                code.contains("AscendC::Compares")
                    && code.contains("AscendC::RoundMode::CAST_RINT")
            );
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("BadRows.csxx");
    fs::write(&input, "static unsafe class Kernels { public static void Cast(float* x, System.Half* y, int n) { TileCast(x, y, n); } }").unwrap();
    assert!(success(&mut gpu("emit", &input, "nvidia")).contains("csxx_f32_f16"));
    fs::write(&input, "static unsafe class Kernels { public static void Cast(float* x, System.Half* y, int n) { TileCast(x, y, n - 1); } }").unwrap();
    let result = gpu("emit", &input, "ascend-a2").output().unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("invalid cast tile")
    );
    fs::write(&input, "static unsafe class Kernels { public static void Bad(uint* x, int* m, uint* y, int n, int r, int w) { TileGatherRows(x, m, y, n, w, r); } }").unwrap();
    let result = gpu("emit", &input, "ascend-a3").output().unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("invalid data movement tile")
    );
    fs::write(&input, "static unsafe class Kernels { public static void Bad(float* x, float* c, float* s, float* y, int r, int n, int d, int w, int mode, float eps) { TileMlaPrepare(x, c, s, y, r, n, w, d, mode, eps); } }").unwrap();
    let result = gpu("emit", &input, "ascend-a2").output().unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("invalid rotary tile")
    );
    fs::write(&input, "static unsafe class Kernels { public static void Bad(float* x, float* c, float* s, float* y, int r, int n, int d) { TileRotary(x, c, s, y, n, r, d); } }").unwrap();
    let result = gpu("emit", &input, "ascend").output().unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("invalid rotary tile")
    );
    fs::write(&input, "static unsafe class Kernels { public static void Bad(float* x, float* w, float* y, int r, int n, float eps) { TileRmsNorm(x,x,y,r,n,eps); } }").unwrap();
    let result = gpu("emit", &input, "ascend-a2").output().unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("invalid normalization tile")
    );
    fs::write(&input, "static unsafe class Kernels { public static void Bad(float* x, float* y, int r, int n) { TileSoftmax(x, y, n, r); } }").unwrap();
    let result = gpu("emit", &input, "nvidia").output().unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("declaration order")
    );
}

#[test]
fn tile_plan_is_shared_across_backends_and_reuses_dead_slots() {
    let root = Path::new("examples/GpuTile");
    let nvidia = success(&mut gpu("mlir", root, "nvidia"));
    let mut baseline = None;
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let entry = &plan["tiles"][0];
        assert_eq!(entry["name"], "AffineRelu");
        assert_eq!(entry["scratch_bytes"], 12288);
        assert_eq!(entry["elements_per_tile"], 1024);
        let nodes = entry["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 6);
        for (i, node) in nodes.iter().enumerate() {
            for prev in &nodes[..i] {
                if prev["slot"] == node["slot"] {
                    assert!(prev["last_use"].as_u64().unwrap() < i as u64);
                }
            }
        }
        assert_eq!(baseline.get_or_insert_with(|| entry.clone()), entry);
        assert_eq!(success(&mut gpu("mlir", root, backend)), nvidia);
    }
    assert!(nvidia.contains("cf.assert %fits2"));
    assert!(nvidia.contains("arith.minui %next, %n"));
    assert!(nvidia.contains("memref.store %v5"));
    let a2 = success(&mut gpu("emit", root, "ascend-a2"));
    assert!(a2.contains("pipe.InitBuffer(tmp, 12288)"));
    assert!(a2.contains("AscendC::DataCopyPad(g2[base]"));
    assert!(a2.contains("uint32_t(valid) * 4u"));
    assert!(a2.contains("AscendC::Relu("));
    assert!(!a2.contains("serial_AffineRelu"));
    assert_eq!(a2.matches("PipeBarrier<PIPE_ALL>").count(), 7);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn tile_uniform_choices_alias_live_slots_across_multiple_stores() {
    let path = Path::new("tests/gpu/TileUniform.csxx");
    let dir = tempfile::tempdir().unwrap();
    let mut baseline = None;
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", path, backend))).unwrap();
        let entries = &plan["tiles"];
        assert_eq!(baseline.get_or_insert_with(|| entries.clone()), entries);
        assert_eq!(entries[0]["name"], "Choose");
        assert_eq!(entries[0]["scratch_bytes"], 8192);
        assert_eq!(entries[0]["mask_bytes"], 0);
        assert_eq!(entries[1]["mask_bytes"], 128);
        for entry in entries.as_array().unwrap() {
            let nodes = entry["nodes"].as_array().unwrap();
            for (i, node) in nodes.iter().enumerate() {
                if let Some(arms) = node["op"]["uniform"].as_array() {
                    assert!(node["slot"].is_null());
                    for source in &arms[1..] {
                        let src = &nodes[source.as_u64().unwrap() as usize];
                        assert!(src["last_use"].as_u64() >= node["last_use"].as_u64());
                    }
                } else {
                    assert!(node["slot"].is_u64());
                    for prev in &nodes[..i] {
                        if prev["slot"] == node["slot"] {
                            assert!(prev["last_use"].as_u64().unwrap() < i as u64);
                        }
                    }
                }
            }
        }
        let ir = success(&mut gpu("mlir", path, backend));
        assert!(ir.contains("%arg3: i1"));
        assert_eq!(ir.matches("arith.select %arg").count(), 4);
        let code = success(&mut gpu("emit", path, backend));
        if !backend.starts_with("ascend-a") {
            assert!(code.contains("v3 ? t0 : t1"));
            continue;
        }
        assert_eq!(code.matches("AscendC::Compare(").count(), 1);
        let mut functions = String::new();
        for entry in ["Choose", "Mixed"] {
            let start = code
                .find(&format!("__global__ __vector__ void gpu_{entry}("))
                .unwrap();
            let end = code[start..].find("\n}\n").unwrap() + start + 3;
            functions.push_str(&code[start..end]);
        }
        fs::write(dir.path().join("tile_uniform.hpp"), functions).unwrap();
        let model = dir.path().join("tile_uniform");
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
        success(
            Command::new(clang)
                .args(["-std=c++17", "-Werror", "-O2", "-I"])
                .arg(dir.path())
                .arg("tests/gpu/tile_uniform.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(model));
    }
    let invalid = dir.path().join("Kernels.csxx");
    for expression in [
        "flag ? TileLoad(x) : atomicAdd(x,1.0f)",
        "flag ? x[0] : TileLoad(x)",
    ] {
        fs::write(&invalid,format!("static unsafe class Kernels {{ public static void Bad(float* x,float* y,bool flag,int n) {{ TileStore(y,{expression},n); }} }}")).unwrap();
        let result = gpu("check", &invalid, "ascend-a2").output().unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("invalid tile entry"),
            "{result:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn tile_conditions_share_one_mask_and_preserve_nan_and_signed_zero() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    fs::write(
        &file,
        r#"static unsafe class Kernels {
    public static void Branch(float* x, float* y, float lo, float hi, int n)
    {
        float t = TileLoad(x);
        float top = t > hi ? 9.0f : t == hi ? 5.0f : t;
        float bot = t < lo ? -9.0f : t != lo ? t : -5.0f;
        TileStore(y, t >= 0.0f ? top : t <= 0.0f ? bot : 101.0f, n);
    }
}"#,
    )
    .unwrap();
    let mut baseline = None;
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let entry = &plan["tiles"][0];
        assert_eq!(entry["mask_bytes"], 128);
        assert_eq!(entry["scratch_bytes"], 6 * 4096 + 128);
        assert_eq!(baseline.get_or_insert_with(|| entry.clone()), entry);
    }
    let ir = success(&mut gpu("mlir", &file, "cpu"));
    for predicate in ["olt", "ogt", "ole", "oge", "oeq", "une"] {
        assert!(ir.contains(&format!("arith.cmpf {predicate},")));
    }
    let code = success(&mut gpu("emit", &file, "ascend-a2"));
    assert_eq!(code.matches("AscendC::Compare(").count(), 6);
    assert_eq!(code.matches("AscendC::Select(").count(), 6);
    let start = code.find("__global__ __vector__ void gpu_Branch(").unwrap();
    let end = code[start..].find("\n}\n").unwrap() + start + 3;
    fs::write(root.join("tile_select.hpp"), &code[start..end]).unwrap();
    let model = root.join("tile_select");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    success(
        Command::new(clang)
            .args(["-std=c++17", "-Werror", "-O2", "-I"])
            .arg(root)
            .arg("tests/gpu/tile_select.cpp")
            .arg("-o")
            .arg(&model),
    );
    success(&mut Command::new(model));
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn tile_real_maps_lower_to_bounded_vectors_and_keep_in_place_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = Path::new("tests/gpu/TileReal.csxx");
    let mut simt_ir = None;
    let mut vector_ir = None;
    for backend in ["nvidia", "cpu", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", path, backend))).unwrap();
        let ir = success(&mut gpu("mlir", path, backend));
        let tiles = plan["tiles"].as_array().unwrap();
        assert_eq!(tiles.len(), 14);
        for entry in tiles {
            assert!(entry["scratch_bytes"].as_u64().unwrap() <= 65536);
            assert!(entry["elements_per_tile"].as_u64().unwrap() >= 64);
        }
        assert_eq!(
            plan["launch_abi"]["TestAtan2"]["effects"]["reads"],
            serde_json::json!([0, 1])
        );
        assert_eq!(
            plan["launch_abi"]["TestAtan2"]["effects"]["writes"],
            serde_json::json!([2])
        );
        assert!(!ir.contains("math.rsqrt"));
        let vector = matches!(backend, "ascend-a2" | "ascend-a3");
        for name in [
            "asin", "acos", "atan", "asinh", "acosh", "atanh", "atan2", "tan", "sinh", "cosh",
            "log2", "log10", "exp2",
        ] {
            assert_eq!(ir.contains(&format!("math.{name} ")), !vector);
        }
        let baseline = if vector { &mut vector_ir } else { &mut simt_ir };
        assert_eq!(baseline.get_or_insert_with(|| ir.clone()), &ir);
    }
    let code = success(&mut gpu("emit", path, "ascend-a2"));
    let mut device = String::new();
    for (start, _) in code.match_indices("__global__ __vector__ void gpu_Test") {
        let end = code[start..].find("\n}\n").unwrap() + start + 3;
        device.push_str(&code[start..end]);
    }
    fs::write(root.join("tile_real.hpp"), device).unwrap();
    let model = root.join("tile_real");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    success(
        Command::new(clang)
            .args(["-std=c++17", "-Werror", "-O2", "-ffp-contract=fast", "-I"])
            .arg(root)
            .arg("tests/gpu/tile_real.cpp")
            .arg("-o")
            .arg(&model),
    );
    success(&mut Command::new(model));
}

#[test]
fn near_zero_tile_math_keeps_native_intrinsics_and_expands_vector_scratch_before_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    fs::write(
        &file,
        r#"static unsafe class Kernels {
    public static void Stable(float* x, float* y, int n)
    {
        float t = TileLoad(x);
        TileStore(y, expm1f(t) + log1pf(t) + expm1f(t), n);
    }
}"#,
    )
    .unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let tile = &plan["tiles"][0];
        let ir = success(&mut gpu("mlir", &file, backend));
        if matches!(backend, "ascend-a2" | "ascend-a3") {
            assert!(tile["mask_bytes"].as_u64().unwrap() > 0);
            assert!(tile["scratch_bytes"].as_u64().unwrap() <= 65536);
            assert_eq!(ir.matches("math.exp ").count(), 1);
            assert_eq!(ir.matches("math.log ").count(), 1);
            // Distinct log1p and expm1 cutoffs each need one polynomial
            // guard and one output select. The duplicate expm1 is shared.
            assert_eq!(ir.matches("arith.select").count(), 4);
        } else {
            assert_eq!(tile["mask_bytes"], 0);
            assert_eq!(ir.matches("math.expm1 ").count(), 1);
            assert_eq!(ir.matches("math.log1p ").count(), 1);
        }
    }
}

#[test]
fn tile_stores_keep_all_outputs_live_and_share_the_input_snapshot() {
    let root = Path::new("examples/GpuOptimizer");
    let mut baseline = None;
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let entry = &plan["tiles"][0];
        let nodes = entry["nodes"].as_array().unwrap();
        let extra = entry["additional_stores"].as_array().unwrap();
        assert_eq!(extra.len(), 2);
        let mut slots = std::collections::BTreeSet::new();
        for store in std::iter::once(entry).chain(extra.iter()) {
            let value = &nodes[store["result"].as_u64().unwrap() as usize];
            assert_eq!(value["last_use"], nodes.len());
            assert!(slots.insert(value["slot"].as_u64().unwrap()));
        }
        assert_eq!(baseline.get_or_insert_with(|| entry.clone()), entry);
        let effects = &plan["launch_abi"]["AdamStep"]["effects"];
        assert_eq!(effects["writes"], serde_json::json!([0, 2, 3]));
        assert_eq!(effects["reads"], serde_json::json!([0, 1, 2, 3]));
        assert!(entry["scratch_bytes"].as_u64().unwrap() <= 65536);
    }
    let mlir = success(&mut gpu("mlir", root, "ascend-a3"));
    assert_eq!(mlir.matches("memref.store ").count(), 3);
    assert!(mlir.rfind("memref.load ") < mlir.find("memref.store "));
    let a2 = success(&mut gpu("emit", root, "ascend-a2"));
    assert_eq!(a2.matches("AscendC::DataCopyPad(g").count(), 3);
    assert!(!a2.contains("serial_AdamStep"));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    for (stmt, expected) in [
        ("TileStore(b,TileLoad(a),n);", "move every TileLoad"),
        ("TileStore(b,2.0f,m);", "same count"),
        ("float x=2.0f; TileStore(b,x,n);", "final operation"),
    ] {
        fs::write(&file,format!("static unsafe class Kernels {{ public static void Bad(float* a,float* b,int n,int m) {{ TileStore(a,1.0f,n); {stmt} }} }}")).unwrap();
        let out = gpu("check", &file, "ascend-a2").output().unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(expected),
            "{stmt}: {out:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn tile_optimizer_updates_three_buffers_in_place_and_rejects_partial_overlap() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(
            Path::new("examples/GpuOptimizer").join(file),
            dir.path().join(file),
        )
        .unwrap();
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", dir.path(), &backend).arg("--release")),
        "Adam passed 5 updates, 3 outputs and 13 guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn tile_helpers_inline_pure_bound_values_and_preserve_shared_helpers() {
    let source = Path::new("tests/gpu/TileHelpers.csxx");
    let tmp = tempfile::tempdir().unwrap();
    let mut reference = None;
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", source, backend))).unwrap();
        let tile = &plan["tiles"][0];
        assert_eq!(
            tile["inline_calls"],
            serde_json::json!({"Mix":1,"Shift":2,"Square":1})
        );
        let nodes = tile["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 10);
        for op in ["load", "mul"] {
            assert_eq!(
                nodes
                    .iter()
                    .filter(|node| node["op"].get(op).is_some())
                    .count(),
                1
            );
        }
        let effects = &plan["launch_abi"]["Fused"]["effects"];
        assert_eq!(effects["reads"], serde_json::json!([0]));
        assert_eq!(effects["writes"], serde_json::json!([1]));
        assert_eq!(effects["aiv_workspace_bytes"], 0);
        let mlir = success(&mut gpu("mlir", source, backend));
        assert!(mlir.contains("func.func @Fused"));
        assert_eq!(mlir.matches("arith.mulf").count(), 1);
        assert_eq!(reference.get_or_insert(mlir.clone()), &mlir);
        let emitted = success(&mut gpu("emit", source, backend));
        assert!(!emitted.contains("gpu_Mix("));
        assert!(emitted.contains("gpu_Square(") && emitted.contains("gpu_Shift("));
        if backend != "cpu" {
            continue;
        }
        let file = tmp.path().join("helpers.cpp");
        let exe = tmp.path().join("helpers");
        fs::write(
            &file,
            emitted
                + r#"
#include <cassert>
int main() {
    for (int n : {1,31,33,255,257,1025}) {
        for (float bias : {-1.5f, 0.25f}) {
            std::vector<float> input(n), dst(n+1, -42.f), ref(n+1, -43.f);
            for (int i=0; i<n; ++i) input[i] = float(i%17-8)/4.f;
            assert(!gpu_launch_Fused(input.data(), dst.data(), bias, n, nullptr));
            assert(!gpu_launch_Scalar((n+62)/63,1,1,63,1,1,nullptr,input.data(),ref.data(),bias,n));
            assert(dst[n] == -42.f && ref[n] == -43.f);
            for (int i=0; i<n; ++i) {
                float x = input[i], v = x+bias;
                float sq = v < 0 ? 0 : v*v;
                assert(ref[i] == sq);
                assert(dst[i] == sq + (sq + (bias < 0 ? x : bias)) + x);
            }
        }
    }
}
"#,
        )
        .unwrap();
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
        success(
            Command::new(&clang)
                .args(["-std=c++17", "-Werror", "-O2", "-pthread"])
                .arg(&file)
                .arg("-o")
                .arg(&exe),
        );
        success(&mut Command::new(exe));
    }
}

#[test]
fn tile_helpers_reject_impure_or_unbounded_calls() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Invalid.csxx");
    let generate = |funcs: &str, call: &str| {
        fs::write(&file, format!("static unsafe class Kernels {{\n{funcs}\npublic static void Fused(float* x, float* y, int n) {{ TileStore(y, {call}, n); }} }}")).unwrap();
    };
    let reject = |expected: &str| {
        let out = gpu("check", &file, "nvidia").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected) && err.contains("Invalid.csxx:"),
            "{expected} => {err}"
        );
    };
    generate("static float Bad(float* x) => atomicAdd(x,1.0f);", "Bad(x)");
    reject("float parameters");
    for (body, message) in [
        ("if (x > 0.0f) return x; return -x;", "straight-line"),
        ("__syncthreads(); return x;", "straight-line"),
        ("return (float)threadIdx.x;", "pure tile helper"),
        ("x = 2.0f; return x;", "cannot modify a tile parameter"),
    ] {
        generate(
            &format!("static float Bad(float x) {{ {body} }}"),
            "Bad(TileLoad(x))",
        );
        reject(message);
    }
    let mut chain = String::new();
    for i in 0..25 {
        chain.push_str(&format!("static float H{i}(float x) => H{}(x);\n", i + 1));
    }
    chain.push_str("static float H25(float x) => x;");
    generate(&chain, "H0(TileLoad(x))");
    reject("24 call depth limit");
    generate(
        "static float Smooth(float v) => expm1f(log1pf(v));",
        "Smooth(TileLoad(x))",
    );
    let emitted = success(&mut gpu("emit", &file, "ascend-a2"));
    assert!(!emitted.contains("gpu_Smooth("));
    assert!(!emitted.contains("csxx_aiv_expm1f("));
}

#[test]
fn tile_rejects_effects_and_aliasing_expressions() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Invalid.csxx");
    for (stmt, expected) in [
        ("if (n > 0) TileStore(a, 1.0f, n);", "straight-line"),
        ("TileStore(a + 1, 1.0f, n);", "direct entry"),
        ("TileStore(a, TileLoad(a), n - 1);", "direct entry"),
        ("TileStore(a, atomicAdd(a, 1.0f), n);", "pure tile"),
        (
            "TileStore(a, TileLoad(a) >= 0.0f ? 0.0f : atomicAdd(a, 1.0f), n);",
            "pure tile",
        ),
        (
            "TileStore(a, n == 0 ? 1.0f : TileLoad(a), n);",
            "float32 operands",
        ),
        ("TileStore(a, a[threadIdx.x], n);", "TileLoad"),
        (
            "TileStore(a, 1.0f, n); TileStore(a, 2.0f, n);",
            "final operation",
        ),
        ("float x = TileLoad(a);", "one final TileStore"),
    ] {
        fs::write(&file, format!("static unsafe class Kernels {{ public static void Bad(float* a, int n) {{\n{stmt}\n}} }}")).unwrap();
        let out = gpu("check", &file, "nvidia").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected) && err.contains("Invalid.csxx:"),
            "{stmt} => {err}"
        );
    }
    fs::write(&file, "static unsafe class Kernels { public static void Square(float* a, int n) { TileStore(a, TileLoad(a) * TileLoad(a), n); } }").unwrap();
    let mlir = success(&mut gpu("mlir", &file, "ascend-a2"));
    assert_eq!(mlir.matches("memref.load ").count(), 1);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn tiled_tail_does_not_overwrite_guard_region() {
    let temp = tempfile::tempdir().unwrap();
    for file in ["Kernels.csxx", "Program.csxx"] {
        fs::copy(
            Path::new("examples/GpuTile").join(file),
            temp.path().join(file),
        )
        .unwrap();
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".to_string());
    assert_eq!(
        success(gpu("run", temp.path(), &backend).arg("--release")),
        "Tile: 2051 values, 13 guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn ascend_ffi_checks_layout_status_codes_and_cleanup_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join(format!("libmock{}", std::env::consts::DLL_SUFFIX));
    success(
        Command::new(std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into()))
            .args([
                "-std=c11",
                "-fPIC",
                "-shared",
                "tests/gpu/ascend_abi.c",
                "-o",
            ])
            .arg(&library),
    );
    // Use the library's real wrappers for all four layouts and three dtypes.
    let bindings = success(&mut gpu(
        "bindings",
        Path::new("examples/TorchBatchBroadcast"),
        "ascend-a2",
    ));
    let host_bridge = bindings
        .lines()
        .find(|line| line.contains("EntryPoint = \"gpu_invoke_host\""))
        .and_then(|line| line.split('"').nth(1))
        .unwrap();
    let bindings = bindings.replace(host_bridge, library.to_str().unwrap());
    for (file, mut source) in [
        (
            "Cuda.csxx",
            fs::read_to_string("runtime/gpu/Cuda.csxx").unwrap(),
        ),
        (
            "Streams.csxx",
            fs::read_to_string("runtime/gpu/Streams.csxx").unwrap(),
        ),
        (
            "Graphs.csxx",
            fs::read_to_string("runtime/gpu/Graphs.csxx").unwrap(),
        ),
        (
            "Memory.csxx",
            fs::read_to_string("runtime/gpu/Memory.csxx").unwrap(),
        ),
        (
            "Managed.csxx",
            fs::read_to_string("runtime/gpu/Managed.csxx").unwrap(),
        ),
        (
            "Pools.csxx",
            fs::read_to_string("runtime/gpu/Pools.csxx").unwrap(),
        ),
        (
            "PortablePools.csxx",
            fs::read_to_string("runtime/gpu/PortablePools.csxx").unwrap(),
        ),
        (
            "PoolSharing.csxx",
            fs::read_to_string("runtime/gpu/PoolSharing.csxx").unwrap(),
        ),
        (
            "Volume.csxx",
            fs::read_to_string("runtime/gpu/Volume.csxx").unwrap(),
        ),
        (
            "Arrays.csxx",
            fs::read_to_string("runtime/gpu/Arrays.csxx").unwrap(),
        ),
        (
            "PortableArrays.csxx",
            fs::read_to_string("runtime/gpu/PortableArrays.csxx").unwrap(),
        ),
        (
            "Launch.csxx",
            fs::read_to_string("runtime/gpu/Launch.csxx").unwrap(),
        ),
        (
            "GraphNodes.csxx",
            fs::read_to_string("runtime/gpu/GraphNodes.csxx").unwrap(),
        ),
        (
            "GraphCapture.csxx",
            fs::read_to_string("runtime/gpu/GraphCapture.csxx").unwrap(),
        ),
        (
            "GraphDag.csxx",
            fs::read_to_string("runtime/gpu/GraphDag.csxx").unwrap(),
        ),
        (
            "GraphData.csxx",
            fs::read_to_string("runtime/gpu/GraphData.csxx").unwrap(),
        ),
        (
            "GraphUpdate.csxx",
            fs::read_to_string("runtime/gpu/GraphUpdate.csxx").unwrap(),
        ),
        (
            "GraphGeneric.csxx",
            fs::read_to_string("runtime/gpu/GraphGeneric.csxx").unwrap(),
        ),
        (
            "GraphDot.csxx",
            fs::read_to_string("runtime/gpu/GraphDot.csxx").unwrap(),
        ),
        (
            "Attributes.csxx",
            fs::read_to_string("runtime/gpu/Attributes.csxx").unwrap(),
        ),
        (
            "GraphFrontier.csxx",
            fs::read_to_string("runtime/gpu/GraphFrontier.csxx").unwrap(),
        ),
        (
            "GraphEvents.csxx",
            fs::read_to_string("runtime/gpu/GraphEvents.csxx").unwrap(),
        ),
        (
            "GraphUsers.csxx",
            fs::read_to_string("runtime/gpu/GraphUsers.csxx").unwrap(),
        ),
        (
            "GraphMemory.csxx",
            fs::read_to_string("runtime/gpu/GraphMemory.csxx").unwrap(),
        ),
        (
            "Textures.csxx",
            fs::read_to_string("runtime/gpu/Textures.csxx").unwrap(),
        ),
        (
            "PortableTextures.csxx",
            fs::read_to_string("runtime/gpu/PortableTextures.csxx").unwrap(),
        ),
        (
            "DriverInterop.csxx",
            fs::read_to_string("runtime/gpu/DriverInterop.csxx").unwrap(),
        ),
        (
            "Ipc.csxx",
            fs::read_to_string("runtime/gpu/Ipc.csxx").unwrap(),
        ),
        (
            "CpuIpc.csxx",
            fs::read_to_string("runtime/gpu/CpuIpc.csxx").unwrap(),
        ),
        (
            "Symbols.csxx",
            fs::read_to_string("runtime/gpu/Symbols.csxx").unwrap(),
        ),
        (
            "ExternalResources.csxx",
            fs::read_to_string("runtime/gpu/ExternalResources.csxx").unwrap(),
        ),
        (
            "ExternalMemory.csxx",
            fs::read_to_string("runtime/gpu/ExternalMemory.csxx").unwrap(),
        ),
        (
            "DrmSync.csxx",
            fs::read_to_string("runtime/gpu/DrmSync.csxx").unwrap(),
        ),
        (
            "ExternalSemaphores.csxx",
            fs::read_to_string("runtime/gpu/ExternalSemaphores.csxx").unwrap(),
        ),
        (
            "GraphConditional.csxx",
            fs::read_to_string("runtime/gpu/GraphConditional.csxx").unwrap(),
        ),
        (
            "DeviceControl.csxx",
            fs::read_to_string("runtime/gpu/DeviceControl.csxx").unwrap(),
        ),
        (
            "DeviceProperties.csxx",
            fs::read_to_string("runtime/gpu/DeviceProperties.csxx").unwrap(),
        ),
        (
            "PrimaryContext.csxx",
            fs::read_to_string("runtime/gpu/PrimaryContext.csxx").unwrap(),
        ),
        (
            "Peers.csxx",
            fs::read_to_string("runtime/gpu/Peers.csxx").unwrap(),
        ),
        ("Bindings.csxx", bindings),
    ] {
        // Resolve all three names to the same test library to share lifetime
        // counters and avoid touching a machine's real CANN installation.
        for name in ["ascendcl", "nnopbase", "opapi_nn"] {
            source = source.replace(&format!("\"{name}\""), &format!("{:?}", library));
        }
        fs::write(root.join(file), source).unwrap();
    }
    fs::copy("tests/gpu/AscendAbi.csxx", root.join("Program.csxx")).unwrap();
    // Exercise both device-property maps. The ACLNN bindings remain
    // identical to keep the independent runtime ABI checks in both runs.
    for symbols in ["CSXX_ASCEND;CSXX_ASCEND_A2", "CSXX_ASCEND"] {
        fs::write(
            root.join("Probe.csxxproj"),
            format!(
                r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup>
                <DefineConstants>{symbols};CSXX_GPU_HOST</DefineConstants>
            </PropertyGroup></Project>"#
            ),
        )
        .unwrap();
        assert_eq!(
            success(
                Command::new(env!("CARGO_BIN_EXE_csxx"))
                    .arg("run")
                    .arg(root)
                    .arg("--release")
            ),
            "Ascend ABI passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn pitched_rows_keep_guards_and_reject_overflow_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuPitch").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Pitched rows and padding passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
if (Cuda.cudaMallocPitch(out nint x, out ulong pitch, ulong.MaxValue, 2UL) != 1 ||
    x != IntPtr.Zero || pitch != 0UL) throw new Exception("Width overflow");
if (Cuda.cudaMallocPitch(out x, out pitch, 1UL, ulong.MaxValue) != 1 ||
    x != IntPtr.Zero || pitch != 0UL) throw new Exception("Size overflow");
Cuda.Check(Cuda.cudaMalloc(out nint buffer, 8UL));
try {
    Marshal.WriteInt32(buffer, 100);
    if (Cuda.cudaMemset2D(buffer, 3UL, 0, 4UL, 2UL) != 12 ||
        Cuda.cudaMemset2D(buffer, 4UL, 0, 4UL, ulong.MaxValue) != 1 ||
        Cuda.cudaMemcpy2D(buffer, 4UL, buffer, 4UL, 4UL, 1UL, 5) != 21 ||
        Cuda.cudaMemcpy2D(buffer, 4UL, buffer, 1UL, 4UL, 1UL, 0) != 12 ||
        Cuda.cudaMemcpy2D(buffer, 4UL, buffer, ulong.MaxValue, 4UL, 2UL, 0) != 1 ||
        Marshal.ReadInt32(buffer) != 100) throw new Exception("Invalid copy changed memory");
    Cuda.Check(Cuda.cudaMemset2D(IntPtr.Zero, 0UL, 0, 0UL, 1UL));
    Console.WriteLine("ok");
} finally { Cuda.cudaFree(buffer); }
"#,
    )
    .unwrap();
    assert_eq!(success(&mut gpu("run", root, "cpu")), "ok\n");
}

#[test]
fn gpu_host_cache_covers_bindings_targets_specializations_and_invalid_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let example = Path::new("examples/GpuGeneric");
    let kernels = root.join("Kernels.csxx");
    let host = root.join("Program.csxx");
    let code = fs::read_to_string(example.join("Kernels.csxx")).unwrap();
    let program = fs::read_to_string(example.join("Program.csxx")).unwrap();
    fs::write(&kernels, &code).unwrap();
    fs::write(&host, &program).unwrap();
    let run = |action: &str, target, args: &[&str], expected: &str| {
        let result = gpu(action, root, target)
            .args(args)
            .env("CSXX_CACHE_DIR", root.join("cache"))
            .env("CSXX_BUILD_TRACE", "1")
            .env_remove("CSXX_NO_CACHE")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        let hit = matches!(expected, "hit" | "miss" | "disabled");
        assert_eq!(result.status.success(), hit, "{stderr}");
        if hit {
            let events: Vec<_> = stderr
                .lines()
                .filter_map(|l| l.strip_prefix("csxx-trace "))
                .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
                .collect();
            assert!(
                events
                    .iter()
                    .any(|e| e["stage"] == "frontend" && e["status"] == expected),
                "{stderr}"
            );
            if expected == "hit" {
                assert!(!events.iter().any(|e| e["stage"] == "lower"), "{stderr}");
            }
            if action == "build" && expected == "miss" {
                assert_eq!(events.iter().filter(|e| e["stage"] == "lower").count(), 1);
            }
        } else {
            assert!(stderr.contains(expected), "{stderr}");
        }
    };
    run("check", "nvidia", &[], "miss");
    run("check", "nvidia", &[], "hit");
    run("check", "nvidia", &["--no-cache"], "disabled");
    run("check", "nvidia", &["--cuda-arch", "sm_80"], "miss");
    run(
        "check",
        "nvidia",
        &["--specialize", "Copy<float>"],
        "Kernels.Copy<int>",
    );
    run("check", "ascend-a2", &[], "miss");
    run("check", "ascend-a2", &[], "hit");
    fs::write(&kernels, format!("{code}\n// device source changed\n")).unwrap();
    run("check", "nvidia", &[], "miss");
    fs::write(&host, format!("MissingHostMethod();\n{program}")).unwrap();
    run("check", "nvidia", &[], "error CSXX");
    fs::write(&host, &program).unwrap();
    run("check", "nvidia", &[], "hit");
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        run("build", "cpu", &[], "miss");
        run("build", "cpu", &[], "hit");
        run("check", "cpu", &[], "hit");
        run(
            "build",
            "cpu",
            &["--specialize", "Copy<int>"],
            "Kernels.Copy<float>",
        );
    }
}

#[test]
fn mixed_device_types_are_matched_as_ordered_tuples() {
    let root = Path::new("examples/GpuMixed");
    let variants = [
        "--specialize",
        "Convert<System.Half,float>",
        "--specialize",
        "Convert<float,int>",
    ];
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(gpu("check", root, backend).args(variants));
        let text = success(gpu("emit", root, backend).args(variants));
        assert!(text.contains("gpu_launch_Convert__System_Half__float("));
        assert!(text.contains("gpu_launch_Convert__float__int("));
        assert_eq!(text.matches("int gpu_launch_").count(), 2);
        assert!(!text.contains("gpu_Load<") && !text.contains("gpu_Store<"));
    }
    for (args, expected) in [
        (
            vec!["Convert<float,System.Half>", "Convert<float,int>"],
            "Kernels.Convert<System.Half,float>",
        ),
        (
            vec!["Convert<int, float>", "Convert<System.Int32,System.Single>"],
            "duplicate GPU specialization",
        ),
        (vec!["Convert<float>"], "expects 2 type arguments"),
        (vec!["Convert<int,int,int>"], "expects 2 type arguments"),
        (vec!["Convert<int,>"], "unsupported GPU type"),
        (vec!["Convert<string,int>"], "unsupported GPU type"),
    ] {
        let mut cmd = gpu("check", root, "nvidia");
        for arg in args {
            cmd.args(["--specialize", arg]);
        }
        let result = cmd.output().unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(expected),
            "{cmd:?}: {result:?}"
        );
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
        let text = success(gpu("run", root, &backend).args(variants).arg("--release"));
        assert!(text.contains("Mixed GPU templates passed"));
    }
}

#[test]
fn private_device_overloads_are_resolved_before_abi_erasure() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    let program = r#"static unsafe class Kernels {
        static int Kind(ushort x) => 1;
        static int Kind(System.Half x) => 2;
        static T Id<T>(T x) where T : unmanaged => x;
        public static void Write(int* y, ushort a, System.Half b, byte c) {
            y[0] = Kind(Id(a)) + Kind(Id(b)) + Kind(Id(b)) + c;
        }
    }"#;
    fs::write(&file, program).unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2"] {
        let text = success(&mut gpu("emit", &file, backend));
        assert!(text.contains("gpu_Kind(uint16_t v0") && text.contains("gpu_csxx_helper_"));
        assert_eq!(text.matches("int gpu_launch_").count(), 1);
        assert!(!text.contains("gpu_Id<"));
    }
    for body in [
        "static T Id<T>(T x) => x; public static void F() {}",
        "static int Id(int x) => x; public static void Id(int* x) {}",
        "static T Recur<T>(T x) where T : unmanaged => Recur(x); public static void F(int* x) { x[0] = Recur(x[0]); }",
        "static void Wait<T>(T x) where T : unmanaged { __syncthreads(); } public static void F(int* x) { if (threadIdx.x == 0) Wait(x[0]); }",
    ] {
        fs::write(&file, format!("static unsafe class Kernels {{ {body} }}")).unwrap();
        let cmd = gpu("check", &file, "nvidia").output().unwrap();
        assert!(!cmd.status.success(), "{body}");
        assert!(!String::from_utf8_lossy(&cmd.stderr).contains("panicked"));
    }
}

#[test]
fn generic_entries_are_closed_before_device_lowering() {
    let root = Path::new("examples/GpuGeneric");
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let text = success(gpu("emit", root, backend).args([
            "--specialize",
            "Copy<ushort>",
            "--specialize",
            "Fill<uint>",
        ]));
        assert!(text.contains("gpu_launch_Copy__ushort("));
        assert!(text.contains("gpu_launch_Fill__uint("));
        assert!(!text.contains("gpu_launch_Copy__float("));
        let doubles = success(gpu("emit", root, backend).args(["--specialize", "Copy<double>"]));
        assert!(doubles.contains("gpu_launch_Copy__double("));
        assert!(!doubles.contains("gpu_CsxxF64"));
    }
    for (args, needle) in [
        (vec!["Copy<float>"], "Kernels.Copy<int>"),
        (
            vec!["Copy<int>", "Copy<System.Int32>"],
            "duplicate GPU specialization",
        ),
        (vec!["Fill<byte>"], "Kernels.Fill<"),
        (vec!["Ghost<int>"], "no generic GPU entry"),
        (vec!["Fill<decimal>"], "unsupported GPU type"),
        (vec!["Copy"], "expected --specialize"),
    ] {
        let mut cmd = gpu("check", root, "ascend");
        for arg in args {
            cmd.args(["--specialize", arg]);
        }
        let result = cmd.output().unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(needle),
            "{cmd:?}: {result:?}"
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn generic_host_uses_concrete_types_through_a_forwarding_method() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let example = Path::new("examples/GpuGeneric");
    fs::copy(example.join("Kernels.csxx"), root.join("Kernels.csxx")).unwrap();
    let source = fs::read_to_string(example.join("Program.csxx"))
        .unwrap()
        .replace(
            "Kernels.Copy<float>(blocks, threads, a, b, count, stream)",
            "Forward.Copy<float>(blocks, threads, a, b, count, stream)",
        );
    fs::write(root.join("Program.csxx"),format!("{source}\nstatic class Forward {{ public static int Copy<U>(int g, int d, nint a, nint b, int n, nint stream) where U : unmanaged => Kernels.Copy<U>(g,d,a,b,n,stream); }}")).unwrap();
    let fail = gpu("check", root, "cpu")
        .args(["--specialize", "Copy<int>"])
        .output()
        .unwrap();
    assert!(
        !fail.status.success() && String::from_utf8_lossy(&fail.stderr).contains("Copy<float>"),
        "{fail:?}"
    );
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    let text = success(gpu("run", root, &backend).args([
        "--release",
        "--specialize",
        "Copy<float>",
        "--specialize",
        "Copy<int>",
    ]));
    assert!(text.contains("generic float and int verified"), "{text}");
}

#[test]
fn unsafe_block_control_flow_is_rejected_before_vendor_compilation() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Divergence.csxx");
    for body in [
        "if (threadIdx.x == 0) Wait();",
        "int lane = threadIdx.x; if (lane > 2) return; Wait();",
        "if (data[0] == 1) __syncthreads();",
        "bool stop = threadIdx.x == 0 && __syncthreads_or(1) != 0;",
        "int value = threadIdx.y > 1 ? __syncthreads_count(0) : 3;",
        "if (Lane() > 1) __syncthreads();",
        "int n = 0; if (threadIdx.z == 0) n = 1; if (n == 1) Wait();",
        "for (int i=0; i<threadIdx.x; i++) Wait();",
        "for (int i=0; i<4; i++) { Wait(); if(threadIdx.x == i) break; }",
        "for (int i=0; i<4; i++) { if(threadIdx.x == i) continue; Wait(); }",
        "int end = 8; while (end > 0) { Wait(); end -= threadIdx.x; }",
        "Maybe(threadIdx.x);",
    ] {
        fs::write(
            &source,
            format!(
                "static unsafe class Kernels {{
            public static void Bad(int* data) {{ {body} }}
            static void Maybe(int i) {{ if (i == 1) Wait(); }}
            static void Wait() {{ __syncthreads(); }}
            static int Lane() => threadIdx.y;
        }}"
            ),
        )
        .unwrap();
        for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
            let out = gpu("emit", &source, backend).output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success()
                    && out.stdout.is_empty()
                    && err.contains("divergent")
                    && err.contains("Divergence.csxx:"),
                "{body}: {out:?}"
            );
        }
    }
    fs::write(
        &source,
        "static unsafe class Kernels {
        public static void Good(int count) {
            int vote=__syncthreads_count(threadIdx.x < count);
            if (vote > 0 && blockIdx.x == 0) __syncthreads();
            if (threadIdx.x < count) { int i = 2; while (i > 0) i--; }
            __syncthreads();
        }
    }",
    )
    .unwrap();
    success(&mut gpu("check", &source, "ascend"));
    fs::write(
        &source,
        "static unsafe class Kernels {
        public static void Budget() {
            int* all = SharedInt(12288);
            all[threadIdx.x] = __syncthreads_count(1);
        }
    }",
    )
    .unwrap();
    success(&mut gpu("check", &source, "nvidia"));
    let out = gpu("check", &source, "ascend").output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("48 KiB"));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn simt_collectives_are_transitive_and_share_reserved_scratch() {
    let root = Path::new("examples/GpuCollectives");
    let cuda = success(&mut gpu("emit", root, "nvidia"));
    let asc = success(&mut gpu("emit", root, "ascend"));
    assert!(
        cuda.contains("__syncthreads_count(")
            && cuda.contains("__syncthreads_and(")
            && cuda.contains("__syncthreads_or(")
    );
    assert!(asc.contains("asc_atomic_add(votes, 1)"));
    assert_eq!(asc.matches("__ubuf__ int32_t csxx_votes[1];").count(), 1);
    assert!(asc.contains("gpu_Count(bool v0, __ubuf__ int32_t* csxx_votes)"));
    assert!(asc.contains("asc_reduce_add(uint32_t(value))"));
    assert!(cuda.contains("__match_all_sync(mask, value, pred)"));
    let model = tempfile::tempdir().unwrap();
    let start = asc.find("__global__ void gpu_Groups(").unwrap();
    let stop = asc.find("extern \"C\" int gpu_launch_Groups(").unwrap();
    fs::write(model.path().join("groups.hpp"), &asc[start..stop]).unwrap();
    let executable = model.path().join("warp_model");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    success(
        Command::new(clang)
            .args([
                "--driver-mode=g++",
                "-std=c++17",
                "-Werror",
                "-O2",
                "-pthread",
                "-Iruntime/gpu",
                "-I",
            ])
            .arg(model.path())
            .arg("tests/gpu/warp_model.cpp")
            .arg("-o")
            .arg(&executable),
    );
    success(&mut Command::new(executable));
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    if matches!(
        backend.as_str(),
        "cpu" | "ascend" | "nvidia" | "ascend-a2" | "ascend-a3"
    ) {
        let dir = tempfile::tempdir().unwrap();
        for file in ["Kernels.csxx", "Program.csxx"] {
            fs::copy(root.join(file), dir.path().join(file)).unwrap();
        }
        assert_eq!(
            success(gpu("run", dir.path(), &backend).arg("--release")),
            "SIMT collectives passed\n"
        );
    }
}

#[test]
fn aiv_collective_diagnostics_fail_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Wave.csxx");
    let locals = (0..130)
        .map(|i| format!("int x{i} = threadIdx.x;"))
        .collect::<String>();
    let header = format!("int* s = SharedInt(12288); {locals} __syncthreads();");
    let keep = (0..130)
        .map(|i| format!("s[threadIdx.x] += x{i};"))
        .collect::<String>();
    let budget = format!("{header} {keep}");
    // Only one of the 130 locals survives the barrier. Charging for
    // all of them used to reject this program even with a single warp.
    fs::write(&file,format!("static unsafe class Kernels {{ public static void Entry() {{ {header} s[threadIdx.x] = x129; }} }}")).unwrap();
    let plan: serde_json::Value =
        serde_json::from_str(&success(&mut gpu("plan", &file, "ascend-a2"))).unwrap();
    let frame = &plan["launch_abi"]["Entry"]["aiv_frame"];
    assert_eq!(frame["unoptimized_max_block_threads"], 0);
    assert_eq!(frame["scalar_locals"], 129);
    assert_eq!(frame["max_block_threads"], 1024);
    let partial = (0..96)
        .map(|i| format!("s[threadIdx.x] += x{i};"))
        .collect::<String>();
    fs::write(
        &file,
        format!(
            "static unsafe class Kernels {{ public static void Entry() {{ {header} {partial} }} }}"
        ),
    )
    .unwrap();
    let cpp = success(&mut gpu("emit", &file, "ascend-a2"));
    assert!(cpp.contains("if (bx * by * bz > 32) return 9;"));
    for (body, error) in [
        ("if (threadIdx.x > 0) __syncwarp();", "divergent"),
        ("int x = __shfl_sync(1u, 42, 0, 6);", "power of two"),
        ("int x = __reduce_add_sync(0u, 1);", "cannot be zero"),
        ("int* p = stackalloc int[3]; __syncthreads();", "stackalloc"),
        (
            "int x = blockIdx.x == 0 ? __shfl_sync(1u,1,0) : 0;",
            "uniform if",
        ),
        (budget.as_str(), "64 KiB"),
    ] {
        fs::write(
            &file,
            format!("static unsafe class Kernels {{ public static void Entry() {{ {body} }} }}"),
        )
        .unwrap();
        let out = gpu("emit", &file, "ascend-a2").output().unwrap();
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && out.stdout.is_empty()
                && message.contains(error)
                && message.contains("Wave.csxx:"),
            "{error} / {message}"
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn aiv_collectives_cover_warps_blocks_helpers_and_single_evaluation() {
    let model = tempfile::tempdir().unwrap();
    let path = model.path().join("Kernels.csxx");
    let collectives = include_str!("../examples/GpuCollectives/Kernels.csxx");
    let reduction = include_str!("../examples/GpuReduction/Kernels.csxx");
    let grid = include_str!("../examples/GpuGridSync/Kernels.csxx");
    let extra = r#"
    static int Fold(uint mask, int* x)
    {
        int v = *x;
        (*x)++;
        return __reduce_add_sync(mask, v);
    }

    public struct Unit { public int n; }
    public struct Nested { public Unit u; public bool valid; }
    static Nested Update(Nested d) {
        d.u.n += __syncthreads_count(d.valid);
        return d;
    }
    public static void Rec(int* dst, Nested d) {
        d.u.n += threadIdx.x;
        Nested f = d;
        f.valid = (threadIdx.x & 1) == 0;
        Nested result = Update(f);
        Unit u = result.u;
        dst[threadIdx.x] = u.n + (d.valid ? 1 : 0);
    }

    public static void Snapshot(int* dst) {
        int i = threadIdx.x;
        uint mask = __activemask();
        int n = __reduce_add_sync(mask, (int)(mask = 1u));
        dst[i] = n + (int)mask;
    }

    public static void Recycle(int* dst)
    {
        int lane = threadIdx.x;
        int pos = blockIdx.x*blockDim.x + lane;
        int persistent = lane+1;
        int* address = &persistent;
        int first = lane+3;
        __syncthreads();
        dst[pos] = first;
        __syncthreads();
        int second = lane+5;
        if (blockIdx.x == 0) {
            __syncthreads();
            dst[pos] += second;
        } else {
            second *= 2;
            __syncthreads();
            dst[pos] += second;
        }
        __syncthreads();
        int carry = lane;
        for (int i=0; i<3; ++i)
        {
            int old = carry;
            int count = __syncthreads_count(lane < i+1);
            carry = old + count;
        }
        dst[pos] += carry + *address;
    }

    static void Inc(int* p) { *p += threadIdx.x; }
    public static void Changes(int* output, int seed, int offset)
    {
        Inc(&seed);
        offset += threadIdx.x;
        output += threadIdx.x;
        int v = __syncthreads_count(seed > 4);
        *output = seed + offset + v;
    }

    public static void Mixed(int* outp, int* data, int* pred, float* keys)
    {
        int i = threadIdx.x + blockDim.x * (threadIdx.y + blockDim.y * threadIdx.z);
        int n = blockDim.x * blockDim.y * blockDim.z;
        int pos = i;
        uint mask = __activemask();
        uint peers = (i & 1) == 0 ? 0x55555555u : 0xaaaaaaaau;
        int value = i;
        int local = Fold(peers, &value);
        int prior = Fold(mask, &data[i]);
        uint any = __match_any_sync(mask, keys[i]);
        uint all = __match_all_sync(mask, keys[i], &pred[i]);
        uint whole = __shfl_sync(mask, mask, 0);
        int yes = __syncthreads_count((i % 3) != 0);
        outp[pos++] += __reduce_add_sync(mask, outp[i]++);
        outp[n + i] = pos == i + 1 && value == pos && whole == mask
            ? prior + local + yes : -1;
        outp[n * 2 + i] = (int)any;
        outp[n * 3 + i] = (int)all;
        outp[n * 4 + i] = __reduce_max_sync(mask, __reduce_add_sync(peers, i));
    }
"#;
    let source = format!(
        "{}\n{extra}\n{}\n{}",
        collectives.trim_end().strip_suffix('}').unwrap(),
        grid.split_once('{')
            .unwrap()
            .1
            .trim_end()
            .strip_suffix('}')
            .unwrap(),
        reduction.split_once('{').unwrap().1
    );
    fs::write(&path, source).unwrap();
    for backend in ["ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &path, backend))).unwrap();
        assert_eq!(plan["dispatch"]["Groups"], "ascend-serial-warp");
        assert_eq!(plan["dispatch"]["Mixed"], "ascend-serial-block");
        let abi = &plan["launch_abi"];
        assert_eq!(abi["Sum"]["aiv_frame"]["shared_bytes"], 128);
        assert_eq!(abi["Exchange"]["packed_grid_max_threads"], 1024);
        assert_eq!(abi["Sum"]["aiv_frame"]["unoptimized_bytes_per_lane"], 20);
        assert_eq!(abi["Sum"]["aiv_frame"]["bytes_per_lane"], 16);
        assert_eq!(abi["Groups"]["aiv_frame"]["bytes_per_lane"], 96);
        assert_eq!(
            abi["Groups"]["aiv_frame"]["unoptimized_bytes_per_lane"],
            133
        );
        assert_eq!(abi["Groups"]["aiv_frame"]["reused_local_slots"], 2);
        assert_eq!(abi["Recycle"]["aiv_frame"]["max_block_threads"], 1024);
        assert!(
            abi["Recycle"]["aiv_frame"]["reused_local_slots"]
                .as_u64()
                .unwrap()
                >= 1
        );
        assert_eq!(abi["Vote"]["aiv_frame"]["max_block_threads"], 1024);
        assert_eq!(abi["Warp"]["aiv_frame"]["lanes_per_phase"], 32);
        assert_eq!(abi["Warp"]["aiv_frame"]["max_block_threads"], 1024);
        let mixed = &abi["Mixed"]["aiv_frame"];
        assert_eq!(mixed["unoptimized_max_block_threads"], 800);
        assert_eq!(mixed["max_block_threads"], 1024);
        assert_eq!(mixed["unoptimized_bytes_per_lane"], 80);
        assert_eq!(mixed["bytes_per_lane"], 64);
        assert_eq!(mixed["ub_bytes"], 65536);
        let cpp = success(&mut gpu("emit", &path, backend));
        if backend == "ascend-a3" {
            continue;
        }
        let mut body = String::new();
        let mut launcher = false;
        for line in cpp[cpp.find("struct GpuDim").unwrap()..].lines() {
            if line.starts_with("extern \"C\" int gpu_launch_") {
                launcher = true;
            }
            if !launcher {
                body.push_str(line);
                body.push('\n');
            }
            if line == "}" {
                launcher = false;
            }
        }
        fs::write(model.path().join("aiv_body.hpp"), body).unwrap();
        let executable = model.path().join("collectives");
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
        success(
            Command::new(clang)
                .args(["-std=c++17", "-fno-exceptions", "-Werror", "-O2", "-I"])
                .arg(model.path())
                .arg("tests/gpu/aiv_collectives.cpp")
                .arg("-o")
                .arg(&executable),
        );
        success(&mut Command::new(executable));
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn warp_masks_partial_groups_and_invalid_participation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
static unsafe class Kernels {
    public static void Split(int* data) {
        int i = threadIdx.x;
        int lane = i % warpSize;
        uint mask = __activemask();
        int pass = mask == (i < 32 ? 0xffffffffu : 0x1fu) ? 1 : 0;
        if (i < 32) {
            if (lane % 2 == 0) {
                uint even = __ballot_sync(0x55555555u, lane < 4);
                int v = __shfl_sync(0x55555555u, lane, 2);
                uint g = __match_any_sync(0x55555555u, lane & 3);
                int sum = __reduce_add_sync(0x55555555u, lane);
                int min = __reduce_min_sync(0x55555555u, lane - 19);
                if (even != 5u || v != 2 || sum != 240 || min != -19 ||
                    g != ((lane & 3) == 0 ? 0x11111111u : 0x44444444u)) pass = 0;
            } else {
                __syncwarp(0xaaaaaaaau);
                int pred = 0;
                uint same = __match_all_sync(0xaaaaaaaau, (double)(lane & 1), &pred);
                uint odd = __reduce_or_sync(0xaaaaaaaau, 1u << lane);
                if (same != 0xaaaaaaaau || pred != 1 || odd != same) pass = 0;
                if (__any_sync(0xaaaaaaaau, lane == 7) != 1) pass = 0;
            }
        } else {
            if (__shfl_sync(mask, lane, 4) != 4) pass = 0;
        }
        __syncthreads();
        data[i] = pass;
    }
    public static void Mismatch() {
        if (threadIdx.x == 0) __syncwarp();
        else __syncthreads();
    }
    public static void Missing() { if (threadIdx.x == 0) __syncwarp(); }
    public static void Mixed() {
        if (threadIdx.x == 0) { int x = __reduce_min_sync(0xffffffffu, 0); }
        else { uint x = __reduce_min_sync(0xffffffffu, 0u); }
    }
    public static void WrongSource() { int x = __shfl_sync(0xffffffffu, threadIdx.x, 31); }
    public static void Width(int w) { int x = __shfl_sync(0xffffffffu, threadIdx.x, 0, w); }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
Check(cudaMalloc(out nint data, 148UL));
try {
    Check(Kernels.Split(1,37,data));
    for(int i=0; i<37; i++) if(Marshal.ReadInt32(data,i*4) != 1) throw new Exception("mask");
    if (Kernels.Mismatch(1,8) != 719 || Kernels.Missing(1,8) != 719 || Kernels.Mixed(1,8) != 719 ||
        Kernels.WrongSource(1,8) != 719 || Kernels.Width(1,8,3) != 719)
        throw new Exception("expected participation error");
    Console.WriteLine("passed");
} finally { cudaFree(data); }
"#,
    )
    .unwrap();
    assert_eq!(success(&mut gpu("run", root, "cpu")), "passed\n");
}

#[test]
fn warp_rejects_invalid_width_and_unsupported_masks() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Warp.csxx");
    for (expr, err) in [
        (
            "__shfl_sync(0xffffffffu, threadIdx.x, 1, 3)",
            "power of two",
        ),
        (
            "__shfl_down_sync(0xffffffffu, threadIdx.x, 1, 64)",
            "power of two",
        ),
        ("__any_sync(0u, 1)", "cannot be zero"),
        ("__reduce_add_sync(0u, 1)", "cannot be zero"),
        ("__reduce_min_sync(0x0000ffffu, 1)", "full warp mask"),
        ("(int)__match_any_sync(0x0000ffffu, 1)", "full warp mask"),
        ("__all_sync(0x0000ffffu, 1)", "full warp mask"),
    ] {
        fs::write(&file, format!("static unsafe class Kernels {{ public static void Test(int* p) {{ p[threadIdx.x] = {expr}; }} }}")).unwrap();
        let result = gpu("check", &file, "ascend").output().unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(err),
            "{result:?}"
        );
        if expr.contains("ffffu, 1)") {
            success(&mut gpu("check", &file, "nvidia"));
        }
    }
}

#[test]
fn warp_mask_proofs_join_calls_and_reject_unknown_or_mutated_sources() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    let source = |step: &str| {
        format!(
            r#"static unsafe class Kernels {{
    static uint Current() => __activemask();
    static uint Id(uint x) => x;
    static void Mutate(uint* x) {{ *x = 1u; }}
    static int Sum(uint m) => __reduce_add_sync(m, threadIdx.x);
    public static void Test(int* output, uint host) {{
        uint a = Current();
        uint b = Id(a);
        {step}
        int sum = Sum(b);
        output[threadIdx.x] = __shfl_sync(b, sum, 0);
    }}
}}"#
        )
    };
    for step in [
        "",
        "uint c = Id(0xffffffffu); b = c;",
        "if (threadIdx.x > 2) b = 0xffffffffu;",
    ] {
        fs::write(&file, source(step)).unwrap();
        success(&mut gpu("check", &file, "ascend"));
    }
    for step in [
        "b &= 0x7fffffffu;",
        "if (threadIdx.x == 0) a = 1u;",
        "b = host;",
        "if (threadIdx.x == 0) host = 0xffffffffu; b = host;",
        "Mutate(&b);",
        "uint* p = &a; *p = host;",
        "int other = Sum(host);",
        "uint other = Id(1u);",
        "b = __ballot_sync(a, threadIdx.x < 8);",
    ] {
        fs::write(&file, source(step)).unwrap();
        let result = gpu("check", &file, "ascend").output().unwrap();
        assert!(
            !result.status.success()
                && String::from_utf8_lossy(&result.stderr).contains("full warp mask"),
            "{step} {result:?}"
        );
        success(&mut gpu("check", &file, "nvidia"));
    }
}

#[test]
fn warp_match_predicates_write_only_external_slots() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    fs::write(
        &file,
        r#"static unsafe class Kernels {
        static uint Match(int x, int* p) => __match_all_sync(0xffffffffu, x, p);
        public static void Classify(int* x, int* predicates, uint* groups, int offset) {
            int i = threadIdx.x;
            uint m = Match(x[i], &offset);
            groups[i] = m | Match(offset, predicates + i);
        }
    }"#,
    )
    .unwrap();
    for backend in ["cpu", "nvidia", "ascend"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let effects = &plan["launch_abi"]["Classify"]["effects"];
        assert_eq!(effects["reads"], serde_json::json!([0]));
        assert_eq!(effects["writes"], serde_json::json!([1, 2]));
        assert_eq!(effects["warp_collective"], true);
    }
}

#[test]
fn precision_storage_and_conversions_share_the_same_source() {
    let example = Path::new("examples/GpuPrecision");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(example.join(name), root.join(name)).unwrap();
    }
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let source = success(&mut gpu("emit", root, backend));
        assert!(source.contains("csxx_f32_bf16(") && source.contains("csxx_f16_f32("));
        assert!(source.contains("uint16_t v3, uint16_t v4, int32_t v5"));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert!(
        success(gpu("run", root, &backend).arg("--release"))
            .ends_with(": FP16 and BF16 verified\n")
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn narrow_integers_widen_only_at_the_external_launch_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
static unsafe class Kernels {
    private static byte ByteValue(byte x) => x;
    private static sbyte SignedValue(sbyte x) => x;
    private static short ShortValue(short x) => x;
    private static ushort WordValue(ushort x) => x;
    public static void Store(int* p, byte a, sbyte b, short c, ushort d) {
        p[0] = ByteValue(a);
        p[1] = SignedValue(b);
        p[2] = ShortValue(c);
        p[3] = WordValue(d);
    }
    public static void Fill<T>(T* p, T value) where T : unmanaged { p[0] = value; }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
Check(cudaMalloc(out nint gpu,16UL));
Check(cudaMallocHost(out nint host,16UL));
try {
    Check(Kernels.Store(1,1,gpu,255,-128,-32768,65535));
    Check(cudaDeviceSynchronize());
    Check(cudaMemcpy(host,gpu,16UL,cudaMemcpyDeviceToHost));
    if (Marshal.ReadInt32(host,0) != 255 || Marshal.ReadInt32(host,4) != -128 ||
        Marshal.ReadInt32(host,8) != -32768 || Marshal.ReadInt32(host,12) != 65535)
        throw new Exception("Signed or unsigned launch arguments");
    Check(Kernels.Fill<byte>(1,1,gpu,(byte)235));
    Check(cudaDeviceSynchronize());
    Check(cudaMemcpy(host,gpu,4UL,cudaMemcpyDeviceToHost));
    if (Marshal.ReadInt32(host,0) != 235) throw new Exception("Generic byte scalar");
} finally { cudaFreeHost(host); cudaFree(gpu); }
"#,
    )
    .unwrap();
    let args = ["--specialize", "Fill<byte>"];
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        success(gpu("check", root, backend).args(args));
        let emitted = success(gpu("emit", root, backend).args(args));
        assert!(emitted.contains("static_cast<int8_t>(v2)"));
        assert!(emitted.contains("static_cast<uint16_t>(v4)"));
    }
    success(gpu("run", root, "cpu").args(args).arg("--release"));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn generic_half_arguments_and_compound_pointer_updates_round_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let template = fs::read_to_string("examples/GpuGeneric/Kernels.csxx").unwrap();
    let (declarations, _) = template.rsplit_once('}').unwrap();
    fs::write(
        root.join("Kernels.csxx"),
        format!(
            "{declarations}\n{}",
            r#"
    public static void Add(System.Half* h, CSharpX.BFloat16* b) {
        int i = 0;
        h[i++] += (System.Half)0.5f;
        h[i] = (System.Half)2.0f;
        b[0] *= (CSharpX.BFloat16)2.0f;
    }
}"#
        ),
    )
    .unwrap();
    fs::write(root.join("Program.csxx"), r#"
using System;
using System.Runtime.InteropServices;
using CSharpX;
using static Cuda;
Check(cudaMalloc(out nint h,4UL));
Check(cudaMalloc(out nint b,4UL));
Check(cudaMallocHost(out nint host,4UL));
try {
    Check(Kernels.Fill<Half>(1,2,h,(Half)1.0f,2));
    Check(Kernels.Fill<BFloat16>(1,2,b,(BFloat16)1.5f,2));
    Check(Kernels.Add(1,1,h,b));
    Check(cudaDeviceSynchronize());
    Check(cudaMemcpy(host,h,4UL,cudaMemcpyDeviceToHost));
    if (Marshal.ReadInt16(host,0) != 0x3e00 || Marshal.ReadInt16(host,2) != 0x4000) throw new Exception("FP16");
    Check(cudaMemcpy(host,b,4UL,cudaMemcpyDeviceToHost));
    if (Marshal.ReadInt16(host,0) != 0x4040 || Marshal.ReadInt16(host,2) != 0x3fc0) throw new Exception("BF16");
    Console.WriteLine("ok");
} finally {
    cudaFreeHost(host);
    cudaFree(h);
    cudaFree(b);
}
"#).unwrap();
    let flags = [
        "--specialize",
        "Fill<System.Half>",
        "--specialize",
        "Fill<CSharpX.BFloat16>",
    ];
    assert_eq!(
        success(gpu("run", root, "cpu").args(flags).arg("--release")),
        "ok\n"
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn scoped_tensors_borrow_dense_views_and_cannot_read_freed_memory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("Lib")).unwrap();
    for entry in fs::read_dir("libraries/TorchSharp").unwrap() {
        let path = entry.unwrap().path();
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("csxx" | "csxxproj")
        ) {
            fs::copy(&path, root.join("Lib").join(path.file_name().unwrap())).unwrap();
        }
    }
    fs::write(root.join("Test.csxxproj"),r#"<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/TorchSharp.csxxproj"/></ItemGroup></Project>"#).unwrap();
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchResident/Program.csxx"),
    )
    .unwrap();
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Transfers: 3844 bytes up, 4 bytes down\n"
    );
    fs::write(root.join("Program.csxx"),r#"
using System;
using TorchSharp;
using static TorchSharp.torch;
int errors = 0;
Tensor escaped;
Tensor stale;
var main = NewDisposeScope();
using (main) {
    var x = arange(12,dtype:float32).reshape(3,4).square();
    if (!x.is_device_resident || main.Uploads != 1 || main.Downloads != 0) throw new Exception("initial state");
    var last = x[2].relu();
    if (main.Downloads != 0 || main.Uploads != 1 || last[0].item() != 64 ||
        main.DownloadBytes != 16 || last[1].item() != 81 || main.Downloads != 1)
        throw new Exception("offset or repeated download");
    var inner = NewDisposeScope();
    using (inner) {
        try { main.Dispose(); } catch (InvalidOperationException) { errors++; }
        var held = x[1].relu();
        stale = x[2].square();
        escaped = held.MoveToOuterDisposeScope();
        if (inner.Uploads != 0 || inner.Downloads != 0 || inner.ReusedInputs != 2)
            throw new Exception("promote");
    }
    using (NewDisposeScope()) {
        try { stale[0].item(); } catch (InvalidOperationException) { errors++; }
        try { stale.square(); } catch (InvalidOperationException) { errors++; }
    }
    if (escaped[0].item() != 16) throw new Exception("escaped value");
    x[1].fill_(3.0f);
    if (x.is_device_resident || x[1].sum().item() != 12 || x[2,0].item() != 64)
        throw new Exception("invalidated alias");
    var data = last.values;
    data[1] = 7;
    if (last.relu()[1].item() != 7) throw new Exception("array alias");
    escaped.DetachFromDisposeScope();
}
main.Dispose();
if (escaped[1].item() != 25 || main.DeviceAllocations < 2) throw new Exception("lifetime");
try {
    using var fail = NewDisposeScope();
    var temporary = ones(4).relu();
    throw new ArgumentException("exit");
} catch (ArgumentException) {}
if (ones(4).square().is_device_resident) throw new Exception("leaked scope");
using (var metrics = NewDisposeScope()) {
    var a = ones(2,3,device: CPU,requires_grad:true);
    var b = ones(3,2,device: CPU);
    var native = a.matmul(b).relu().softmax(-1).sum();
    if (!native.is_cpu() || native.item() != 2.0f || metrics.DeviceAllocations != 0)
        throw new Exception("Forced CPU dispatched a kernel");
    var gpu = a.cuda(non_blocking:true);
    if (metrics.Uploads != 1 || !gpu.is_cuda || gpu.device_index != 0 ||
        gpu.device_type != DeviceType.CUDA || !gpu.is_device_resident || !object.ReferenceEquals(gpu.cuda(), gpu))
        throw new Exception("Device attachment");
    var copied = gpu.to("cuda:0",copy:true);
    var view = copied[1].clone();
    if (object.ReferenceEquals(copied, gpu) || metrics.Downloads != 0 || metrics.Uploads != 1 ||
        !view.is_device_resident || view[0].item() != 1.0f)
        throw new Exception("Nonlocal clone");
    var y = copied.square().to(DeviceType.CPU);
    if (!y.is_cpu() || !object.ReferenceEquals(y.to(CPU), y) || y.to(gpu).device_index != 0)
        throw new Exception("Placement change");
    y.sum().backward();
    if (a.grad is null || !a.grad.is_cpu() || a.grad.sum().item() != 12)
        throw new Exception("Copy gradient");
    int rejected = 0;
    try { a.matmul(gpu.t()); } catch (ArgumentException) { rejected++; }
    try { torch.cuda.set_device(1); } catch (InvalidOperationException) { rejected++; }
    try { a.cuda(CPU); } catch (ArgumentException) { rejected++; }
    if (rejected != 3) throw new Exception("Invalid device request");
#if CSXX_CPU
    if (torch.cuda.is_available() || torch.cuda.device_count() != 0 || cuda_is_available())
        throw new Exception("Simulation advertised a physical accelerator");
#else
    if (!torch.cuda.is_available() || torch.cuda.device_count() < 1) throw new Exception("Device not found");
#endif
    torch.cuda.synchronize();
}
using (var norm = NewDisposeScope()) {
    var x = ones(1,1536,device:CUDA,requires_grad:true);
    var r = ones(1,1536,device:CUDA);
    var w = ones(1536,device:CUDA);
    using var noGrad = no_grad();
    var y = torch.nn.functional.add_rms_norm(x,r,new long[] {1536},w,out Tensor combined);
    var z = torch.nn.functional.layer_norm(combined,new long[] {1536},w);
    if (!y.is_device_resident || !z.is_device_resident || !combined.is_device_resident || y.requires_grad ||
        norm.Uploads != 3 || norm.DeviceAllocations != 6 || norm.Downloads != 0 || norm.DevicePacks != 0)
        throw new Exception("Fused residual norm allocated intermediates");
    if (Math.Abs(y[0,1535].item() - 1.0f) > 0.00001f || combined[0,0].item() != 2 || z[0,3].item() != 0)
        throw new Exception("Fused residual output");
    nint start = new IntPtr(1024);
    nint offset = new IntPtr(1028);
    if (Kernels.LayerNorm(start,start,start,offset,2,3,1e-5f) != 1 ||
        Kernels.AddRmsNorm(start,start,start,offset,start,2,3,1e-5f) != 1 ||
        Kernels.RmsNorm(start,start,start,int.MaxValue,3,1e-5f) != 1 ||
        Kernels.RmsNorm(start,start,start,0,3,1e-5f) != 0)
        throw new Exception("Invalid normalization buffer accepted");
}
using (var projection = NewDisposeScope()) {
    var x = ones(1,1536,device:CUDA);
    var w = ones(35,1536,device:CUDA).narrow(0,1,33);
    var y = torch.nn.functional.linear(x,w);
    var z = torch.nn.functional.linear(x,w);
    if (!y.is_device_resident || !z.is_device_resident || projection.Uploads != 2 ||
        projection.Downloads != 0 || projection.DevicePacks != 0 || projection.DeviceAllocations != 4)
        throw new Exception("Transposed weight was packed");
    if (y[0,0].item() != 1536 || z[0,32].item() != 1536) throw new Exception("Projection offset");
}
using (var views = NewDisposeScope()) {
    var source = arange(192,dtype:float32).reshape(2,3,2,2,2,4).cuda();
    var reverse = source.T;
    var packed = reverse.reshape(-1);
    var slice = source.slice(-1,1,4,2).transpose(1,2);
    var rhs = source[0,0,0,0,0].slice(0,0,4,2);
    var sum = slice + rhs;
    var rows = sum.mean(2);
    var prob = sum.softmax(1);
    var avg = prob.sum(1);
    if (!rows.is_device_resident || !avg.is_device_resident || !packed.is_device_resident ||
        views.Uploads != 1 || views.Downloads != 0 || views.DevicePacks < 6 ||
        views.StreamSynchronizations != 0) throw new Exception("Strided host staging");
    if (packed[1].item() != 96 || packed[191].item() != 191 ||
        sum[1,1,2,1,1,1].item() != 193 || rows[0,0,0,0,1].item() != 37)
        throw new Exception("High rank projection");
    var checks = avg.values;
    for (int i = 0; i < checks.Length; i++)
        if (!(Math.Abs(checks[i] - 1.0f) < 0.0001f)) throw new Exception("Non-final softmax");
    try {
        using (var shortLived = NewDisposeScope()) { stale = ones(2,3,device:CUDA).t(); }
        stale.contiguous();
        throw new Exception("Expired strided storage was reused");
    } catch (InvalidOperationException) {}
}
using (var low = NewDisposeScope()) {
    var h = arange(60,dtype:float32).reshape(5,12).to_type(float16).cuda();
    var bf = h.to_type(bfloat16);
    var a = h.t().narrow(0,1,10).contiguous();
    var b = bf.slice(-1,1,12,2).t().to(CUDA,copy:true);
    var c = bf.t().to_type(float32);
    var d = h[1].expand(3,12).clone();
    if (low.Uploads != 1 || low.Downloads != 0 || low.DevicePacks != 4 ||
        low.DevicePackBytes != (50 + 30 + 60 + 36) * 2)
        throw new Exception("Strided low-precision host staging");
    if (a.ReadCpuFloat16(9) != 50 || b.ReadCpuBFloat16(29) != 59 ||
        c[3,4].item<float>() != 51 || d.ReadCpuFloat16(34) != 22)
        throw new Exception("Strided low-precision data");
}
using (var bits = NewDisposeScope()) {
    var h = new Half[65536];
    var b = new CSharpX.BFloat16[65536];
    for (int i = 0; i < 65536; i++) {
        h[i] = BitConverter.UInt16BitsToHalf((ushort)i);
        b[i] = BitConverter.UInt16BitsToBFloat16((ushort)i);
    }
    var x = tensor(h,device:CUDA).reshape(256,256).t().reshape(-1);
    var y = tensor(b,device:CUDA).reshape(256,256).t().clone();
    if (bits.DevicePacks != 2 || bits.Downloads != 0) throw new Exception("Unnecessary conversion");
    for (int i = 0; i < 65536; i++) {
        int expected = (i % 256) * 256 + i / 256;
        if (BitConverter.HalfToUInt16Bits(x.ReadCpuValue<Half>(i)) != expected ||
            BitConverter.BFloat16ToUInt16Bits(y.ReadCpuValue<CSharpX.BFloat16>(i)) != expected)
            throw new Exception("Strided storage changed raw bits");
    }
}
Console.WriteLine(errors);
"#).unwrap();
    assert_eq!(success(gpu("run", root, &backend).arg("--release")), "3\n");
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchIndex.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor indexing passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchEmbedding.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Embedding passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchModule.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Custom module passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchGates.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "SwiGLU passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchVq/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "VQ passed, 32 points, 32 codes, 64 features\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchConv/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Conv1d passed, 32 positions, 64 input and 64 output channels\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchActivation/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "ELU, Hardswish and Softplus passed for 1031 values and gradients\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchPool/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Pool, adaptive average and unpool passed for 210 pixels\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchSampling/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Sampling passed, top-p 8x256, MTP 4x64x256, 2 drafts accepted\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchInt8/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "INT8 passed, 32x128 and 32x64, 2176 bytes at K=64\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchMla/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "MLA passed, 32 tokens, 3 chunks, 6400 cache bytes\n"
    );

    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchExperts/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "MoE experts passed, 256 assignments, 32 experts, 64x128x64\n"
    );

    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchRouting/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "MoE routing passed, 32 rows, 32 and 256 experts, top 8\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/TorchTransformer/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "GQA decoder, 4 steps, final token 39\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchExtrema.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Greedy selection passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchKV.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Rotary and KV cache passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchCheckpoint.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "TorchSharp binary checkpoints passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchModulePlacement.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Module placement passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchReverse.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Reverse graph passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchExtensions.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor extensions passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchAxes.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Axis reduction and dtype checks passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMinMax.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Extrema, indices and tie gradients passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchScans.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Cumulative scans and truth reductions passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchProjection.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Fused gate and up projection passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchAliases.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "TorchSharp aliases passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchRanking.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor ranking passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchScope.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "TorchSharp dispose scopes passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMoments.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "TorchSharp moments passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchScatter.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "TorchSharp scatter passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchJoins.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Axis joins and pitched copies passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchGelu.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "GELU and resident updates passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchDistance.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Distance gradients and validation passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchConv.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Convolution layers and window validation passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchPacked.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "INT8 storage, rounding and versions passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchQuantized.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Affine quantization, channels and gradients passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchGenerator.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Generator and named views passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchSampling.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Draft and nucleus boundaries passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchSize.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Size and unflatten passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchDistributions.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Distribution sampling and state replay passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchInit.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Initialization, scalar precision and gradients passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchDropout.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Dropout modes and replay passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchTriangle.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Triangular masks, diagonal views and gradients passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchClassification.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Sparse cross entropy, NLL and logsumexp passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchPool.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Pooling edge cases passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchActivation.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Activation, clamp and alias checks passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchChannelNorm.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Channel normalization passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchLosses.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor loss tests passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchOptimizers.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Optimizer updates and ownership passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchResize.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Interpolation geometry and gradients passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchShuffle.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Shuffle classes and bilinear passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchGrid.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Affine grids and sampling gradients passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchContainers.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Module and parameter containers passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchRecurrent.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Recurrent passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchTransformerLayers.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Transformer layers passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchRanges.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Typed ranges passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchArithmetic.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Arithmetic passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchData.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Typed data passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchDivision.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Division modes passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchPower.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor power passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchCompound.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Compound pointwise passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchViewUpdates.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "View updates passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMatrixLayouts.csxx"),
    )
    .unwrap();
    let trace = gpu("run", root, &backend)
        .args(["--release", "--trace-launches"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&trace.stderr);
    assert!(trace.status.success(), "{log}");
    assert_eq!(
        String::from_utf8_lossy(&trace.stdout),
        "Transposed products passed\n"
    );
    let calls: Vec<_> = log
        .lines()
        .filter_map(|s| s.strip_prefix("CSXX_GPU_LAUNCH|"))
        .collect();
    // The first two multiplications make the inputs resident. No gather
    // or other intermediate device kernel may precede any contraction.
    assert_eq!(
        calls,
        [
            "Mul|0",
            "Mul|0",
            "MatmulLeftT|0",
            "MatmulBothT|0",
            "BatchMatmulLeftT|0",
            "BatchMatmulBothT|0"
        ]
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchContractions.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Contractions passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchListInputs.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor lists passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchInputs.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Typed input factories passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchReal.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch real math passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMovement.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch movement passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchStrided.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch strided views passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMetadata.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch metadata passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchFactories.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch factories passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchTriangular.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch triangular solve passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchLU.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch LU passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchDeterminants.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch determinants passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchQR.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch QR passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchBuffers.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Shared array buffers passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMatrixExp.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch matrix exponential passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchSVD.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch SVD passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMatrixNorm.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch matrix norms passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchEigh.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch eigh passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchPinv.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch pseudo-inverse passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchLeastSquares.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch least squares passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchLDL.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch LDL passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchComplex.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Complex storage and conjugate views passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchComplexMath.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Complex products, branch cuts and gradients passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchFFT.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Fourier transforms, frequencies and adjoints passed\n"
    );
    fs::write(root.join("Program.csxx"), include_str!("gpu/TorchEig.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch eig passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchPolynomials.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch orthogonal polynomials passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchGamma.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch gamma functions passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchBessel.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch Bessel and Airy passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchIntegerBits.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch integer bits passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchIeee.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch IEEE words passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchExponents.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch binary exponents passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchLogPairs.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch log pairs passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchCalculus.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch calculus passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchPrefix.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch prefix extrema passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchSearch.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch ordered search passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchHistogram.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch histograms passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchStatistics.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Torch statistics passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchMasks.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Tensor comparisons passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        include_str!("gpu/TorchNumeric.csxx"),
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Typed tensors passed\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn matrix_tile_chooses_the_target_and_bounds_every_extent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Kernels.csxx", "Program.csxx"] {
        fs::copy(Path::new("examples/GpuMatmul").join(file), root.join(file)).unwrap();
    }
    let reference = success(&mut gpu("mlir", root, "cpu"));
    assert!(
        reference.contains("matrix buffer 2 too small") && reference.contains("iter_args(%acc")
    );
    for (backend, engine) in [
        ("nvidia", "cuda-simt-matmul"),
        ("ascend", "ascend-simt-matmul"),
        ("ascend-a2", "aclnnMm"),
        ("ascend-a3", "aclnnMm"),
        ("cpu", "host-matmul"),
    ] {
        success(&mut gpu("check", root, backend));
        assert_eq!(success(&mut gpu("mlir", root, backend)), reference);
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let tile = &plan["tiles"][0];
        assert_eq!(plan["dispatch"]["Matmul"], engine);
        let abi = &plan["launch_abi"]["Matmul"];
        assert_eq!(abi["raw_launch"], false);
        assert!(abi["layout"].is_null() && abi["parameters"][3]["raw_offset"].is_null());
        if engine == "aclnnMm" {
            assert_eq!(abi["kind"], "aclnn");
            assert!(abi["launcher"].is_null() && abi["stream_index"].is_null());
            assert!(abi["parameters"][3]["host_index"].is_null());
        } else {
            assert_eq!(abi["kind"], "tile");
            assert_eq!(abi["launcher"], "gpu_launch_Matmul");
            assert_eq!(abi["stream_index"], 6);
            assert_eq!(abi["parameters"][3]["host_index"], 3);
        }
        if backend == "cpu" {
            assert_eq!(abi["parameters"][3]["cpu_capture_offset"], 24);
            assert_eq!(abi["cpu_capture_bytes"], 48);
        }
        if backend == "nvidia" {
            assert!(abi["portable_capture_bytes"].is_null());
        } else {
            assert_eq!(abi["parameters"][3]["portable_capture_offset"], 24);
            assert_eq!(abi["portable_capture_bytes"], 48);
        }
        assert_eq!(
            plan["lowering"],
            if backend == "nvidia" || engine == "aclnnMm" {
                "mixed"
            } else {
                engine
            }
        );
        let batch = plan["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "BatchMatmul")
            .unwrap();
        assert_eq!(batch["batch_count_args"], serde_json::json!([6, 7]));
        let broadcast = plan["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "BroadcastMatmulBothT")
            .unwrap();
        assert_eq!(broadcast["operation"], "broadcast_matmul");
        assert_eq!(
            broadcast["batch_shape_args"],
            serde_json::json!([[6, 7], [8, 9]])
        );
        assert_eq!(broadcast["left_transposed"], true);
        assert_eq!(broadcast["right_transposed"], true);
        assert!(broadcast.get("batch_count_args").is_none());
        assert_eq!(
            plan["dispatch"]["BroadcastMatmulBothT"],
            if engine == "aclnnMm" {
                "aclnnMatmul"
            } else {
                engine
            }
        );
        assert_eq!(
            plan["dispatch"]["BatchMatmulT"],
            if engine == "aclnnMm" {
                "aclnnBatchMatMul"
            } else {
                engine
            }
        );
        assert_eq!(tile["operation"], "matmul");
        for (entry, dtype, bytes) in [
            ("Matmul", "f32", 4),
            ("MatmulHalf", "f16", 2),
            ("MatmulBFloat", "bf16", 2),
        ] {
            let t = plan["tiles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == entry)
                .unwrap();
            assert_eq!(t["dtype"], dtype);
            assert_eq!(t["accumulate"], "f32");
            assert_eq!(t["element_bytes"], bytes);
            let dispatch = if backend == "nvidia" && bytes == 2 {
                "cuda-arch-matmul"
            } else {
                engine
            };
            assert_eq!(plan["dispatch"][entry], dispatch);
        }
        let weight = plan["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "MatmulT")
            .unwrap();
        assert_eq!(tile["left_transposed"], false);
        assert_eq!(weight["left_transposed"], false);
        for (name, right, bytes) in [
            ("MatmulLeftT", false, 4224),
            ("MatmulBothT", true, 4352),
            ("BatchMatmulLeftT", false, 4224),
            ("BatchMatmulBothT", true, 4352),
        ] {
            let entry = plan["tiles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap();
            assert_eq!(entry["left_transposed"], true);
            assert_eq!(entry["right_transposed"], right);
            assert_eq!(entry["simt_shared_bytes"], bytes);
            assert_eq!(
                entry.get("simt_single_row_columns_per_block").is_some(),
                right
            );
            assert_eq!(
                entry.get("batch_count_args").is_some(),
                name.starts_with("Batch")
            );
        }
        assert_eq!(weight["right_transposed"], true);
        assert_eq!(weight["simt_shared_bytes"], 4224);
        assert_eq!(weight["simt_single_row_columns_per_block"], 8);
        assert_eq!(tile["right_transposed"], false);
        assert_eq!(tile["simt_shared_bytes"], 4096);
        assert_eq!(tile["simt_tile_mkn"], serde_json::json!([32, 16, 32]));
        let device = success(&mut gpu("emit", root, backend));
        let host = success(&mut gpu("bindings", root, backend));
        assert!(!device.contains("serial_Matmul"));
        if engine == "aclnnMm" {
            assert!(
                host.contains("aclnnMmGetWorkspaceSize")
                    && host.contains("CSharpX.Gpu.AscendMm.Run")
            );
            assert!(!host.contains("gpu_launch_Matmul") && !device.contains("gpu_launch_Matmul"));
            assert!(host.contains("aclnnMatmulGetWorkspaceSize"));
            assert!(!host.contains("gpu_launch_BroadcastMatmul"));
        } else {
            assert!(host.contains("gpu_launch_Matmul") && device.contains("gpu_launch_Matmul"));
            assert!(device.contains("gpu_launch_BroadcastMatmul"));
            assert!(device.contains("batch / inner") && device.contains("batch % inner"));
            assert!(!host.contains("aclnnMm"));
        }
    }
    // No device library is needed to dispatch a pure CANN operator.
    success(gpu("build", root, "ascend-a2").env("CSXX_BISHENG", root.join("does-not-exist")));
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Matmul 33x17 by 17x35, empty sum and guards passed\n"
    );
    let file = root.join("Kernels.csxx");
    fs::write(&file, "using System; static unsafe class Kernels { public static void Wrong(Half* x, float* y, Half* z, int m, int k, int n) { TileMatmul(x,y,z,m,k,n); } }").unwrap();
    let result = gpu("check", &file, "nvidia").output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("TileMatmul"));
    fs::write(
        &file,
        r#"static unsafe class Kernels {
            public static void Bad(float* a,float* b,float* c,int m,int k,int n,int x,int y,int p,int q)
                => TileBatchMatmul(a,b,c,m,k,n,x,p,y,q);
        }"#,
    )
    .unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let invalid = gpu("check", &file, backend).output().unwrap();
        assert!(!invalid.status.success(), "{backend}: {invalid:?}");
        assert!(
            String::from_utf8_lossy(&invalid.stderr)
                .contains("expected 10 arguments in declaration order"),
            "{invalid:?}"
        );
    }
    for body in [
        "TileMatmul(a,b,c,n,k,m);",
        "TileMatmul(a,a,c,m,k,n);",
        "TileMatmul(a,b,c,m,k,n); c[0] = 1;",
        "TileMatmul(a,b,c,m,k,n+1);",
    ] {
        fs::write(&file, format!("static unsafe class Kernels {{ public static void Bad(float* a,float* b,float* c,int m,int k,int n) {{ {body} }} }}")).unwrap();
        let result = gpu("check", &file, "ascend-a2").output().unwrap();
        assert!(!result.status.success(), "{body}: {result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("tile"));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn texture_objects_validate_views_lifetime_graph_replay_and_sampling() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(
            Path::new("examples/GpuTextures").join(file),
            root.join(file),
        )
        .unwrap();
    }
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let launch = &plan["launch_abi"];
        assert_eq!(launch["Fill"]["images"][0]["access"], "write");
        assert_eq!(launch["Read"]["images"][0]["x_unit"], "bytes");
        assert_eq!(launch["Read"]["images"][1]["kind"], "texture");
        assert_eq!(launch["Read"]["images"][1]["rank"], 2);
        assert_eq!(launch["Read"]["images"][1]["input"], 1);
        assert_eq!(launch["Fetch"]["images"][0]["element"], "int");
        assert_eq!(launch["Fetch"]["images"][0]["x_unit"], "elements");
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Surface, texture, linear fetch and mip filtering passed\n"
    );
    fs::copy("tests/gpu/TextureState.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Texture state passed\n"
        );
    }
    fs::copy("tests/gpu/TextureOps.csxx", root.join("Kernels.csxx")).unwrap();
    fs::copy("tests/gpu/TextureSampling.csxx", root.join("Program.csxx")).unwrap();
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Image dimensions, formats and boundaries passed\n"
    );
}

#[test]
fn conditional_graphs_bind_handles_and_snapshot_nested_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(
            Path::new("examples/GpuConditional").join(file),
            root.join(file),
        )
        .unwrap();
    }
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        for name in ["Begin", "Step", "Once"] {
            let entry = &plan["launch_abi"][name];
            assert_eq!(entry["conditional_handles"], serde_json::json!([1]));
            assert_eq!(entry["raw_extent"], 16);
        }
        let code = success(&mut gpu("emit", root, backend));
        assert!(code.contains(if backend == "nvidia" {
            "cudaGraphSetConditional("
        } else {
            "csxx_set_condition("
        }));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Conditional graph passed 5 launches and 17 iterations\n"
    );
    fs::copy("tests/gpu/ConditionalState.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Conditional state passed\n"
        );
    }
}

#[test]
fn texture_handles_require_direct_consistent_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    for (method, diagnostic) in [
        (
            "cudaGraphSetConditional(7UL,1U);",
            "a graph conditional handle passed directly",
        ),
        (
            "cudaGraphSetConditional(t,0U); t++;",
            "only as a graph conditional handle",
        ),
        (
            "cudaGraphSetConditional(t,0U); y[0]=tex2D<float>(t,1,2);",
            "conflicting handle types",
        ),
        (
            "y[0]=tex2D<float>(t+1UL,1,2);",
            "passed directly from a ulong parameter",
        ),
        ("y[0]=tex2D<float>(t,1,2);t=0UL;", "only as an image handle"),
        (
            "y[0]=tex2D<float>(t,1,2)+surf1Dread<float>(t,0);",
            "conflicting image types",
        ),
        (
            "y[0]=tex2D<long>(t,1,2);",
            "expected float, int or uint image elements",
        ),
        (
            "BlockWrite(y,1); y[0]=1; surf1Dwrite<float>(1,t,0);",
            "surface writes require a separate entry",
        ),
    ] {
        fs::write(&file,format!("static unsafe class Kernels {{ public static void Bad(float* y, ulong t) {{ {method} }} }}")).unwrap();
        let result = gpu("check", &file, "ascend-a2").output().unwrap();
        assert!(!result.status.success(), "{method}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{method}: {result:?}"
        );
    }
    fs::write(
        &file,
        r#"static unsafe class Kernels {
        private static T Read<T>(ulong id) where T:unmanaged => surf1Dread<T>(id,0);
        private static void Store(ulong id, int x) => surf1Dwrite<int>(x,id,4);
        public static void Copy(ulong id) { Store(id,Read<int>(id)); }
    }"#,
    )
    .unwrap();
    let plan: serde_json::Value =
        serde_json::from_str(&success(&mut gpu("plan", &file, "ascend-a2"))).unwrap();
    assert_eq!(
        plan["launch_abi"]["Copy"]["images"][0]["access"],
        "read_write"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn texture_cuda_abi_keeps_object_ids_and_resource_unions() {
    mock_cuda_abi(
        "cuda_textures.c",
        "CudaTextures.csxx",
        "CUDA texture ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn array_cuda_abi_keeps_extents_alignment_and_stack_arguments() {
    mock_cuda_abi(
        "cuda_arrays.c",
        "CudaArrays.csxx",
        "CUDA array ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn array_regions_mip_handles_and_element_widths_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuArrays").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "RGBA arrays, mip levels, layered copies and row guards passed\n"
    );
    fs::copy("tests/gpu/ArrayState.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Array state passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn volume_cuda_abi_preserves_nested_structs_and_size_t_arguments() {
    mock_cuda_abi(
        "cuda_volume.c",
        "CudaVolume.csxx",
        "CUDA volume ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn memory_mapped_kernel_and_inferred_copies_respect_boundaries_and_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuMemory").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Mapped kernel and three inferred copies passed\n"
    );
    fs::copy("tests/gpu/MemoryGuards.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Memory bounds and ownership passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn managed_memory_hints_and_queries_intersect_every_touched_page() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuManaged").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    // Managed memory support is product-specific even on the same backend.
    let backend = std::env::var("CSXX_TEST_GPU_UVM").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Managed prefetch and 524288 results passed\n"
    );
    fs::copy("tests/gpu/ManagedPages.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Managed pages passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn memory_cuda_abi_preserves_native_pointer_attributes_and_registration_flags() {
    mock_cuda_abi(
        "cuda_memory.c",
        "CudaMemory.csxx",
        "CUDA memory ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn stream_event_ordering_and_invalid_handle_validation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuStreams").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Two streams, 1027 ordered results\n"
    );
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
if (cudaStreamCreateWithFlags(out nint s, 2U) != 1 || s != IntPtr.Zero ||
    cudaEventCreateWithFlags(out nint e, 8U) != 1 || e != IntPtr.Zero ||
    cudaEventCreateWithFlags(out e, cudaEventInterprocess) != 1 ||
    cudaEventCreateWithFlags(out e, 6U) != cudaErrorNotSupported ||
    cudaHostAlloc(out nint storage, 8UL, 8U) != cudaErrorInvalidValue ||
    storage != IntPtr.Zero) throw new Exception("Invalid flags");
Check(cudaStreamCreate(out s));
Check(cudaEventCreate(out e));
Check(cudaEventCreateWithFlags(out nint disabled, cudaEventDisableTiming));
if (cudaEventElapsedTime(out float ms, e, e) != 400 ||
    cudaEventRecordWithFlags(e, s, 1U) != cudaErrorNotSupported ||
    cudaStreamWaitEvent(s, e, 1U) != cudaErrorNotSupported ||
    cudaStreamDestroy(e) != 400 || cudaEventDestroy(s) != 400) throw new Exception("Type validation");
Check(cudaEventRecord(e));
Check(cudaEventRecordWithFlags(disabled, s));
Check(cudaEventElapsedTime(out ms, e, e));
if (ms != 0.0f || cudaEventElapsedTime(out ms, e, disabled) != 400)
    throw new Exception("Timing flag");
Check(cudaEventDestroy(e));
Check(cudaEventDestroy(disabled));
Check(cudaStreamDestroy(s));
Check(cudaStreamCreate(out nint next));
if (s == next || cudaEventDestroy(e) != 400 || cudaStreamQuery(s) != 400 ||
    cudaStreamDestroy(s) != 400 || cudaStreamWaitEvent(next, e) != 400 ||
    cudaMallocAsync(out storage, 8UL, s) != 400 || storage != IntPtr.Zero ||
    cudaMemsetAsync(IntPtr.Zero, 0, 8UL, s) != 400 ||
    cudaMemcpyAsync(IntPtr.Zero, IntPtr.Zero, 8UL, 1, s) != 400)
    throw new Exception("Stale handle");
Check(cudaStreamDestroy(next));
"#,
    )
    .unwrap();
    success(gpu("run", root, "cpu").arg("--release"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn launch_attributes_priority_snapshots_and_managed_stream_associations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::copy("examples/GpuDag/Kernels.csxx", root.join("Kernels.csxx")).unwrap();
    fs::copy("tests/gpu/AttributeState.csxx", root.join("Program.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Stream associations and graph attributes passed\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn stream_cuda_abi_keeps_flags_signed_priority_ids_and_size_t() {
    mock_cuda_abi(
        "cuda_streams.c",
        "CudaStreams.csxx",
        "CUDA stream ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn raw_launch_cuda_abi_passes_dim3_by_value_and_untruncated_sizes() {
    mock_cuda_abi(
        "cuda_launch.c",
        "CudaLaunch.csxx",
        "CUDA launch ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn raw_launch_uses_device_widths_before_host_argument_widening() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuLaunch").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let abi = &plan["launch_abi"]["Affine"];
        assert_eq!(abi["layout"], "8112482");
        assert_eq!(abi["raw_extent"], 26);
        assert_eq!(abi["stream_index"], 6);
        assert_eq!(abi["raw_launch"], true);
        assert_eq!(abi["parameters"][0]["address_space"], "global");
        assert_eq!(abi["parameters"][0]["host_type"], "nint");
        assert_eq!(
            abi["parameters"][2]["field_path"],
            serde_json::json!(["add"])
        );
        for (i, (width, host, offset)) in [
            (8, 8, 0),
            (1, 4, 8),
            (1, 4, 9),
            (2, 4, 10),
            (4, 4, 12),
            (8, 8, 16),
            (2, 2, 24),
        ]
        .into_iter()
        .enumerate()
        {
            let leaf = &abi["parameters"][i];
            assert_eq!(leaf["raw_bytes"], width);
            assert_eq!(leaf["align"], width);
            assert_eq!(leaf["host_bytes"], host);
            assert_eq!(leaf["raw_offset"], offset);
            assert_eq!(leaf["host_index"], 7 + i);
            assert!(leaf["cpu_capture_offset"].is_null());
        }
        let bindings = success(&mut gpu("bindings", root, backend));
        if backend == "nvidia" {
            assert!(bindings.contains("gpu_symbol_Affine"));
        } else {
            assert!(bindings.contains("return \"8112482\";"));
        }
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Seven kernel parameters and 259 results passed\n"
    );
    fs::write(root.join("Program.csxx"), r#"
using System;
using static Cuda;
var f = Kernel("Affine");
var g = new dim3(1);
var b = new Dim3(16, 2, 1);
Check(cudaGetKernel(out nint handle,f));
Check(cudaFuncSetCacheConfig(f,cudaFuncCachePreferShared));
Check(cudaFuncSetSharedMemConfig(f,cudaSharedMemBankSizeDefault));
if (cudaFuncSetCacheConfig(IntPtr.Zero,0) != cudaErrorInvalidDeviceFunction ||
    cudaFuncSetSharedMemConfig(IntPtr.Zero,0) != cudaErrorInvalidDeviceFunction ||
    cudaFuncSetCacheConfig(f,-1) != cudaErrorInvalidValue ||
    cudaFuncSetSharedMemConfig(f,3) != cudaErrorInvalidValue)
    throw new Exception("Kernel cache policy");
if (handle != f || cudaLaunchKernel(IntPtr.Zero,g,b,IntPtr.Zero) != cudaErrorInvalidDeviceFunction ||
    cudaFuncGetParamInfo(f,7UL,out ulong size,out ulong offset) != cudaErrorInvalidValue ||
    cudaLaunchKernel(f,g,b,IntPtr.Zero) != cudaErrorInvalidValue ||
    cudaLaunchKernel(f,g,b,IntPtr.Zero,1UL) != cudaErrorNotSupported ||
    cudaLaunchKernel(f,new dim3(0),b,IntPtr.Zero) != cudaErrorInvalidConfiguration ||
    cudaLaunchKernel(f,g,new dim3(1024,1,2),IntPtr.Zero) != cudaErrorInvalidConfiguration)
    throw new Exception("Launch validation");
unsafe {
    nint* p = stackalloc nint[7];
    p[0] = IntPtr.Zero;
    if (cudaLaunchKernel(f,g,b,(nint)p) != cudaErrorInvalidValue) throw new Exception("Null parameter address");
}
Console.WriteLine("Launch validation passed");
"#).unwrap();
    assert_eq!(
        success(&mut gpu("run", root, "cpu")),
        "Launch validation passed\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn driver_cuda_abi_preserves_query_status_and_foreign_notification_handle() {
    mock_cuda_abi(
        "cuda_driver.c",
        "CudaDriver.csxx",
        "CUDA driver ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn two_process_ipc_preserves_guards_and_closes_imports_before_exports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuIpc").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "IPC passed 2 processes, 2051 updates and 13 guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn ipc_cuda_abi_preserves_by_value_memory_and_event_handles() {
    mock_cuda_abi("cuda_ipc.c", "CudaIpc.csxx", "CUDA ipc ABI passed\n");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn ascend_primary_context_preserves_the_callers_thread_and_balances_references() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join(format!("libprimary{}", std::env::consts::DLL_SUFFIX));
    success(
        Command::new(std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into()))
            .args([
                "-std=c11",
                "-fPIC",
                "-shared",
                "-pthread",
                "tests/gpu/ascend_primary.c",
                "-o",
            ])
            .arg(&library),
    );
    let install = |file: &Path, name: &Path| {
        let source = fs::read_to_string(file)
            .unwrap()
            .replace("\"ascendcl\"", &format!("{:?}", library));
        fs::write(root.join(name), source).unwrap();
    };
    for item in fs::read_dir("runtime/gpu").unwrap() {
        let path = item.unwrap().path();
        if path.extension().is_some_and(|s| s == "csxx") {
            install(&path, Path::new(path.file_name().unwrap()));
        }
    }
    install(
        Path::new("tests/gpu/AscendPrimary.csxx"),
        Path::new("Program.csxx"),
    );
    for (symbols, profile) in [
        ("CSXX_ASCEND", None),
        ("CSXX_ASCEND;CSXX_ASCEND_A2", Some("--release")),
    ] {
        fs::write(
            root.join("Probe.csxxproj"),
            format!(
                r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup>
                <DefineConstants>{symbols}</DefineConstants>
                </PropertyGroup></Project>"#
            ),
        )
        .unwrap();
        assert_eq!(
            success(
                Command::new(env!("CARGO_BIN_EXE_csxx"))
                    .arg("run")
                    .arg(root)
                    .args(profile)
                    .env("CSXX_GC_STRESS", "1")
            ),
            "Ascend primary context passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn ascend_device_symbols_are_isolated_retryable_and_bound_to_the_selected_device() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join(format!("libsymbol_test{}", std::env::consts::DLL_SUFFIX));
    success(
        Command::new(std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into()))
            .args([
                "-std=c11",
                "-fPIC",
                "-shared",
                "tests/gpu/ascend_symbols.c",
                "-o",
            ])
            .arg(&library),
    );
    let bindings = success(&mut gpu(
        "bindings",
        Path::new("examples/GpuSymbols"),
        "ascend-a2",
    ));
    let host = bindings
        .lines()
        .find(|s| s.contains("gpu_launch_Apply"))
        .unwrap()
        .split('"')
        .nth(1)
        .unwrap();
    fs::write(
        root.join("Bindings.csxx"),
        bindings.replace(host, library.to_str().unwrap()),
    )
    .unwrap();
    fs::write(
        root.join("Probe.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup>
        <DefineConstants>CSXX_ASCEND;CSXX_GPU_HOST;CSXX_ASCEND_A2;CSXX_GPU_SYMBOLS</DefineConstants>
        </PropertyGroup></Project>"#,
    )
    .unwrap();
    for item in fs::read_dir("runtime/gpu").unwrap() {
        let file = item.unwrap().path();
        if file.extension().is_some_and(|s| s == "csxx") {
            let source = fs::read_to_string(&file)
                .unwrap()
                .replace("\"ascendcl\"", &format!("{library:?}"));
            fs::write(root.join(file.file_name().unwrap()), source).unwrap();
        }
    }
    fs::copy("tests/gpu/AscendSymbols.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(
                Command::new(env!("CARGO_BIN_EXE_csxx"))
                    .arg("run")
                    .arg(root)
                    .args(profile)
            ),
            "Ascend symbol storage passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn device_symbols_keep_public_abi_and_replay_graph_copies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuSymbols").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        success(&mut gpu("check", root, backend));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let apply = &plan["launch_abi"]["Apply"];
        assert_eq!(apply["source_count"], 1);
        assert_eq!(apply["raw_extent"], 8);
        assert_eq!(apply["globals"][0]["constant"], true);
        assert_eq!(apply["globals"][0]["effects"]["read"], true);
        assert_eq!(apply["globals"][2]["effects"]["write"], true);
        assert_eq!(apply["globals"][3]["effects"]["read"], true);
        assert_eq!(apply["globals"][3]["effects"]["write"], true);
        if backend == "nvidia" {
            assert!(apply["globals"][0]["host_index"].is_null());
        } else {
            assert_eq!(apply["globals"][0]["host_index"], 8);
            assert_eq!(apply["portable_capture_bytes"], 56);
        }
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Device symbols passed 64 values and 5 launches\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn symbols_cuda_abi_preserves_offsets_stream_and_graph_handles() {
    mock_cuda_abi(
        "cuda_symbols.c",
        "CudaSymbols.csxx",
        "CUDA symbols ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_semaphores_own_fds_capture_arrays_and_fence_pending_callbacks() {
    portable_external(
        "drm_sync.c",
        "ExternalSemaphores.csxx",
        "External semaphores passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_memory_shares_file_views_with_alias_translation_and_exact_ownership() {
    portable_external(
        "external_memory.c",
        "ExternalMemoryProbe.csxx",
        "External memory passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn portable_external(native: &str, program: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let library = dir
        .path()
        .join(format!("libsync{}", std::env::consts::DLL_SUFFIX));
    success(
        Command::new(std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into()))
            .args(["-std=c11", "-fPIC", "-shared"])
            .arg(Path::new("tests/gpu").join(native))
            .arg("-o")
            .arg(&library),
    );
    for (backend, symbols) in [
        ("ascend-a2", "CSXX_ASCEND;CSXX_ASCEND_A2"),
        ("cpu", "CSXX_CPU"),
    ] {
        let root = dir.path().join(backend);
        fs::create_dir(&root).unwrap();
        let project = format!(
            r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup>
            <DefineConstants>{symbols};CSXX_GPU_HOST</DefineConstants>
        </PropertyGroup></Project>"#
        );
        fs::write(root.join("Probe.csxxproj"), project).unwrap();
        let bindings = success(&mut gpu(
            "bindings",
            Path::new("examples/GpuMatmul"),
            backend,
        ));
        fs::write(root.join("Bindings.csxx"), bindings).unwrap();
        let mock = |file: &Path| {
            fs::read_to_string(file)
                .unwrap()
                .replace("\"ascendcl\"", &format!("{library:?}"))
                .replace("\"libdrm.so.2\"", &format!("{library:?}"))
        };
        for entry in fs::read_dir("runtime/gpu").unwrap() {
            let path = entry.unwrap().path();
            // AscendMm is already emitted inside the device bindings.
            if path.extension().is_some_and(|ext| ext == "csxx") && !path.ends_with("AscendMm.csxx")
            {
                fs::write(root.join(path.file_name().unwrap()), mock(&path)).unwrap();
            }
        }
        fs::write(
            root.join("Program.csxx"),
            mock(&Path::new("tests/gpu").join(program)),
        )
        .unwrap();
        assert_eq!(
            success(
                Command::new(env!("CARGO_BIN_EXE_csxx"))
                    .arg("run")
                    .arg(root)
                    .arg("--release")
            ),
            expected
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_cuda_abi_preserves_nested_unions_array_stride_and_v2_entry_points() {
    mock_cuda_abi(
        "cuda_external.c",
        "CudaExternal.csxx",
        "CUDA external ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn conditional_cuda_abi_preserves_handle_width_and_borrowed_body_array() {
    mock_cuda_abi(
        "cuda_conditional.c",
        "CudaConditional.csxx",
        "CUDA conditional ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn device_cuda_abi_matches_large_structs_and_directional_peer_copies() {
    mock_cuda_abi(
        "cuda_devices.c",
        "CudaDevices.csxx",
        "CUDA device ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn mock_cuda_abi(shim: &str, probe: &str, message: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join(format!("libcuda_mock{}", std::env::consts::DLL_SUFFIX));
    let mut cc = Command::new(std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into()));
    cc.args(["-std=c11", "-fPIC", "-shared"]);
    if let Some(path) = std::env::var_os("CSXX_TEST_CUDA_INCLUDE") {
        cc.args(["-DCSXX_TEST_CUDA_HEADERS", "-isystem"]).arg(path);
    }
    success(
        cc.arg(Path::new("tests/gpu").join(shim))
            .arg("-o")
            .arg(&library),
    );
    fs::write(
        root.join("Probe.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup>
      <DefineConstants>CSXX_NVIDIA</DefineConstants></PropertyGroup></Project>"#,
    )
    .unwrap();
    for file in [
        "Cuda.csxx",
        "Streams.csxx",
        "Graphs.csxx",
        "Memory.csxx",
        "Managed.csxx",
        "Pools.csxx",
        "Volume.csxx",
        "Arrays.csxx",
        "Launch.csxx",
        "GraphNodes.csxx",
        "GraphUpdate.csxx",
        "GraphGeneric.csxx",
        "GraphDot.csxx",
        "Attributes.csxx",
        "GraphUsers.csxx",
        "GraphMemory.csxx",
        "Textures.csxx",
        "DriverInterop.csxx",
        "Ipc.csxx",
        "Symbols.csxx",
        "ExternalResources.csxx",
        "GraphConditional.csxx",
        "DeviceControl.csxx",
        "DeviceProperties.csxx",
        "PrimaryContext.csxx",
        "Peers.csxx",
    ] {
        let source = fs::read_to_string(Path::new("runtime/gpu").join(file))
            .unwrap()
            .replace("\"cudart\"", &format!("{library:?}"));
        fs::write(root.join(file), source).unwrap();
    }
    fs::copy(
        Path::new("tests/gpu").join(probe),
        root.join("Program.csxx"),
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(
                Command::new(env!("CARGO_BIN_EXE_csxx"))
                    .arg("run")
                    .arg(root)
                    .args(profile)
            ),
            message
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn volume_positions_strides_and_guards_reject_overflow_before_copying() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuVolume").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "3D offsets, slice strides and row guards passed\n"
    );
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
var huge = make_cudaExtent(1UL,2UL,ulong.MaxValue);
if (cudaMalloc3D(out cudaPitchedPtr fail,huge) != 1 || fail.ptr != IntPtr.Zero)
    throw new Exception("Allocation overflow");
var e = make_cudaExtent(8UL,2UL,2UL);
Check(cudaMalloc3D(out cudaPitchedPtr p,e));
Check(cudaMalloc3D(out cudaPitchedPtr q,e));
try {
    Check(cudaMemset3D(p,12,e));
    Check(cudaMemset3D(q,23,e));
    var args3 = new cudaMemcpy3DParms { srcPtr=p,dstPtr=q,kind=3,extent=huge };
    if (cudaMemcpy3D(args3) != 1) throw new Exception("Depth overflow");
    args3.extent = e;
    args3.srcPos = make_cudaPos(0UL,0UL,ulong.MaxValue);
    if (cudaMemcpy3DAsync(ref args3) != 1) throw new Exception("Position overflow");
    args3.srcPos = make_cudaPos(1UL,0UL,0UL);
    if (cudaMemcpy3D(ref args3) != 1) throw new Exception("Width overflow");
    args3.srcPos = make_cudaPos(0UL,1UL,0UL);
    if (cudaMemcpy3D(ref args3) != 1) throw new Exception("Height overflow");
    args3.srcPos = new cudaPos();
    args3.dstPtr = make_cudaPitchedPtr(q.ptr,ulong.MaxValue,8UL,2UL);
    if (cudaMemcpy3D(args3) != 1) throw new Exception("Stride overflow");
    args3.dstPtr = make_cudaPitchedPtr(q.ptr,7UL,8UL,2UL);
    if (cudaMemcpy3D(args3) != 12) throw new Exception("Bad pitch");
    args3.dstPtr = make_cudaPitchedPtr(new IntPtr(-4L),8UL,8UL,2UL);
    if (cudaMemcpy3D(args3) != 1) throw new Exception("Address overflow");
    args3.dstPtr = q;
    args3.srcArray = new IntPtr(1);
    if (cudaMemcpy3D(args3) != 1) throw new Exception("Two sources");
    args3.srcPtr = new cudaPitchedPtr();
    if (cudaMemcpy3D(args3) != cudaErrorInvalidResourceHandle) throw new Exception("Unknown array handle");
    if (Marshal.ReadInt32(q.ptr) != 0x17171717) throw new Exception("Partial copy");
    args3.srcArray = IntPtr.Zero;
    args3.srcPtr = p;
    Check(cudaMemcpy3DAsync(args3));
    if (Marshal.ReadInt32(q.ptr) != 0x0c0c0c0c) throw new Exception("No copy");
    Console.WriteLine("Checked");
} finally { cudaFree(p.ptr); cudaFree(q.ptr); }
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Checked\n"
    );
}

#[test]
fn reduced_storage_and_device_conversions_keep_the_same_source() {
    let project = Path::new("examples/TorchPrecision");
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", project, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", project, &backend).arg("--release")),
        "Float16 forward and backward passed\nBFloat16 forward and backward passed\n"
    );
}

#[test]
fn cuda_arch_selects_mma_only_for_supported_matrix_elements() {
    let file = Path::new("examples/GpuMatmul/Kernels.csxx");
    let mut previous = String::new();
    for (arch, engine) in [
        ("sm_75", "cuda-simt-matmul"),
        ("sm_80", "cuda-mma-m16n8k16"),
        ("sm_90a", "cuda-mma-m16n8k16"),
        ("sm_100", "cuda-mma-m16n8k16"),
    ] {
        let plan: serde_json::Value = serde_json::from_str(&success(
            gpu("plan", file, "nvidia").args(["--cuda-arch", arch]),
        ))
        .unwrap();
        assert_eq!(plan["cuda_arch"], arch);
        assert_eq!(plan["dispatch"]["Matmul"], "cuda-simt-matmul");
        assert_eq!(plan["dispatch"]["MatmulHalf"], engine);
        assert_eq!(plan["dispatch"]["MatmulLeftTHalf"], engine);
        assert_eq!(plan["dispatch"]["MatmulBothTBFloat"], engine);
        assert_eq!(plan["dispatch"]["MatmulBFloat"], engine);
        let t = plan["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "MatmulHalf")
            .unwrap();
        assert_eq!(t["cuda_mma"]["shared_bytes"], 2304);
        let bindings = success(gpu("bindings", file, "nvidia").args(["--cuda-arch", arch]));
        assert_ne!(
            previous, bindings,
            "targets must use independent cache keys"
        );
        previous = bindings;
    }
    let cuda = success(&mut gpu("emit", file, "nvidia"));
    for kind in ["f16", "bf16"] {
        assert!(cuda.contains(&format!(
            "mma.sync.aligned.m16n8k16.row.col.f32.{kind}.{kind}.f32"
        )));
    }
    assert!(cuda.contains("__CUDA_ARCH__ >= 800"));
    for backend in ["cpu", "ascend", "ascend-a2"] {
        let body = success(&mut gpu("emit", file, backend));
        assert!(!body.contains("mma.sync"));
        let rejected = gpu("plan", file, backend)
            .args(["--cuda-arch", "sm_80"])
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("--backend nvidia"));
    }
    for bad in [
        "native",
        "compute_80",
        "sm_0",
        "sm_75,-O3",
        "sm_12af",
        "sm_000",
        "sm_8.0",
    ] {
        assert!(
            !gpu("plan", file, "nvidia")
                .args(["--cuda-arch", bad])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

#[test]
fn row_losses_guard_partial_aliases_and_ignored_labels() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
static unsafe class Kernels {
    public static void Loss(float* x,float* y,int r,int c,int* t) => TileCrossEntropy(x,y,r,c,t);
    public static void Lse(float* x,float* y,int r,int c) => TileLogSumExp(x,y,r,c);
    public static void Max(float* x,long* y,int r,int c,float* v) => TileRowMaxWithIndex(x,y,r,c,v);
}"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
var x = Marshal.AllocHGlobal(128);
try
{
    var next = new IntPtr(x.ToInt64()+4);
    var y = new IntPtr(x.ToInt64()+24);
    var t = new IntPtr(x.ToInt64()+40);
    var inside = new IntPtr(x.ToInt64()+44);
    Check(cudaMemset(x,255,128UL));
    if (Kernels.Lse(x,next,2,3) != 1 || Kernels.Loss(x,next,2,3,t) != 1 ||
        Kernels.Loss(x,inside,2,3,t) != 1 || Kernels.Loss(x,y,2,3,IntPtr.Zero) != 1 ||
        Kernels.Max(x,t,2,3,inside) != 1 || Kernels.Max(x,t,2,3,next) != 1 ||
        Kernels.Loss(x,y,int.MaxValue,2,t) != 1 || Marshal.ReadInt32(y,0) != -1)
        throw new Exception("Invalid row arguments");
    Check(Kernels.Loss(IntPtr.Zero,IntPtr.Zero,0,3,IntPtr.Zero));
    Marshal.Copy(new float[] {1000000,1000000,1000000,2,3,4},0,x,6);
    Marshal.WriteInt32(t,0,2);
    Marshal.WriteInt32(t,4,-1);
    Check(Kernels.Loss(x,y,2,3,t));
    var values = new float[3];
    Marshal.Copy(y,values,0,3);
    if (MathF.Abs(values[0]-MathF.Log(3)) > 0.00001f || values[1] != 0 || !float.IsNaN(values[2]))
        throw new Exception("Cross entropy row guard");
}
finally { Marshal.FreeHGlobal(x); }
"#,
    )
    .unwrap();
    success(gpu("run", root, "cpu").arg("--release"));
}

#[test]
fn mla_prepare_checks_table_aliases_and_preserves_in_place_pairs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
static unsafe class Kernels {
    public static void Prepare(float* x, float* c, float* s, float* y, int rows, int seq,
        int width, int content, int normalize, float eps)
        => TileMlaPrepare(x,c,s,y,rows,seq,width,content,normalize,eps);
}"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
var x = Marshal.AllocHGlobal(96);
try
{
    var next = new IntPtr(x.ToInt64()+4);
    var c = new IntPtr(x.ToInt64()+48);
    var s = new IntPtr(x.ToInt64()+64);
    var y = new IntPtr(x.ToInt64()+80);
    Check(cudaMemset(x,255,96UL));
    if (Kernels.Prepare(x,c,s,next,1,1,2,2,0,0) != 1 ||
        Kernels.Prepare(x,c,s,c,1,1,2,2,1,0) != 1 ||
        Kernels.Prepare(x,c,s,s,1,1,2,2,0,0) != 1 ||
        Kernels.Prepare(x,c,s,y,1,1,2,0,0,0) != 1 ||
        Kernels.Prepare(x,c,s,y,1,1,2,257,0,0) != 1 ||
        Kernels.Prepare(x,c,s,y,1,1,2,2,2,0) != 1 ||
        Kernels.Prepare(x,c,s,y,1,1,2,2,1,float.NaN) != 1 ||
        Kernels.Prepare(x,c,s,y,1,1,2,2,1,-0.5f) != 1 ||
        Kernels.Prepare(x,c,s,y,1,1,int.MaxValue-1,2,0,0) != 1 ||
        Kernels.Prepare(x,c,s,y,1,2,2,2,0,0) != 1 ||
        Marshal.ReadInt32(y,0) != -1) throw new Exception("Invalid MLA arguments");
    Marshal.Copy(new float[] {2,2,7,8,3,3,-5,1},0,x,8);
    Marshal.Copy(new float[] {0},0,c,1);
    Marshal.Copy(new float[] {1},0,s,1);
    Check(Kernels.Prepare(x,c,s,x,2,1,2,2,1,0));
    var data = new float[9];
    Marshal.Copy(x,data,0,9);
    if (data[0] != 1 || data[1] != 1 || data[2] != -8 || data[3] != 7 ||
        data[4] != 1 || data[5] != 1 || data[6] != -1 || data[7] != -5 || !float.IsNaN(data[8]))
        throw new Exception("In-place MLA");
}
finally { Marshal.FreeHGlobal(x); }
"#,
    )
    .unwrap();
    success(gpu("run", root, "cpu").arg("--release"));
}

#[test]
fn online_attention_is_one_portable_plan_and_bounds_the_kv_cache() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("Kernels.csxx");
    let source = r#"static unsafe class Kernels {
    public static void Run(float* q, float* k, float* v, float* y,
        int heads, int groups, int rows, int keys, int depth, int width, int causal, float scale)
        => TileAttention(q,k,v,y,heads,groups,rows,keys,depth,width,causal,scale);
}"#;
    fs::write(&file, source).unwrap();
    let reference = success(&mut gpu("mlir", &file, "cpu"));
    assert!(reference.contains("attention buffer 3 too small"));
    assert!(reference.contains("memref.alloca() : memref<256xf32>"));
    for (backend, engine, operation) in [
        ("nvidia", "cuda-warp-attention", "__shfl_xor_sync"),
        ("ascend", "ascend-warp-attention", "asc_shfl"),
        ("ascend-a2", "ascend-vector-attention", "AscendC::ReduceSum"),
        (
            "ascend-a3",
            "ascend-vector-attention",
            "AscendC::DataCopyPad",
        ),
        ("cpu", "host-online-attention", "float acc[256]"),
    ] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        assert_eq!(plan["dispatch"]["Run"], engine);
        assert_eq!(plan["tiles"][0]["scratch_bytes"], 7264);
        assert_eq!(plan["tiles"][0]["decode_min_keys"], 128);
        assert_eq!(plan["tiles"][0]["decode_queries_per_group_tile"], 2);
        assert_eq!(plan["tiles"][0]["decode_simt_shared_bytes"], 8448);
        assert_eq!(plan["tiles"][0]["score_storage_bytes"], 0);
        assert!(success(&mut gpu("emit", &file, backend)).contains(operation));
        assert_eq!(success(&mut gpu("mlir", &file, backend)), reference);
    }
    for bad in ["groups,heads", "heads,heads", "heads,groups+1"] {
        fs::write(&file, source.replace("heads,groups", bad)).unwrap();
        let err = gpu("check", &file, "nvidia").output().unwrap();
        assert!(!err.status.success());
        assert!(String::from_utf8_lossy(&err.stderr).contains("invalid attention tile"));
    }
    fs::write(file, source).unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
nint z = IntPtr.Zero;
nint x = new IntPtr(1024);
nint y = new IntPtr(1028);
nint u = new IntPtr(-8);
if (Kernels.Run(z,z,z,z,0,1,1,1,1,1,0,1.0f) != 0 ||
    Kernels.Run(z,z,z,z,1,1,0,1,1,1,0,1.0f) != 0)
    throw new Exception("Empty output.");
if (Kernels.Run(x,x,x,y,2,1,1,1,1,1,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,u,1,1,1,1,1,2,0,1.0f) == 0 ||
    Kernels.Run(u,x,x,y,1,1,1,1,2,1,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,3,2,1,1,1,1,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,1,0,1,1,1,1,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,1,1,1,1,1,1,3,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,1,1,2,1,1,1,2,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,1,1,1,1,257,1,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,1,1,1,1,1,257,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,1,1,1,-1,1,1,0,1.0f) == 0 ||
    Kernels.Run(x,x,x,y,int.MaxValue,1,int.MaxValue,int.MaxValue,256,256,0,1.0f) == 0)
    throw new Exception("Invalid arguments.");
nint result = z;
nint host = z;
try
{
    Check(cudaMalloc(out result, 8UL));
    Check(cudaMallocHost(out host, 8UL));
    Check(cudaMemset(result,255,8UL));
    Check(Kernels.Run(result,z,z,new IntPtr(result.ToInt64()+4),1,1,1,0,1,1,0,1.0f));
    Check(cudaDeviceSynchronize());
    Check(cudaMemcpy(host,result,8UL,cudaMemcpyDeviceToHost));
    float[] outData = new float[2];
    System.Runtime.InteropServices.Marshal.Copy(host,outData,0,2);
    if (!float.IsNaN(outData[0]) || outData[1] != 0) throw new Exception("Empty keys.");
}
finally
{
    if (host != z) cudaFreeHost(host);
    if (result != z) cudaFree(result);
}
Console.WriteLine("Attention guards");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Attention guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn strided_attention_checks_offsets_capacities_batches_and_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let module = include_str!("../libraries/TorchSharp/Kernels.csxx");
    let start = module.find("public static void AttentionStrided(").unwrap();
    let end = module[start..].find("public static void RowSum(").unwrap();
    let source = format!(
        "static unsafe class Kernels {{ {} }}",
        &module[start..start + end]
    );
    fs::write(&file, &source).unwrap();
    let reference = success(&mut gpu("mlir", &file, "cpu"));
    assert!(reference.contains("attention k Row exceeds capacity"));
    assert!(reference.contains("attention v Batch exceeds capacity"));
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let tile = &plan["tiles"][0];
        assert_eq!(tile["layout"], "strided-BHSD");
        assert_eq!(tile["view_args"][0], "kvHeads");
        assert_eq!(tile["view_args"][15], "vCapacity");
        assert_eq!(success(&mut gpu("mlir", &file, backend)), reference);
        let device = success(&mut gpu("emit", &file, backend));
        assert!(device.contains("batch * kBatch + kh * kHead"));
        assert!(device.contains("vBase+j*vStep"));
    }
    fs::write(
        &file,
        source.replace("kOffset, kBatch,", "kBatch, kOffset,"),
    )
    .unwrap();
    let err = gpu("check", &file, "nvidia").output().unwrap();
    assert!(!err.status.success());
    assert!(String::from_utf8_lossy(&err.stderr).contains("invalid attention tile"));
    fs::write(&file, source).unwrap();
    fs::write(root.join("Program.csxx"), r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
var x = Marshal.AllocHGlobal(256);
var y = Marshal.AllocHGlobal(64);
try
{
    // H=4, groups=2, one KV head per batch, L=2, S=3, E=Ev=1.
    // Read K via a zero-stride descriptor, V at offsets 1,3,5 and 8,10,12.
    Check(cudaMemset(x,0,256UL));
    Check(cudaMemset(y,255,64UL));
    Marshal.Copy(new float[] {9,1,8,3,7,5,6,8,2,9,4,1,6},0,x,13);
    int m = int.MaxValue;
    if (Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,0,0,4,2,1,8,0,0,0,0,1,1,7,0,2,13) != 1 ||
        Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,3,0,4,2,1,8,0,0,0,0,1,1,7,0,2,13) != 1 ||
        Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,1,0,4,2,1,7,0,0,0,0,1,1,7,0,2,13) != 1 ||
        Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,1,0,4,2,1,8,0,0,0,-1,1,1,7,0,2,13) != 1 ||
        Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,1,0,4,2,1,8,0,0,0,0,1,1,7,0,2,12) != 1 ||
        Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,1,0,4,2,1,8,m,m,m,m,m,1,7,0,2,13) != 1 ||
        Kernels.AttentionStrided(x,x,x,x,4,2,2,3,1,1,0,1.0f,1,0,4,2,1,8,0,0,0,0,1,1,7,0,2,13) != 1 ||
        Marshal.ReadInt32(y,0) != -1) throw new Exception("Bad descriptor accepted");
    Check(Kernels.AttentionStrided(x,x,x,y,4,2,2,3,1,1,0,1.0f,1,0,4,2,1,8,0,0,0,0,1,1,7,0,2,13));
    float[] data = new float[9];
    Marshal.Copy(y,data,0,9);
    for (int i = 0; i < 8; ++i)
        if (data[i] != 3 + i / 4) throw new Exception("Grouped batch projection");
    if (!float.IsNaN(data[8])) throw new Exception("Past output");
}
finally { Marshal.FreeHGlobal(y); Marshal.FreeHGlobal(x); }
"#).unwrap();
    success(gpu("run", root, "cpu").arg("--release"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn grouped_decode_keeps_only_qkv_and_output_on_the_device() {
    let prog = Path::new("examples/TorchDecode");
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", prog, &backend).arg("--release")),
        "GQA decode 12/2 heads, 257 tokens, 532480 bytes up, 6144 bytes down\n"
    );
    let views = Path::new("examples/TorchViews");
    assert_eq!(
        success(gpu("run", views, &backend).arg("--release")),
        "Strided GQA, 0 device packs, 1088 bytes down\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn device_properties_control_launch_width_and_validate_virtual_peers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuDevices").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Device properties and 259 results passed\n"
    );
    fs::write(root.join("Program.csxx"), r#"
using System;
using System.Runtime.InteropServices;
using static Cuda;
Check(cudaGetDeviceProperties(out cudaDeviceProp prop, 0));
Check(cudaDeviceCanAccessPeer(out int peer, 0, 0));
Check(cudaChooseDevice(out int chosen, ref prop));
unsafe {
    int ordinal = 0;
    Check(cudaSetValidDevices((nint)(&ordinal),1));
    ordinal = 1;
    if (cudaSetValidDevices((nint)(&ordinal),1) != cudaErrorInvalidDevice ||
        cudaSetValidDevices((nint)(&ordinal),2) != cudaErrorInvalidValue ||
        cudaSetValidDevices(IntPtr.Zero,1) != cudaErrorInvalidValue)
        throw new Exception("Device priority validation");
}
Check(cudaInit(out int selected));
if (selected != 0) throw new Exception("Device priority changed");
Check(cudaShutdown(selected));
Check(cudaSetValidDevices(IntPtr.Zero,0));
if (prop.Name != Backend || prop.warpSize != 32 || prop.multiProcessorCount != 1 ||
    chosen != 0 || peer != 0 || cudaDeviceEnablePeerAccess(1,0U) != cudaErrorInvalidDevice ||
    cudaDeviceDisablePeerAccess(1) != cudaErrorInvalidDevice ||
    cudaGetDeviceProperties(out cudaDeviceProp bad, 2) != cudaErrorInvalidDevice ||
    bad.multiProcessorCount != 0 || cudaGetErrorName(101) != "cudaErrorInvalidDevice" ||
    cudaGetErrorString(1) != "invalid argument" ||
    cudaRuntimeGetVersion(out int runtime) != cudaErrorNotSupported || runtime != 0 ||
    cudaDeviceGetLimit(out ulong limit, cudaLimitStackSize) != cudaErrorUnsupportedLimit || limit != 0 ||
    cudaGetErrorName(cudaErrorUnsupportedLimit) != "cudaErrorUnsupportedLimit" ||
    cudaDeviceSetLimit(cudaLimitStackSize, 512UL) != cudaErrorUnsupportedLimit ||
    cudaDeviceGetPCIBusId(out string pci, 0) != cudaErrorNotSupported || pci != "" ||
    cudaThreadGetCacheConfig(out int config) != cudaSuccess || config != cudaFuncCachePreferNone ||
    cudaInitDevice(1, 0U, 0U) != cudaErrorInvalidDevice) throw new Exception("Reference capabilities");
Check(cudaInitDevice(0, 0xffffffffU, 0U));
Check(cudaInitDevice(0, cudaDeviceMapHost, cudaInitDeviceFlagsAreValid));
Check(cudaSetDeviceFlags(cudaDeviceScheduleAuto));
Check(cudaGetDeviceFlags(out uint flags));
if (flags != cudaDeviceMapHost || cudaInitDevice(0,0U,2U) != cudaErrorInvalidValue ||
    cudaInitDevice(-1,0U,0U) != cudaErrorInvalidDevice ||
    cudaInitDevice(0,3U,cudaInitDeviceFlagsAreValid) != cudaErrorInvalidValue ||
    cudaSetDeviceFlags(cudaDeviceScheduleSpin) != cudaErrorNotSupported ||
    cudaSetDeviceFlags(cudaDeviceBlockingSync) != cudaErrorNotSupported ||
    cudaSetDeviceFlags(cudaDeviceSyncMemops) != cudaErrorNotSupported ||
    cudaSetDeviceFlags(cudaDeviceScheduleMask) != cudaErrorInvalidValue ||
    cudaSetDeviceFlags(0x100U) != cudaErrorInvalidValue)
    throw new Exception("Reference device flags");
for (int i = 0; i <= 3; i++) {
    Check(cudaDeviceSetCacheConfig(i));
    Check(cudaThreadSetCacheConfig(i));
    if (i < 3) Check(cudaDeviceSetSharedMemConfig(i));
}
Check(cudaDeviceGetCacheConfig(out config));
Check(cudaDeviceGetSharedMemConfig(out int bank));
if (config != cudaFuncCachePreferNone || bank != cudaSharedMemBankSizeFourByte ||
    cudaThreadSetCacheConfig(-1) != cudaErrorInvalidValue || cudaDeviceSetCacheConfig(4) != cudaErrorInvalidValue ||
    cudaDeviceSetSharedMemConfig(-1) != cudaErrorInvalidValue || cudaDeviceSetSharedMemConfig(3) != cudaErrorInvalidValue)
    throw new Exception("Reference cache policy");
Check(cudaMalloc(out nint src, 48UL));
Check(cudaMalloc(out nint dst, 48UL));
try {
    Marshal.WriteInt32(src, 36, 43);
    cudaMemcpy3DPeerParms p = new cudaMemcpy3DPeerParms {
        srcPtr = make_cudaPitchedPtr(src, 12UL, 12UL, 2UL),
        dstPtr = make_cudaPitchedPtr(dst, 12UL, 12UL, 2UL),
        extent = make_cudaExtent(12UL, 2UL, 2UL)
    };
    Check(cudaMemcpy3DPeer(p));
    if (Marshal.ReadInt32(dst, 36) != 43) throw new Exception("Local volume");
    Marshal.WriteInt32(src, 36, 900);
    p.srcDevice = 1;
    if (cudaMemcpy3DPeerAsync(p) != cudaErrorInvalidDevice ||
        cudaMemcpyPeer(dst, 1, src, 0, 48UL) != cudaErrorInvalidDevice ||
        Marshal.ReadInt32(dst, 36) != 43) throw new Exception("Invalid peer was used");
    Check(cudaMemcpyPeerAsync(dst, 0, src, 0, 48UL));
    Check(cudaDeviceSynchronize());
    if (Marshal.ReadInt32(dst, 36) != 900) throw new Exception("Local copy");
} finally {
    cudaFree(src);
    cudaFree(dst);
}
"#).unwrap();
    success(gpu("run", root, "cpu").arg("--release"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn channel_tiles_check_statistics_layout_aliases_and_all_gradients() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let module = include_str!("../libraries/TorchSharp/Kernels.csxx");
    let start = module.find("public static void ChannelNorm(").unwrap();
    let end = module.find("public static void RowVarMean(").unwrap();
    let source = format!("static unsafe class Kernels {{ {} }}", &module[start..end]);
    fs::write(
        &file,
        source.replace("avg, variance, y,", "variance, avg, y,"),
    )
    .unwrap();
    let bad = gpu("plan", &file, "cpu").output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("declaration order"));
    fs::write(&file, source).unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
using System.Runtime.InteropServices;
nint z = IntPtr.Zero;
Check(Kernels.ChannelNorm(z,z,z,z,z,z,0,2,3,0,0,0.1f));
Check(cudaMallocHost(out nint x,108UL));
try
{
    nint m = IntPtr.Add(x,16), v = IntPtr.Add(x,24), y = IntPtr.Add(x,32);
    nint dy = IntPtr.Add(x,48), dx = IntPtr.Add(x,64);
    nint dw = IntPtr.Add(x,80), db = IntPtr.Add(x,88);
    if (Kernels.ChannelNorm(x,x,x,m,v,y,2,2,1,3,0,0.1f) == 0 ||
        Kernels.ChannelNorm(x,x,x,m,v,y,2,2,1,0,4,0.1f) == 0 ||
        Kernels.ChannelNorm(x,x,x,m,v,y,2,2,1,0,8,0.1f) == 0 ||
        Kernels.ChannelNorm(x,x,x,m,v,y,2,2,1,0,16,0.1f) == 0 ||
        Kernels.ChannelNorm(x,x,x,m,v,y,int.MaxValue,2,1,0,0,0.1f) == 0 ||
        Kernels.ChannelNorm(x,x,x,m,v,y,2,2,0,0,0,0.1f) == 0 ||
        Kernels.ChannelNorm(x,x,x,m,v,y,2,2,1,2,0,0.1f) == 0 ||
        Kernels.ChannelEval(x,x,x,m,v,y,2,2,1,1,0,0.1f) == 0 ||
        Kernels.ChannelEval(x,x,x,m,v,IntPtr.Add(x,12),2,2,1,0,0,0.1f) == 0 ||
        Kernels.ChannelGrad(x,dy,x,m,v,new IntPtr(-4),2,2,1,0,0,0.1f) == 0 ||
        Kernels.ChannelParamGrad(x,dy,m,v,dw,IntPtr.Add(dw,4),2,2,1,0,0,0.1f) == 0)
        throw new Exception("Channel preflight");
    float[] data = new float[] {1,8,3,4,0,0,0,0,0,0,0,0,1,2,3,4,0,0,0,0,0,0,0,0,91,92,93};
    Marshal.Copy(data,0,x,data.Length);
    Check(Kernels.ChannelNorm(x,x,x,m,v,y,2,2,1,0,0,0.0f));
    Check(Kernels.ChannelGrad(x,dy,x,m,v,dx,2,2,1,0,0,0.0f));
    Check(Kernels.ChannelParamGrad(x,dy,m,v,dw,db,2,2,1,0,0,0.0f));
    Marshal.Copy(x,data,0,data.Length);
    if (data[4]!=2 || data[5]!=6 || data[6]!=1 || data[7]!=4 ||
        data[8]!=-1 || data[9]!=1 || data[10]!=1 || data[11]!=-1 ||
        data[16]!=0 || data[17]!=0 || data[18]!=0 || data[19]!=0 ||
        data[20]!=2 || data[21]!=-2 || data[22]!=4 || data[23]!=6 || data[24]!=91)
        throw new Exception("Channel outputs or guards");
}
finally { cudaFreeHost(x); }
Console.WriteLine("Channel guards");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Channel guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn moments_validate_both_result_buffers_and_degrees_of_freedom() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let module = include_str!("../libraries/TorchSharp/Kernels.csxx");
    let start = module.find("public static void RowVarMean(").unwrap();
    let end = module.find("public static void LayerNormPlain(").unwrap();
    let source = format!("static unsafe class Kernels {{ {} }}", &module[start..end]);
    fs::write(
        &file,
        source.replace("x, variance, mean,", "x, mean, variance,"),
    )
    .unwrap();
    let bad = gpu("plan", &file, "cpu").output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("declaration order"));
    fs::write(&file, source).unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
using System.Runtime.InteropServices;
nint z = IntPtr.Zero;
Check(Kernels.RowStdMean(z,z,z,0,0,0));
Check(cudaMallocHost(out nint x, 40UL));
try
{
    nint a = IntPtr.Add(x,16);
    nint b = IntPtr.Add(x,24);
    nint wrap = new IntPtr(-4);
    if (Kernels.RowVarMean(x,a,b,2,2,-1) == 0 ||
        Kernels.RowStdMean(x,a,b,2,2,2) == 0 ||
        Kernels.RowVarMean(x,a,b,1,0,0) == 0 ||
        Kernels.RowVarMean(x,a,b,2,int.MaxValue,0) == 0 ||
        Kernels.RowVarMean(x,a,b,2,3,0) == 0 ||
        Kernels.RowStdMean(x,b,a,2,3,1) == 0 ||
        Kernels.RowStdMean(x,a,IntPtr.Add(a,4),2,2,0) == 0 ||
        Kernels.RowVarMean(x,a,wrap,2,2,1) == 0 ||
        Kernels.RowStdMean(x,z,b,2,2,1) == 0)
        throw new Exception("Moments preflight");
    float[] data = new float[] { 1,3,65536,65540,0,0,0,0,13,14 };
    Marshal.Copy(data,0,x,10);
    Check(Kernels.RowVarMean(x,a,b,2,2,1));
    Marshal.Copy(x,data,0,10);
    if (data[4] != 2 || data[5] != 8 || data[6] != 2 || data[7] != 65538 || data[8] != 13)
        throw new Exception("Variance and mean");
    Check(Kernels.RowStdMean(x,a,b,2,2,0));
    Marshal.Copy(x,data,0,10);
    if (data[4] != 1 || data[5] != 2 || data[6] != 2 || data[7] != 65538 || data[8] != 13)
        throw new Exception("Standard deviation and mean");
}
finally { cudaFreeHost(x); }
Console.WriteLine("Moment guards");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Moment guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn silu_projection_checks_order_bounds_aliases_and_scratch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let module = include_str!("../libraries/TorchSharp/Kernels.csxx");
    let start = module.find("public static void SiluProjection(").unwrap();
    let end = module[start..]
        .find("public static void Attention(")
        .unwrap();
    let source = format!(
        "static unsafe class Kernels {{ {} }}",
        &module[start..start + end]
    );
    fs::write(&file, &source).unwrap();
    let reference = success(&mut gpu("mlir", &file, "cpu"));
    assert!(reference.contains("projection input and output overlap"));
    assert_eq!(reference.matches("memref.load ").count(), 3);
    assert_eq!(reference.matches("memref.store ").count(), 1);
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let tile = &plan["tiles"][0];
        assert_eq!(tile["operation"], "silu_projection");
        assert_eq!(tile["scratch_bytes"], 16416);
        assert_eq!(tile["avoided_intermediate_bytes_per_output"], 8);
        assert_eq!(success(&mut gpu("mlir", &file, backend)), reference);
        let device = success(&mut gpu("emit", &file, backend));
        match backend {
            "ascend-a2" | "ascend-a3" => {
                assert_eq!(device.matches("ReduceSum<float>").count(), 2);
                assert!(device.contains("pipe.InitBuffer(tmp, 16416)"));
                assert_eq!(device.matches("DataCopyPad(data, gm_x[").count(), 1);
            }
            "nvidia" => assert!(device.contains("__shfl_xor_sync(0xffffffffu, g, delta)")),
            "ascend" => assert!(device.contains("asc_shfl(u, lane ^ delta, 32)")),
            _ => {}
        }
    }
    fs::write(
        &file,
        source.replace("input, gate, up,", "input, up, gate,"),
    )
    .unwrap();
    let bad = gpu("plan", &file, "cpu").output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid SiLU projection tile"));
    fs::write(&file, source).unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
nint z = IntPtr.Zero;
nint a = new IntPtr(1024);
nint b = new IntPtr(1028);
nint c = new IntPtr(2048);
nint wrap = new IntPtr(-4);
if (Kernels.SiluProjection(z,z,z,z,0,1,1) != 0 ||
    Kernels.SiluProjection(z,z,z,z,1,1,0) != 0 ||
    Kernels.SiluProjection(a,c,c,b,1,2,1) == 0 ||
    Kernels.SiluProjection(c,a,c,b,1,2,1) == 0 ||
    Kernels.SiluProjection(c,c,a,b,1,2,1) == 0 ||
    Kernels.SiluProjection(a,b,c,c,1,1,1) == 0 ||
    Kernels.SiluProjection(a,b,c,wrap,1,1,2) == 0 ||
    Kernels.SiluProjection(a,b,wrap,c,1,3,1) == 0 ||
    Kernels.SiluProjection(a,b,c,a,-1,3,1) == 0 ||
    Kernels.SiluProjection(z,a,a,c,1,2,1) == 0 ||
    Kernels.SiluProjection(a,a,a,c,2,int.MaxValue,1) == 0 ||
    Kernels.SiluProjection(a,a,a,c,1,2,int.MaxValue) == 0 ||
    Kernels.SiluProjection(a,a,a,c,2,0,int.MaxValue) == 0)
    throw new Exception("Projection validation");
Check(cudaMallocHost(out nint host, 12UL));
try
{
    Check(cudaMemset(host,255,12UL));
    Check(Kernels.SiluProjection(z,z,z,host,1,0,3));
    float[] output = new float[3];
    System.Runtime.InteropServices.Marshal.Copy(host,output,0,3);
    if (output[0] != 0 || output[1] != 0 || output[2] != 0) throw new Exception("Empty K");
}
finally { cudaFreeHost(host); }
Console.WriteLine("Projection guards");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Projection guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn gpu_value_descriptors_use_a_flat_abi_and_checked_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(
            Path::new("examples/GpuDescriptors").join(file),
            root.join(file),
        )
        .unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        success(&mut gpu("check", root, backend));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let region = &plan["value_layouts"]["Kernels.Region"];
        assert_eq!(region["size"], 40);
        assert_eq!(region["align"], 8);
        assert_eq!(region["leaves"], 9);
        assert_eq!(region["fields"][5]["offset"], 24);
        assert_eq!(region["fields"][6]["offset"], 32);
        assert_eq!(plan["value_layouts"]["View2D"]["size"], 16);
        let abi = &plan["launch_abi"]["Paint"];
        assert_eq!(abi["source_count"], 2);
        assert_eq!(abi["layout"], "8844421128");
        assert_eq!(
            abi["parameters"][2]["field_path"],
            serde_json::json!(["region", "view", "stride0"])
        );
        assert_eq!(abi["parameters"][2]["input"], 1);
        assert_eq!(abi["parameters"][2]["symbol"], "v1_0_1");
        assert_eq!(abi["parameters"][2]["record_offset"], 8);
        assert_eq!(abi["parameters"][2]["raw_offset"], 16);
        assert_eq!(abi["parameters"][7]["record_offset"], 23);
        assert_eq!(abi["parameters"][7]["raw_offset"], 31);
        assert_eq!(abi["parameters"][7]["host_bytes"], 4);
        if backend == "cpu" {
            assert_eq!(abi["parameters"][7]["cpu_capture_offset"], 104);
            assert_eq!(abi["cpu_capture_bytes"], 128);
        }
        assert!(plan["launch_abi"].get("Shift").is_none());
        let bindings = success(&mut gpu("bindings", root, backend));
        assert!(bindings.contains("Kernels.@Region v1"));
        assert!(bindings.contains("long v1_0_0, int v1_0_1, int v1_0_2"));
        assert!(bindings.contains("v1.@active ? 1 : 0"));
        let cpp = success(&mut gpu("emit", root, backend));
        assert_eq!(cpp.matches("static_assert(offsetof(").count(), 10);
        assert!(cpp.contains("int64_t v1_0_0, int32_t v1_0_1"));
        if !matches!(backend, "ascend" | "ascend-a2") {
            continue;
        }
        let aiv = backend == "ascend-a2";
        let start = cpp
            .find(if aiv {
                "struct GpuDim"
            } else {
                "#include <stddef.h>"
            })
            .unwrap();
        let end = cpp.find("extern \"C\" int gpu_launch_").unwrap();
        fs::write(root.join("descriptor.hpp"), &cpp[start..end]).unwrap();
        let model = root.join("model");
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
        success(
            Command::new(clang)
                .args(["-std=c++17", "-O2", "-Werror", "-I"])
                .arg(root)
                .args(aiv.then_some("-DMODEL_AIV"))
                .arg("tests/gpu/descriptor_model.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(model));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "GPU descriptors and padded rows passed\n"
    );
}

#[test]
fn gpu_structs_diagnose_unsupported_fields_and_track_field_divergence() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    for fields in [
        "",
        "public int* p;",
        "public int[] xs;",
        "public string text;",
        "private int x;",
        "public int x {get;set;}",
        "public decimal price;",
        "public D self;",
    ] {
        let src = format!(
            "static unsafe class Kernels {{ public unsafe struct D {{ {fields} }} public static void Visit(int* x, D d) {{ x[0] = 1; }} }}"
        );
        fs::write(&file, src).unwrap();
        let bad = gpu("check", &file, "nvidia").output().unwrap();
        assert_eq!(bad.status.code(), Some(1), "{fields}: {bad:?}");
    }
    let src = "static unsafe class Kernels {
        public struct Inner { public int width; }
        public struct Tile { public Inner shape; }
        public static void Visit(Tile t) {
            if (t.shape.width > 0) __syncthreads();
        }
    }";
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        fs::write(&file, src).unwrap();
        success(&mut gpu("check", &file, backend));
        fs::write(
            &file,
            src.replace("if (t.", "t.shape.width = threadIdx.x; if (t."),
        )
        .unwrap();
        let failed = gpu("check", &file, backend).output().unwrap();
        assert_eq!(failed.status.code(), Some(1), "{failed:?}");
        let message = String::from_utf8_lossy(&failed.stderr);
        assert!(
            message.contains("uniform") || message.contains("divergent"),
            "{message}"
        );
    }
    fs::write(
        &file,
        src.replace("public int width", "public double width"),
    )
    .unwrap();
    for backend in ["ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", &file, backend));
        let emitted = success(&mut gpu("emit", &file, backend));
        assert!(emitted.contains("__builtin_bit_cast(uint64_t, "));
        let plan = success(&mut gpu("plan", &file, backend));
        assert!(plan.contains("\"type\": \"double\""));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn gpu_generic_structs_escape_names_and_initialize_in_source_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Kernels.csxx"),
        r#"
public struct @enum { public int @class; }
static unsafe class Kernels {
    public struct Info { public @enum @event; public int row; }
    public static void Store<T>(T* data, Info a) where T : unmanaged
    {
        var d = new Info { row = a.@event.@class++, @event = a.@event };
        var r = default(Info);
        r.row = d.row;
        data[threadIdx.x] = (T)(10*d.@event.@class + r.row);
    }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
var a = new Kernels.Info { @event = new @enum { @class = 4 } };
Check(cudaMallocHost(out nint ptr,16UL));
try
{
    Check(Kernels.Store<int>(1,4,ptr,a));
    int[] result = new int[4];
    System.Runtime.InteropServices.Marshal.Copy(ptr,result,0,4);
    foreach(int i in result) if(i != 54) throw new Exception("Field evaluation");
    Console.WriteLine(a.@event.@class);
}
finally { cudaFreeHost(ptr); }
"#,
    )
    .unwrap();
    for backend in ["nvidia", "ascend", "ascend-a2"] {
        success(&mut gpu("check", root, backend));
    }
    assert_eq!(success(gpu("run", root, "cpu").arg("--release")), "4\n");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn explicit_graph_cuda_abi_preserves_nodes_edge_annotations_and_size_t() {
    mock_cuda_abi(
        "cuda_dag.c",
        "CudaDag.csxx",
        "CUDA explicit graph ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn graph_cuda_abi_preserves_capture_version_flags_and_dependencies() {
    mock_cuda_abi(
        "cuda_graphs.c",
        "CudaGraphs.csxx",
        "CUDA graph ABI passed\n",
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn stream_host_functions_order_copies_and_replay_native_arguments() {
    let example = Path::new("examples/GpuHost");
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", example, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", example, &backend).arg("--release")),
        "Host function ordering passed\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn trace_launches_reports_cpu_replay_and_return_codes_only_when_requested() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::copy("examples/GpuGraph/Kernels.csxx", root.join("Kernels.csxx")).unwrap();
    let mut source = fs::read_to_string("examples/GpuGraph/Program.csxx").unwrap();
    source.push_str("\nif (Kernels.Activate(IntPtr.Zero, IntPtr.Zero, 7) != 1) throw new Exception(\"status\");\n");
    fs::write(root.join("Program.csxx"), source).unwrap();
    let normal = success(&mut gpu("bindings", root, "cpu"));
    assert!(!normal.contains("CSXX_GPU_LAUNCH"));
    let traced = success(gpu("bindings", root, "nvidia").arg("--trace-launches"));
    assert!(
        traced.contains("__csxxTraceLaunch(\"Affine\",")
            && traced.contains("__csxxTraceLaunch(\"Activate\",")
    );
    let status = gpu("run", root, "cpu")
        .args(["--release", "--trace-launches"])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    assert_eq!(
        String::from_utf8_lossy(&status.stdout),
        "Graph replay passed, 4 x 1032 values\n"
    );
    let mut expected = "CSXX_GPU_LAUNCH|Affine|0\nCSXX_GPU_LAUNCH|Activate|0\n".repeat(4);
    expected.push_str("CSXX_GPU_LAUNCH|Activate|1\n");
    assert_eq!(String::from_utf8_lossy(&status.stderr), expected);
    assert!(
        !gpu("plan", root, "cpu")
            .arg("--trace-launches")
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn graph_user_references_survive_updates_concurrency_and_failed_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::copy(
        "examples/GpuCapture/Kernels.csxx",
        root.join("Kernels.csxx"),
    )
    .unwrap();
    fs::copy("tests/gpu/GraphUsers.csxx", root.join("Program.csxx")).unwrap();
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Graph user object lifetimes passed\n"
        );
    }
}

#[test]
fn editable_capture_frontiers_and_cross_stream_events_preserve_dependencies() {
    let example = Path::new("examples/GpuCapture");
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", example, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", example, &backend).arg("--release")),
        "Two streams, editable dependencies and three matrix replays passed\n"
    );
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::copy(example.join("Kernels.csxx"), root.join("Kernels.csxx")).unwrap();
    fs::copy(
        "tests/gpu/CaptureDependencies.csxx",
        root.join("Program.csxx"),
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Capture dependencies passed\n"
        );
    }
}

#[test]
fn graph_replay_copies_values_reuses_addresses_and_respects_capture_lifetimes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuGraph").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Graph replay passed, 4 x 1032 values\n"
    );
    fs::copy("tests/gpu/GraphState.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Graph state passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn explicit_graph_clones_schedule_dependencies_and_freeze_kernel_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuDag").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Explicit graph, clone, updates and seven replays passed\n"
    );
    fs::copy("tests/gpu/GraphDagState.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(
                gpu("run", root, "cpu")
                    .args(profile)
                    .env("CSXX_GRAPH_TEST_DOT", root.join("嵌套 graph.dot"))
            ),
            "Graph topology and node updates passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn pool_cuda_abi_preserves_sizes_access_and_export_records() {
    mock_cuda_abi("cuda_pools.c", "CudaPools.csxx", "CUDA pool ABI passed\n");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn pool_ipc_keeps_the_export_live_until_the_import_stream_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuPoolIpc").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Pool IPC passed 2 processes, 2051 updates and 13 guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn pools_select_recycle_bound_trim_retire_and_release_storage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in ["Program.csxx", "Kernels.csxx"] {
        fs::copy(Path::new("examples/GpuPools").join(file), root.join(file)).unwrap();
    }
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Memory pool passed, 2 passes of 1025 values\n"
    );
    fs::copy("tests/gpu/PoolState.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Memory pool state passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn aiv_ranking_handles_nonfinite_values_tail_runs_and_full_vocabulary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let code = success(&mut gpu(
        "emit",
        Path::new("libraries/TorchSharp/Kernels.csxx"),
        "ascend-a2",
    ));
    let mut header = String::new();
    for line in code
        .lines()
        .filter(|s| s.starts_with("struct GpuDim ") || s.starts_with("struct GpuLane "))
    {
        header.push_str(line);
        header.push('\n');
    }
    header.push_str(include_str!("../runtime/gpu/aiv_scalar.hpp"));
    header.push_str(include_str!("../runtime/gpu/aiv_atomic.hpp"));
    let staging = code
        .find("template<class T, int Capacity> struct CsxxBlockReader")
        .unwrap();
    let writer = code
        .find("template<class T, int Capacity> struct CsxxBlockWriter")
        .unwrap();
    let end = writer + code[writer..].find("\n};\n").unwrap() + 4;
    header.push_str(&code[staging..end]);
    let end_fp =
        code.find("#undef CSXX_CPU_REDUCED\n").unwrap() + "#undef CSXX_CPU_REDUCED\n".len();
    header.push_str(&code[end..end_fp]);
    let begin = code.find("__aicore__ inline bool gpu_Earlier(").unwrap();
    let end = begin + code[begin..].find("\n}\n").unwrap() + 3;
    header.push_str(&code[begin..end]);
    let insert = code
        .find("__aicore__ inline int32_t gpu_InsertTop(")
        .unwrap();
    let template = code[..insert].rfind("template<").unwrap();
    let end = insert + code[insert..].find("\n}\n").unwrap() + 3;
    header.push_str(&code[template..end]);
    for (start, _) in code.match_indices("__aicore__ inline ") {
        let tail = &code[start..];
        let first = tail.lines().next().unwrap();
        let spatial = [
            " gpu_Resize",
            " gpu_Pool",
            " gpu_Fractional",
            " gpu_Grid",
            " gpu_Bag",
        ]
        .iter()
        .any(|prefix| first.contains(prefix));
        if spatial && !first.contains(" void ") {
            header.push_str(&tail[..tail.find("\n}\n").unwrap() + 3]);
        }
    }
    for name in [
        "BagReduce",
        "BagFrequency",
        "BagScatter",
        "BagSampleGrad",
        "GridBasis",
        "GridValues",
        "GridImageGradient",
        "GridCoordinateGradient",
        "ResizeNearest",
        "ResizeBytes",
        "ResizeWindows",
        "ResizeNormalize",
        "FractionalWindows",
        "PoolWindows",
        "PoolTranspose",
        "PoolSelect",
        "RowTop",
        "RankMerge",
        "RankPick",
        "RankScatter",
        "SampleTopP",
        "SampleOrdered",
        "VerifyDraft",
        "Route",
        "ExpertBins",
        "ExpertPack",
        "ExpertGateUp",
        "ExpertDownMix",
        "ExpertMix",
        "AddBlocks",
        "BlockGradient",
    ] {
        let begin = code
            .find(&format!("__aicore__ inline void gpu_{name}("))
            .unwrap();
        let end = code
            .find(&format!("extern \"C\" int gpu_launch_{name}("))
            .unwrap();
        header.push_str(&code[begin..end]);
    }
    fs::write(root.join("ranking.hpp"), header).unwrap();
    let model = root.join("model");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
    success(
        Command::new(clang)
            .args(["--driver-mode=g++", "-std=c++17", "-O2", "-Werror", "-I"])
            .arg(root)
            .arg("tests/gpu/ranking_model.cpp")
            .arg("-o")
            .arg(&model),
    );
    success(&mut Command::new(model));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn cann_math_profile_tracks_all_tails_and_selects_a_feasible_tile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let probe = root.join("probe");
    fs::create_dir_all(root.join("tiling/platform")).unwrap();
    fs::copy(
        "tests/gpu/tiling_stub.hpp",
        root.join("tiling/tiling_api.h"),
    )
    .unwrap();
    fs::write(root.join("tiling/platform/platform_ascendc.h"), "").unwrap();
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    success(
        Command::new(clang)
            .args(["-std=c++17", "-Werror", "-Wall", "-I"])
            .arg(root)
            .arg("tools/probe_ascend_math.cpp")
            .arg("-o")
            .arg(&probe),
    );
    let facts = success(Command::new(&probe).args(["Ascend910B1", "9.2.test"]));
    for soc in ["Ascend950", "Ascend910B2", "Ascend910B1\n"] {
        let result = Command::new(&probe)
            .args([soc, "9.2.test"])
            .output()
            .unwrap();
        assert!(!result.status.success() && result.stdout.is_empty());
    }
    let json = root.join("sizes.json");
    fs::write(&json, &facts).unwrap();
    let file = root.join("Work.csxx");
    fs::write(&file,r#"static unsafe class Kernels {
        private static float Wave(float x) => sinf(x) + cosf(x);
        public static void Scalar(float* x) { x[0] = Wave(x[0]); }
        public static void A(float* x, float* y, int n) => TileStore(y, erff(TileLoad(x))+erfcf(TileLoad(x)), n);
        public static void B(float* x, float* y, int n) => TileStore(y, tanhf(TileLoad(x)), n);
        public static void C(float* x, float* y, int n) => TileStore(y, -TileLoad(x), n);
    }"#).unwrap();
    let run = |action: &str, target: &str| {
        let mut cmd = gpu(action, &file, target);
        cmd.arg("--ascend-math-profile").arg(&json);
        cmd
    };
    let plan: serde_json::Value =
        serde_json::from_str(&success(&mut run("plan", "ascend-a3"))).unwrap();
    assert!(
        plan["ascend_math_profile"]
            .as_str()
            .unwrap()
            .starts_with("Ascend910B1 CANN-9.2.test ")
    );
    let tiles = plan["tiles"].as_array().unwrap();
    for (name, width, bytes) in [("A", 256, 12032), ("B", 512, 9024), ("C", 1024, 0)] {
        let t = tiles.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(t["elements_per_tile"], width);
        assert_eq!(t["math_scratch_bytes"], bytes);
        assert!(t["scratch_bytes"].as_u64().unwrap() <= 65536);
    }
    let cpp = success(&mut run("emit", "ascend-a2"));
    assert!(cpp.contains("pipe.InitBuffer(advanced, 320);"));
    assert!(cpp.contains("pipe.InitBuffer(mathTmp, 12032);"));
    assert!(cpp.contains("pipe.InitBuffer(mathTmp, 9024);"));
    assert!(cpp.contains("Ascend910B1 CANN-9.2.test"));
    for target in ["cpu", "nvidia", "ascend"] {
        let output = run("check", target).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--ascend-math-profile requires"));
    }
    for (key, bad, expected) in [
        ("/soc", serde_json::json!("Ascend950"), "Atlas A2/A3"),
        ("/cann", serde_json::json!("9.2\ncode"), "invalid CANN"),
        (
            "/reuse_source",
            serde_json::json!(true),
            "reuse_source=false",
        ),
        ("/dtype", serde_json::json!("f16"), "FP32"),
        (
            "/ops/Sin",
            serde_json::json!([[1, 32]]),
            "512 valid lengths",
        ),
        ("/ops/Cos/500", serde_json::json!([99, 98]), "length 501"),
        (
            "/ops/Erf/1",
            serde_json::json!([65536, 65536]),
            "exceeds 64 KiB",
        ),
        (
            "/ops/Sin/0",
            serde_json::json!([65530, 65535]),
            "scalar math requires",
        ),
    ] {
        let mut doc: serde_json::Value = serde_json::from_str(&facts).unwrap();
        *doc.pointer_mut(key).unwrap() = bad;
        fs::write(&json, doc.to_string()).unwrap();
        let output = run("check", "ascend-a2").output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && err.contains(expected),
            "{key} {err}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn distance_tiles_check_in_place_products_and_batched_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let module = include_str!("../libraries/TorchSharp/Kernels.csxx");
    let start = module.find("public static void L2Distance(").unwrap();
    let end = module[start..].find("public static void RowSum(").unwrap();
    let source = format!(
        "static unsafe class Kernels {{ {} }}",
        &module[start..start + end]
    );
    fs::write(&file, &source).unwrap();
    let reference = success(&mut gpu("mlir", &file, "cpu"));
    assert_eq!(
        reference
            .matches("distance input and output overlap")
            .count(),
        4
    );
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        assert_eq!(success(&mut gpu("mlir", &file, backend)), reference);
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let tiles = plan["tiles"].as_array().unwrap();
        for (name, finish) in [("L2Distance", false), ("L2Finish", true)] {
            let t = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(t["in_place_product"], finish);
            assert_eq!(t["scratch_bytes"], 12320);
        }
        let norm = tiles.iter().find(|t| t["name"] == "RowSumSquares").unwrap();
        assert_eq!(norm["passes"][0], "square");
        assert_eq!(norm["scratch_bytes"], 8224);
        success(&mut gpu("check", &file, backend));
    }
    fs::write(
        &file,
        source.replace("TileL2Finish(nx, ny,", "TileL2Finish(ny, nx,"),
    )
    .unwrap();
    assert!(
        !gpu("plan", &file, "ascend-a2")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(&file, source).unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
nint nil = IntPtr.Zero;
nint a = new IntPtr(4096);
nint b = new IntPtr(4100);
nint c = new IntPtr(8192);
nint bad = new IntPtr(-4);
if (Kernels.L2Distance(nil,nil,nil,0,1,2,1) != 0 ||
    Kernels.L2Finish(nil,nil,nil,2,0,1,0) != 0 ||
    Kernels.L2Distance(a,c,b,1,3,2,4) == 0 ||
    Kernels.L2Distance(c,a,b,1,3,2,4) == 0 ||
    Kernels.L2Finish(c,a,b,1,3,2,1) == 0 ||
    Kernels.L2Finish(a,c,b,2,1,1,0) == 0 ||
    Kernels.L2Distance(a,b,c,1,2,1,-1) == 0 ||
    Kernels.L2Distance(a,b,bad,1,3,1,0) == 0 ||
    Kernels.L2Finish(a,b,c,1,2,1,2) == 0 ||
    Kernels.L2Distance(a,b,c,int.MaxValue,2,3,64) == 0 ||
    Kernels.L2Distance(a,b,c,2,2,3,int.MaxValue) == 0 ||
    Kernels.L2Finish(a,b,c,2,32768,32768,0) == 0)
    throw new Exception("Distance guards");
Check(cudaMallocHost(out nint host, 12UL));
try
{
    Check(cudaMemset(host,255,12UL));
    Check(Kernels.L2Distance(nil,nil,host,1,1,3,0));
    float[] output = new float[3];
    System.Runtime.InteropServices.Marshal.Copy(host,output,0,3);
    if (output[0] != 0 || output[1] != 0 || output[2] != 0) throw new Exception("Empty distance");
}
finally { cudaFreeHost(host); }
Console.WriteLine("Distance guards");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Distance guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn quantized_tiles_validate_mixed_buffers_and_keep_signed_codes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let module = include_str!("../libraries/TorchSharp/Kernels.csxx");
    let start = module.find("public static void QuantizeWeights(").unwrap();
    let end = module.find("public static void L2Distance(").unwrap();
    let source = format!("static unsafe class Kernels {{ {} }}", &module[start..end]);
    fs::write(&file, &source).unwrap();
    let reference = success(&mut gpu("mlir", &file, "cpu"));
    assert!(reference.contains("memref<?xi8>"));
    assert!(reference.contains("arith.sitofp"));
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        assert_eq!(success(&mut gpu("mlir", &file, backend)), reference);
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &file, backend))).unwrap();
        let tiles = plan["tiles"].as_array().unwrap();
        for (name, rows, scratch) in [("QuantizeWeights", 1, 5152), ("DequantLinear", 4, 15392)] {
            let t = tiles.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(t["weight_dtype"], "i8");
            assert_eq!(t["rows_per_weight"], rows);
            assert_eq!(t["scratch_bytes"], scratch);
        }
        success(&mut gpu("check", &file, backend));
    }
    for invalid in [
        source.replace("TileDequantLinear(x, codes,", "TileDequantLinear(x, x,"),
        source.replace(
            "TileDequantLinear(x, codes, scales, output,",
            "TileDequantLinear(x, codes, output, scales,",
        ),
        source.replace("sbyte* codes", "byte* codes"),
    ] {
        fs::write(&file, invalid).unwrap();
        assert!(
            !gpu("plan", &file, "ascend-a2")
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    fs::write(&file, source).unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
nint nil = IntPtr.Zero;
nint a = new IntPtr(4096);
nint b = new IntPtr(4100);
nint c = new IntPtr(8192);
nint d = new IntPtr(12288);
nint bad = new IntPtr(-4);
nint offset = new IntPtr(4097);
if (Kernels.QuantizeWeights(nil,nil,nil,0,1) != 0 ||
    Kernels.DequantLinear(nil,nil,nil,nil,2,1,0) != 0 ||
    Kernels.QuantizeWeights(a,b,c,2,4) == 0 ||
    Kernels.QuantizeWeights(c,offset,a,2,4) == 0 ||
    Kernels.QuantizeWeights(a,c,b,2,4) == 0 ||
    Kernels.QuantizeWeights(a,c,d,int.MaxValue,2) == 0 ||
    Kernels.QuantizeWeights(a,c,d,-1,3) == 0 ||
    Kernels.QuantizeWeights(nil,nil,nil,1,0) == 0 ||
    Kernels.DequantLinear(a,c,d,b,2,4,2) == 0 ||
    Kernels.DequantLinear(d,offset,c,b,2,4,2) == 0 ||
    Kernels.DequantLinear(d,c,a,b,2,4,2) == 0 ||
    Kernels.DequantLinear(a,c,d,offset,2,4,2) == 0 ||
    Kernels.DequantLinear(d,c,a,bad,2,4,2) == 0 ||
    Kernels.DequantLinear(a,c,d,b,2,4,-1) == 0 ||
    Kernels.DequantLinear(a,c,d,b,2,int.MaxValue,1) == 0 ||
    Kernels.DequantLinear(a,c,d,b,1,int.MaxValue,2) == 0 ||
    Kernels.DequantLinear(a,c,d,b,2,0,int.MaxValue) == 0)
    throw new Exception("INT8 guards");
Check(cudaMallocHost(out nint host, 32UL));
try
{
    Check(cudaMemset(host,255,32UL));
    Check(Kernels.QuantizeWeights(nil,nil,host,2,0));
    Check(Kernels.DequantLinear(nil,nil,host,host + 8,3,0,2));
    float[] output = new float[8];
    System.Runtime.InteropServices.Marshal.Copy(host,output,0,8);
    for (int i = 0; i < output.Length; i++)
        if (output[i] != (i < 2 ? 1 : 0)) throw new Exception("Empty INT8");
}
finally { cudaFreeHost(host); }
Console.WriteLine("INT8 guards");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "INT8 guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn device_private_structs_stay_out_of_the_host_abi() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Kernels.csxx");
    let src = r#"
static unsafe class Kernels {
    private struct Cursor { public int index; }
    struct Scratch { public int value; }
    internal struct Config { public int baseValue; }
    public struct Frame { public Config config; }
    public static void Copy<T>(T* values, Config config) where T : unmanaged {
        Cursor c = default;
        c.index = threadIdx.x;
        Scratch tmp = default;
        tmp.value = config.baseValue + c.index;
        values[c.index] = (T)tmp.value;
    }
    public static void Assign(int* values, Frame frame) { values[0] = frame.config.baseValue; }
    public static void Unrelated(int* values) { values[1] = 23; }
}"#;
    fs::write(&file, src).unwrap();
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3", "cpu"] {
        let host = success(&mut gpu("bindings", &file, backend));
        assert!(!host.contains("Cursor") && !host.contains("Scratch"));
        assert!(host.contains("internal struct @Config"));
        assert!(host.contains("internal struct @Frame"));
        assert!(host.contains("internal static int @Copy<T>"));
        assert!(host.contains("internal static int @Assign("));
        assert!(host.contains("public static int @Unrelated("));
    }
    fs::write(
        root.join("Program.csxx"),
        r#"
using System;
using static Cuda;
var config = new Kernels.Config { baseValue = 40 };
var frame = new Kernels.Frame { config = config };
Check(cudaMallocHost(out nint p, 12UL));
try {
    Check(Kernels.Copy<int>(1,3,p,config));
    Check(Kernels.Assign(1,1,p,frame));
    Check(Kernels.Unrelated(1,1,p));
    int[] got = new int[3];
    System.Runtime.InteropServices.Marshal.Copy(p,got,0,3);
    if (got[0] != 40 || got[1] != 23 || got[2] != 42) throw new Exception("Bad binding");
} finally { cudaFreeHost(p); }
Console.WriteLine("Private GPU records");
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Private GPU records\n"
    );
    fs::write(
        &file,
        src.replace("internal struct Config", "private struct Config"),
    )
    .unwrap();
    let bad = gpu("bindings", &file, "nvidia").output().unwrap();
    assert!(!bad.status.success() && String::from_utf8_lossy(&bad.stderr).contains("CSXX2017"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn graph_memory_keeps_addresses_and_fences_unpaired_allocations() {
    let example = Path::new("examples/GpuGraphMemory");
    for backend in ["nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", example, backend));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", example, &backend).arg("--release")),
        "Graph allocations passed, 513 values and four replays\n"
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::copy(example.join("Kernels.csxx"), root.join("Kernels.csxx")).unwrap();
    fs::copy("tests/gpu/GraphMemory.csxx", root.join("Program.csxx")).unwrap();
    for profile in [None, Some("--release")] {
        assert_eq!(
            success(gpu("run", root, "cpu").args(profile)),
            "Graph reservation tests passed\n"
        );
    }
}

#[test]
fn grouped_tile_offsets_preserve_alias_extents_and_row_tails() {
    let root = Path::new("examples/GpuGroupedTiles");
    let mut first = None;
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let tiles = plan["tiles"].as_array().unwrap();
        let entry = tiles.iter().find(|t| t["name"] == "GroupMix").unwrap();
        assert_eq!(entry["row_width_arg"], 3);
        assert_eq!(entry["group"]["groups"], 2);
        assert_eq!(entry["additional_stores"][0]["group"]["index"], 1);
        assert_eq!(entry["additional_stores"][1]["output_arg"], 2);
        assert_eq!(first.get_or_insert_with(|| entry.clone()), entry);
        let effects = &plan["launch_abi"]["GroupMix"]["effects"];
        assert_eq!(effects["reads"], serde_json::json!([0, 1]));
        assert_eq!(effects["writes"], serde_json::json!([1, 2]));
        let blend = tiles.iter().find(|t| t["name"] == "RowBlend").unwrap();
        assert_eq!(blend["row_width_arg"], 4);
        let row = &plan["launch_abi"]["RowBlend"]["effects"];
        assert_eq!(row["reads"], serde_json::json!([0, 1, 2]));
        assert_eq!(row["writes"], serde_json::json!([3]));
        let code = success(&mut gpu("emit", root, backend));
        assert!(code.contains("v4 % v3 != 0") && code.contains("v4 > 715827882"));
        assert!(code.contains("v5 % v4 != 0 || v4 > 715827882"));
        if backend.starts_with("ascend-a") {
            assert!(code.contains("const int segments") && code.contains("v3 - col"));
            assert!(code.contains("SetGlobalBuffer(v0, (v4 * 3))"));
            assert!(code.contains("SetGlobalBuffer(v2, (v4 * 3))"));
            assert!(code.contains("g2[col + 2 * v4]"));
        }
    }
    let mlir = success(&mut gpu("mlir", root, "nvidia"));
    assert!(mlir.contains("grouped tile extent overflow") && mlir.contains("%gi3_2"));
    assert!(mlir.contains("broadcast row extent overflow") && mlir.contains("%arg2[%col2]"));
    assert_eq!(mlir.matches("memref.store").count(), 4);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    for (body, error) in [
        ("TileStore(a,TileLoadRow(a,w),n);", "row layout"),
        ("TileStore(a,TileLoad(b)+TileLoadRow(b,w),n);", "row layout"),
        (
            "TileStore(a,TileLoadRow(b,w)+TileLoadRow(b,n),n);",
            "share one width",
        ),
        (
            "TileStore(a,TileLoadGroupRow(b,w,2,2),n);",
            "in-range group index",
        ),
        (
            "TileStore(a,TileLoadGroup(b,w,0,0),n);",
            "positive group count",
        ),
        (
            "TileStore(a,TileLoadGroup(b,w,2,2),n);",
            "in-range group index",
        ),
        ("TileStore(a,TileLoadGroup(b,w,2,n),n);", "integer literals"),
        (
            "TileStoreGroup(a,TileLoadGroup(b,w,2,0),n,n,2,0);",
            "share one width",
        ),
        (
            "TileStoreGroup(a,TileLoad(a),n,w,2,1);",
            "consistent group count",
        ),
        (
            "TileStoreGroup(a,1f,n,w,2,0); TileStoreGroup(a,2f,n,w,2,0);",
            "final operation",
        ),
        (
            "TileStoreGroup(a,1f,n,w,2,0); TileStoreGroup(a,TileLoadGroup(b,w,2,0),n,w,2,1);",
            "move every TileLoad",
        ),
    ] {
        fs::write(&file,format!("static unsafe class Kernels {{public static void Bad(float* a,float* b,int w,int n) {{ {body} }} }}")).unwrap();
        let result = gpu("check", &file, "ascend-a2").output().unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(error),
            "{body}: {result:?}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn grouped_tile_launch_checks_physical_spans_before_copying() {
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", Path::new("examples/GpuGroupedTiles"), &backend).arg("--release")),
        "Grouped tiles passed 5 rows, 2051 lanes and 10 guards\n"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn cooperative_grid_remaps_3d_indices_only_for_eligible_calls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Kernels.csxx");
    let source = include_str!("../examples/GpuGridSync/Kernels.csxx");
    fs::write(
        &path,
        format!(
            r#"{}
        public static void Native(int* p) {{ p[Index()] = Index(); }}
        public static void Local(int* p) {{
            int i = Index();
            __syncthreads();
            Rendezvous();
            p[i] = i;
        }}
    }}"#,
            source.trim_end().strip_suffix('}').unwrap()
        ),
    )
    .unwrap();
    for backend in ["cpu", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &path, backend))).unwrap();
        let abi = &plan["launch_abi"];
        assert!(abi["Native"].get("packed_grid_max_threads").is_none());
        assert!(abi["Local"].get("packed_grid_max_threads").is_none());
        assert_eq!(abi["Exchange"]["packed_grid_max_threads"], 1024);
        let cpp = success(&mut gpu("emit", &path, backend));
        assert!(cpp.contains("gx != 1 || gy != 1 || gz != 1) return 720;"));
        if backend.starts_with("ascend-a") {
            continue;
        }
        assert!(cpp.contains("gpu_Index(csxx_native_lane())"));
        let mut body = String::new();
        if backend == "cpu" {
            body.push_str(&cpp);
        } else {
            body.push_str("#include \"cpu.hpp\"\n#define __aicore__\n#define __global__\ninline void asc_syncthreads() { __syncthreads(); }\n");
            let mut skip = false;
            for line in cpp[cpp.find("#define CSXX_GRID_INLINE").unwrap()..].lines() {
                if line.starts_with("extern \"C\" int gpu_launch_") {
                    skip = true;
                }
                if !skip {
                    body.push_str(line);
                    body.push('\n');
                }
                if line == "}" {
                    skip = false;
                }
            }
        }
        body.push_str(
            r#"
        #include <cassert>
        int main() {
            int data[98]{};
            int rc = gpu_launch(dim3(1),dim3(96),true,[&]{
                gpu_Exchange(data+1,3,false,-9,2,2,2,3,2,2);
            });
            assert(!rc && !data[0] && !data[97]);
            for (int i=0; i<96; ++i) assert(data[i+1] == -3*((i+1)%96)-9);
            rc = gpu_launch(dim3(2,2,2),dim3(3,2,2),false,[&]{ gpu_Native(data+1); });
            assert(!rc);
            for (int i=0; i<96; ++i) assert(data[i+1] == i);
        }"#,
        );
        let model = dir.path().join("simt.cpp");
        let exe = dir.path().join("simt");
        fs::write(&model, body).unwrap();
        let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
        success(
            Command::new(clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-Werror",
                    "-O2",
                    "-pthread",
                    "-Iruntime/gpu",
                ])
                .arg(model)
                .arg("-o")
                .arg(&exe),
        );
        success(&mut Command::new(exe));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn cooperative_capture_cannot_drop_the_required_grid_barrier() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::copy(
        "examples/GpuGridSync/Kernels.csxx",
        root.join("Kernels.csxx"),
    )
    .unwrap();
    fs::copy("tests/gpu/GridCapture.csxx", root.join("Program.csxx")).unwrap();
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Captured cooperative launch passed\n"
    );
}

#[test]
fn cooperative_barriers_preserve_parameter_width_and_require_grid_uniformity() {
    let root = Path::new("examples/GpuGridSync");
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let layout = &plan["launch_abi"]["Exchange"];
        assert_eq!(layout["layout"], "8112");
        assert_eq!(layout["effects"]["grid_sync"], true);
        let code = success(&mut gpu("emit", root, backend));
        if backend == "nvidia" {
            assert!(code.contains("cooperative_groups::this_grid().sync()"));
            assert!(code.contains("cudaLaunchCooperativeKernel("));
            assert!(!code.contains("gpu_Exchange<<<"));
            assert!(code.contains("static_cast<uint8_t>(v1)") && code.contains("(v2 != 0)"));
            assert!(code.contains("static_cast<int16_t>(v3)"));
        } else {
            assert_eq!(layout["packed_grid_max_threads"], 1024);
            assert!(code.contains("gx * gy * gz > 1024 / bx / by / bz) return 720;"));
            if backend.starts_with("ascend-a") {
                assert!(code.contains("0, gx * gy * gz * bx * by * bz, storage"));
                assert!(!code.contains("for (lane.blockIdx"));
            } else {
                assert!(code.contains("csxx_packed_lane(int(threadIdx.x),"));
            }
        }
    }
    assert_eq!(
        success(gpu("run", root, "cpu").arg("--release")),
        "Two cooperative launches with 37 lanes per block passed\n"
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Kernels.csxx");
    for guard in [
        "blockIdx.x == 0",
        "threadIdx.y > 0",
        "__syncthreads_count(blockIdx.x==1) > 0",
    ] {
        fs::write(&file,format!("static unsafe class Kernels {{ static void Wait() {{ __grid_sync(); }} public static void K(int* p) {{ if ({guard}) Wait(); p[threadIdx.x] = 1; }} }}")).unwrap();
        for backend in ["cpu", "nvidia", "ascend-a2"] {
            let output = gpu("check", &file, backend).output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success() && stderr.contains("divergent"),
                "{backend}: {stderr}"
            );
        }
    }
    // A block-varying guard is legal for a block-only barrier.
    fs::write(&file,"static unsafe class Kernels { public static void K(int* p) { if (blockIdx.x == 0) __syncthreads(); __grid_sync(); p[threadIdx.x] = 1; } }").unwrap();
    success(&mut gpu("check", &file, "nvidia"));
}

#[test]
fn partial_device_modules_preserve_source_scopes_and_share_one_launch_abi() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let entry = root.join("Kernels.csxx");
    let helper = root.join("Kernels.Helpers.csxx");
    let kernel = root.join("Kernels.Affine.csxx");
    let first = r#"using Number = System.Single;
static unsafe partial class Kernels {
    private static Number Add(Number x, Number y) => x+y;
}
"#;
    let second = r#"using Number = System.Int32;
static unsafe partial class Kernels {
    public static void AffineRelu(float* x, float* bias, float* y, float scale, Number count) {
        float scaled = Product(TileLoad(x),scale);
        TileStore(y, TileRelu(Add(scaled,TileLoad(bias))), count);
    }
}
"#;
    let third = r#"static unsafe partial class Kernels {
    private static float Product(float a, float b) => a*b;
}
"#;
    fs::write(&entry, first).unwrap();
    fs::write(&kernel, second).unwrap();
    fs::write(&helper, third).unwrap();
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/GpuTile/Program.csxx"),
    )
    .unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan = success(&mut gpu("plan", &entry, backend));
        assert!(plan.contains("AffineRelu"), "{plan}");
    }
    let bindings = success(&mut gpu("bindings", &entry, "cpu"));
    assert_eq!(bindings, success(&mut gpu("bindings", root, "cpu")));
    success(&mut gpu("check", root, "cpu"));
    assert_eq!(
        success(&mut gpu("run", root, "cpu")),
        "Tile: 2051 values, 13 guards\n"
    );
    // A helper edit changes the device artifact despite an identical launch signature.
    fs::write(&helper, third.replace("a*b", "a+b")).unwrap();
    assert_ne!(bindings, success(&mut gpu("bindings", &entry, "cpu")));
    fs::write(&helper, third.replace("a*b", "a*missing")).unwrap();
    let bad = gpu("check", root, "cpu").output().unwrap();
    let error = String::from_utf8_lossy(&bad.stderr);
    assert!(
        !bad.status.success() && error.contains("Kernels.Helpers.csxx:2:"),
        "{error}"
    );
    fs::write(&helper, third.replace("partial ", "")).unwrap();
    let bad = gpu("plan", &entry, "cpu").output().unwrap();
    assert!(
        !bad.status.success()
            && String::from_utf8_lossy(&bad.stderr).contains("static partial class Kernels")
    );
    // A traditional single-file module ignores unrelated siblings.
    fs::write(&entry, include_str!("../examples/GpuTile/Kernels.csxx")).unwrap();
    success(&mut gpu("plan", &entry, "cpu"));
}

#[test]
fn shared_device_companion_builds_same_math_in_host_and_kernel_contexts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let src = include_str!("../examples/GpuTile/Kernels.csxx")
        .replace("unsafe class", "unsafe partial class")
        .replace("TileLoad(x) * scale", "Product(TileLoad(x), scale)");
    fs::write(root.join("Kernels.csxx"), src).unwrap();
    let part = root.join("Kernels.Product.Shared.csxx");
    let shared = r#"#if CSXX_GPU
using Real = float;
static unsafe partial class Kernels {
    private static Real Product(Real x, Real y)
#else
using Real = double;
static class Reference {
    public static Real Product(Real x, Real y)
#endif
    {
        return x*y;
    }
}
"#;
    fs::write(&part, shared).unwrap();
    let program = include_str!("../examples/GpuTile/Program.csxx")
        .replace("x[i] * 2.0f", "(float)Reference.Product(x[i],2.0)");
    assert!(program.contains("Reference.Product"));
    fs::write(root.join("Program.csxx"), program).unwrap();
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        success(&mut gpu("check", root, backend));
    }
    assert_eq!(
        success(&mut gpu("run", root, "cpu")),
        "Tile: 2051 values, 13 guards\n"
    );
    // A project already contains the file. It must see the host definition
    // exactly once, while ordinary device files remain hidden.
    fs::write(
        root.join("Shared.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk" />"#,
    )
    .unwrap();
    success(&mut gpu("check", root, "cpu"));
    // Changing only the host declaration must invalidate the host cache.
    fs::write(&part, shared.replace("class Reference", "class Changed")).unwrap();
    let bad = gpu("check", root, "cpu").output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("Reference"));
    success(&mut gpu("plan", root, "cpu"));
}

#[test]
fn referenced_partial_device_symbols_keep_initializers_and_project_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let lib = root.join("Lib");
    fs::create_dir_all(&lib).unwrap();
    fs::write(root.join("App.csxxproj"),r#"<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/Gpu.csxxproj"/></ItemGroup></Project>"#).unwrap();
    fs::write(lib.join("Gpu.csxxproj"),r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><OutputType>Library</OutputType></PropertyGroup></Project>"#).unwrap();
    fs::write(lib.join("Host.csxx"), "public class Marker {}").unwrap();
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/GpuSymbols/Program.csxx"),
    )
    .unwrap();
    fs::write(root.join("Kernels.Unrelated.csxx"), "class HostOnly {}").unwrap();
    let source = include_str!("../examples/GpuSymbols/Kernels.csxx");
    let (prefix, body) = source.split_once("    public static int[] Output").unwrap();
    fs::write(
        lib.join("Kernels.csxx"),
        format!(
            "{}\n}}",
            prefix.replace("unsafe class", "unsafe partial class")
        ),
    )
    .unwrap();
    fs::write(
        lib.join("Kernels.Symbols.csxx"),
        format!("static unsafe partial class Kernels {{\n    public static int[] Output{body}"),
    )
    .unwrap();
    let code = success(&mut gpu("bindings", &lib.join("Kernels.csxx"), "cpu"));
    assert!(code.contains("Coefficients") && code.contains("Output"));
    success(&mut gpu("check", root, "cpu"));
    success(&mut gpu("run", root, "cpu"));
}

#[test]
fn block_update_matches_all_factorizations_and_preserves_sibling_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let entry = root.join("Kernels.csxx");
    fs::write(
        &entry,
        include_str!("../libraries/TorchSharp/Kernels.Linalg.csxx"),
    )
    .unwrap();
    fs::write(
        root.join("Kernels.Update.csxx"),
        include_str!("gpu/BlockUpdate.csxx"),
    )
    .unwrap();
    fs::write(
        root.join("Kernels.Spectral.Shared.csxx"),
        include_str!("../libraries/TorchSharp/Kernels.Spectral.Shared.csxx"),
    )
    .unwrap();
    fs::write(
        root.join("Kernels.Eigh.Shared.csxx"),
        include_str!("../libraries/TorchSharp/Kernels.Eigh.Shared.csxx"),
    )
    .unwrap();
    fs::write(
        root.join("Kernels.LDL.Shared.csxx"),
        include_str!("../libraries/TorchSharp/Kernels.LDL.Shared.csxx"),
    )
    .unwrap();
    for (name, source) in [
        (
            "Kernels.Eig.Shared.csxx",
            include_str!("../libraries/TorchSharp/Kernels.Eig.Shared.csxx"),
        ),
        (
            "Kernels.Fourier.Shared.csxx",
            include_str!("../libraries/TorchSharp/Kernels.Fourier.Shared.csxx"),
        ),
        (
            "Kernels.Gather.csxx",
            include_str!("../libraries/TorchSharp/Kernels.Gather.csxx"),
        ),
        (
            "Kernels.Complex.csxx",
            include_str!("../libraries/TorchSharp/Kernels.Complex.csxx"),
        ),
    ] {
        fs::write(root.join(name), source).unwrap();
    }
    // Keep a one-window control built from exactly the same butterfly.
    let control = include_str!("../libraries/TorchSharp/Kernels.Fourier.Shared.csxx")
        .replace("FourierStage", "SingleWindow")
        .replace("count*2,2);", "count*2);");
    fs::write(root.join("Kernels.Control.Shared.csxx"), control).unwrap();
    let names = [
        "FourierStage",
        "SingleWindow",
        "WindowOverwrite",
        "GatherLanes32",
        "GatherLanes64",
        "Gather8",
        "Gather16",
        "Gather32",
        "Gather64",
        "QRFactor",
        "ApplyReflectors",
        "LUFactor",
        "PivotRows",
        "CholeskyFactor",
        "Determinant",
        "TriangularSolve",
        "Mutate",
        "PageUpdate",
        "JacobiSvd",
        "JacobiEigh",
        "SchurEig",
        "LDLFactor",
        "LDLSolve",
    ];
    for backend in ["nvidia", "cpu", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &entry, backend))).unwrap();
        assert_eq!(
            plan["block_plans"]["Mutate"]["spans"]["0"]["access"],
            "update"
        );
        assert_eq!(plan["block_plans"]["Mutate"]["staging_bytes"], 5120);
        assert_eq!(plan["block_plans"]["JacobiSvd"]["staging_bytes"], 20480);
        assert_eq!(plan["block_plans"]["JacobiEigh"]["staging_bytes"], 16384);
        assert_eq!(plan["block_plans"]["SchurEig"]["staging_bytes"], 16384);
        assert_eq!(plan["block_plans"]["LDLFactor"]["staging_bytes"], 11264);
        assert_eq!(plan["block_plans"]["LDLSolve"]["staging_bytes"], 18432);
        for (name, windows) in [("FourierStage", 2), ("SingleWindow", 1)] {
            let stage = &plan["block_plans"][name];
            assert_eq!(stage["staging_bytes"], 9216);
            assert_eq!(stage["spans"]["0"]["windows"], windows);
            assert_eq!(stage["spans"]["1"]["windows"], 1);
            assert_eq!(stage["spans"]["2"]["windows"], windows);
        }
        for name in names.iter().filter(|name| name.starts_with("Gather")) {
            assert_eq!(plan["block_plans"][name]["staging_bytes"], 5120);
            let effects = &plan["launch_abi"][name]["effects"];
            assert_eq!(effects["reads"], serde_json::json!([0]));
            assert_eq!(effects["writes"], serde_json::json!([1]));
        }
        assert_eq!(
            plan["launch_abi"]["Mutate"]["effects"]["reads"],
            serde_json::json!([0])
        );
        assert_eq!(
            plan["launch_abi"]["Mutate"]["effects"]["writes"],
            serde_json::json!([0])
        );
        if backend.starts_with("ascend-a") {
            for name in names {
                assert_eq!(
                    plan["dispatch"][name], "ascend-block-dma",
                    "{backend}: {name}"
                );
            }
        }
    }
    let code = success(&mut gpu("emit", &entry, "ascend-a2"));
    let mut header = String::new();
    for line in code
        .lines()
        .filter(|s| s.starts_with("struct GpuDim ") || s.starts_with("struct GpuLane "))
    {
        header.push_str(line);
        header.push('\n');
    }
    let start = code
        .find("template<class T, int Capacity> struct CsxxBlockReader")
        .unwrap();
    let last = code.find("struct CsxxBlockUpdate {").unwrap();
    let end = last + code[last..].find("\n};\n").unwrap() + 4;
    header.push_str(&code[start..end]);
    let begin = code
        .rfind("__aicore__ inline int32_t gpu_Project(")
        .unwrap();
    let end = begin + code[begin..].find("\n}\n").unwrap() + 3;
    header.push_str(&code[begin..end]);
    for helper in [
        "SvdRoot",
        "SvdAbs",
        "EigRoot",
        "EigAbs",
        "LDLAbs",
        "SchurRoot",
        "SchurAbs",
        "SchurNorm",
    ] {
        let begin = code
            .rfind(&format!("__aicore__ inline float gpu_{helper}("))
            .unwrap();
        let end = begin + code[begin..].find("\n}\n").unwrap() + 3;
        header.push_str(&code[begin..end]);
    }
    for name in names {
        let begin = code
            .find(&format!("__aicore__ inline void gpu_{name}("))
            .unwrap();
        let end = code
            .find(&format!("extern \"C\" int gpu_launch_{name}("))
            .unwrap();
        header.push_str(&code[begin..end]);
    }
    fs::write(root.join("update.hpp"), header).unwrap();
    let executable = root.join("model");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
    success(
        Command::new(clang)
            .args(["--driver-mode=g++", "-std=c++17", "-O2", "-Werror", "-I"])
            .arg(root)
            .arg("tests/gpu/update_model.cpp")
            .arg("-o")
            .arg(&executable),
    );
    success(&mut Command::new(executable));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn fused_multiply_add_rounds_only_once_in_aiv_device_code() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("tests/gpu/Fused.csxx");
    for backend in ["cpu", "nvidia", "ascend"] {
        let code = success(&mut gpu("emit", source, backend));
        assert!(code.contains("fmaf(") && !code.contains("gpu_fmaf("));
    }
    let code = success(&mut gpu("emit", source, "ascend-a2"));
    assert!(code.contains("gpu_fmaf(") && !code.contains("pipe.InitBuffer("));
    let a3 = success(&mut gpu("emit", source, "ascend-a3"));
    assert!(a3.contains("gpu_fmaf("));
    let unused = success(&mut gpu(
        "emit",
        Path::new("tests/gpu/AivMath.csxx"),
        "ascend-a2",
    ));
    assert!(!unused.contains("gpu_fmaf("));
    let start = code.find("struct GpuDim").unwrap();
    let launch = code.find("extern \"C\" int gpu_launch_Fused").unwrap();
    let end = launch + code[launch..].find("\n}\n").unwrap() + 3;
    fs::write(
        root.join("fused_aiv.hpp"),
        format!("{}{}", &code[start..launch], &code[end..]),
    )
    .unwrap();
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    let model = root.join("fused");
    for contract in ["-ffp-contract=off", "-ffp-contract=fast"] {
        success(
            Command::new(&clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-Werror",
                    "-O2",
                    contract,
                    "-I",
                ])
                .arg(root)
                .arg("tests/gpu/fused_aiv.cpp")
                .arg("-o")
                .arg(&model),
        );
        assert_eq!(
            success(&mut Command::new(&model)),
            "640608 fused multiply-add cases passed\n"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn generated_binary64_expressions_match_host_bits_and_rounding() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("tests/gpu/SoftDouble.csxx");
    let cuda = success(&mut gpu("emit", source, "nvidia"));
    assert!(cuda.contains("fmod(") && !cuda.contains("gpu_CsxxF64"));
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    let executable = root.join("binary64");
    for (backend, mode) in [
        ("ascend", "-DMODEL_SIMT"),
        ("ascend-a2", "-DMODEL_AIV"),
        ("ascend-a3", "-DMODEL_AIV"),
        ("cpu", "-DHOST_EXECUTOR"),
    ] {
        let code = success(&mut gpu("emit", source, backend));
        let header = if backend == "cpu" {
            assert!(!code.contains("gpu_CsxxF64"));
            code
        } else {
            let start = code
                .find(if backend == "ascend" {
                    "#define CSXX_FP_INLINE"
                } else {
                    "struct GpuDim"
                })
                .unwrap();
            let launch = code.find("extern \"C\" int gpu_launch_SoftDouble").unwrap();
            let end = launch + code[launch..].find("\n}\n").unwrap() + 3;
            let header = format!("{}{}", &code[start..launch], &code[end..]);
            assert!(header.contains("gpu_CsxxF64Div(") && header.contains("gpu_CsxxF64Integer("));
            header
        };
        fs::write(root.join("soft_double.hpp"), header).unwrap();
        success(
            Command::new(&clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-Werror",
                    "-ffp-contract=off",
                    "-O2",
                    "-pthread",
                    mode,
                    "-I",
                ])
                .arg(root)
                .arg("tests/gpu/soft_double.cpp")
                .arg("-o")
                .arg(&executable),
        );
        assert_eq!(
            success(&mut Command::new(&executable)),
            "315876 binary64 pairs passed\n",
            "{backend}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn broadcast_double_runs_generated_products_without_narrowing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    for (backend, mode) in [
        ("cpu", "-DHOST_EXECUTOR"),
        ("nvidia", "-DMODEL_CUDA"),
        ("ascend", "-DMODEL_ASCEND"),
        ("ascend-a2", "-DMODEL_AIV"),
        ("ascend-a3", "-DMODEL_AIV"),
    ] {
        let code = success(&mut gpu("emit", source, backend));
        let header = if backend == "cpu" {
            code
        } else {
            // Keep all generated device helpers. Only the vendor headers
            // and host launcher require a vendor toolchain.
            let launch = code
                .find("extern \"C\" int gpu_launch_BroadcastMatmulDouble")
                .unwrap();
            let end = launch + code[launch..].find("\n}\n").unwrap() + 3;
            let start = code[..launch].rfind("#include").unwrap();
            let start = start + code[start..].find('\n').unwrap() + 1;
            format!("{}{}", &code[start..launch], &code[end..])
        };
        fs::write(root.join("broadcast_double.hpp"), header).unwrap();
        let model = root.join(backend);
        success(
            Command::new(&clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-Werror",
                    "-O2",
                    "-ffp-contract=off",
                    "-pthread",
                    mode,
                    "-I",
                ])
                .arg(root)
                .arg("tests/gpu/broadcast_double.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(model));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn prefix_and_wide_reductions_run_generated_dma_in_reversed_core_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("Kernels.csxx");
    fs::copy("libraries/TorchSharp/Kernels.Prefix.Shared.csxx", &source).unwrap();
    for part in [
        "Kernels.Ieee.Shared.csxx",
        "Kernels.WideReduction.csxx",
        "Kernels.Search.Shared.csxx",
        "Kernels.Bounds.csxx",
    ] {
        fs::copy(
            Path::new("libraries/TorchSharp").join(part),
            root.join(part),
        )
        .unwrap();
    }
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    for backend in ["ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &source, backend))).unwrap();
        for entry in [
            "Prefix8",
            "Prefix16",
            "Prefix32",
            "Prefix64",
            "PrefixBackward32",
            "PrefixBackward64",
            "Locate8",
            "Locate16",
            "Locate32",
            "Locate64",
            "ReduceU8",
            "ReduceI8",
            "ReduceI16",
            "ReduceI32",
            "ReduceI64",
            "ReduceF64",
            "BoundsWords",
        ] {
            assert_eq!(
                plan["dispatch"][entry], "ascend-block-dma",
                "{backend} {entry}"
            );
        }
        let emitted = success(&mut gpu("emit", &source, backend));
        let mut body = emitted[emitted.find("struct GpuDim").unwrap()..].to_owned();
        while let Some(start) = body.find("extern \"C\" int gpu_launch_") {
            let end = start + body[start..].find("\n}\n").unwrap() + 3;
            body.replace_range(start..end, "");
        }
        fs::write(root.join("prefix_block.hpp"), body).unwrap();
        let exe = root.join("prefix_block");
        success(
            Command::new(&clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-Werror",
                    "-ffp-contract=off",
                    "-O2",
                    "-I",
                ])
                .arg(root)
                .arg("tests/gpu/prefix_block.cpp")
                .arg("-o")
                .arg(&exe),
        );
        success(&mut Command::new(exe));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn binary64_block_dma_preserves_signed_zero_and_scalar_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("tests/gpu/Binary64.csxx");
    for backend in ["ascend", "ascend-a2", "ascend-a3", "cpu", "nvidia"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", source, backend))).unwrap();
        assert_eq!(
            plan["launch_abi"]["Binary64"]["software_fp64"],
            backend.starts_with("ascend")
        );
        if backend.starts_with("ascend-a") {
            assert_eq!(plan["dispatch"]["Binary64"], "ascend-block-dma");
        }
    }
    let code = success(&mut gpu("emit", source, "ascend-a2"));
    let start = code.find("struct GpuDim").unwrap();
    let launch = code.find("extern \"C\" int gpu_launch_Binary64").unwrap();
    let end = launch + code[launch..].find("\n}\n").unwrap() + 3;
    let header = format!("{}{}", &code[start..launch], &code[end..]);
    fs::write(root.join("binary64_block.hpp"), header).unwrap();
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    let executable = root.join("binary64_block");
    success(
        Command::new(clang)
            .args([
                "--driver-mode=g++",
                "-std=c++17",
                "-Werror",
                "-ffp-contract=off",
                "-O2",
                "-I",
            ])
            .arg(root)
            .arg("tests/gpu/binary64_block.cpp")
            .arg("-o")
            .arg(&executable),
    );
    success(&mut Command::new(executable));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn aiv_gamma_handles_adjacent_poles_and_avoids_unrelated_software_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = Path::new("tests/gpu/GammaScalar.csxx");
    for backend in ["cpu", "nvidia", "ascend"] {
        let code = success(&mut gpu("emit", source, backend));
        assert!(code.contains("tgammaf(") && code.contains("lgammaf("));
        assert!(!code.contains("gpu_CsxxGamma") && !code.contains("gpu_CsxxF64"));
    }
    let model = root.join("gamma");
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    for backend in ["ascend-a2", "ascend-a3"] {
        let code = success(&mut gpu("emit", source, backend));
        assert!(code.contains("gpu_tgammaf(") && code.contains("gpu_lgammaf("));
        assert!(code.contains("gpu_CsxxF64Div(") && !code.contains("gpu_CsxxF64Rem("));
        assert!(!code.contains("pipe.InitBuffer("));
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", source, backend))).unwrap();
        assert_eq!(plan["launch_abi"]["GammaScalar"]["software_fp64"], true);
        let start = code.find("struct GpuDim").unwrap();
        let launch = code
            .find("extern \"C\" int gpu_launch_GammaScalar")
            .unwrap();
        let end = launch + code[launch..].find("\n}\n").unwrap() + 3;
        fs::write(
            root.join("gamma_scalar.hpp"),
            format!("{}{}", &code[start..launch], &code[end..]),
        )
        .unwrap();
        success(
            Command::new(&clang)
                .args(["--driver-mode=g++", "-std=c++17", "-Werror", "-O2", "-I"])
                .arg(root)
                .arg("tests/gpu/gamma_scalar.cpp")
                .arg("-o")
                .arg(&model),
        );
        assert!(success(&mut Command::new(&model)).starts_with("117490 Gamma inputs passed"));
        let other = success(&mut gpu("emit", Path::new("tests/gpu/Fused.csxx"), backend));
        assert!(other.contains("gpu_fmaf("));
        assert!(!other.contains("gpu_CsxxGamma") && !other.contains("gpu_CsxxF64"));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn atomic_dma_separates_grid_modes_and_preserves_neighbors_across_streams() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for path in ["Kernels.csxx", "Program.csxx"] {
        fs::copy(
            Path::new("examples/GpuAtomicScatter").join(path),
            root.join(path),
        )
        .unwrap();
    }
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    for backend in ["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", root, backend))).unwrap();
        let dma = backend.starts_with("ascend-a");
        let scatter = &plan["launch_abi"]["Scatter"]["effects"];
        assert_eq!(scatter["grid_exclusive"], false);
        assert_eq!(scatter["atomics"], serde_json::json!([0, 1]));
        assert_eq!(scatter["atomic_dma"], dma);
        assert_eq!(scatter["atomic_dma_bytes"], if dma { 32 } else { 0 });
        assert_eq!(
            plan["launch_abi"]["Finish"]["effects"]["grid_exclusive"],
            true
        );
        let mut code = success(&mut gpu("emit", root, backend));
        if !dma {
            assert!(!code.contains("csxx_dma_update"));
            continue;
        }
        assert_eq!(plan["dispatch"]["Scatter"], "ascend-atomic-dma");
        assert_eq!(plan["dispatch"]["Finish"], "ascend-serial");
        assert!(code.contains("gpu_Increment<true>") && code.contains("gpu_Increment<false>"));
        assert!(code.contains("gpu_Add<csxx_dma>"));
        assert_eq!(code.matches("pipe.InitBuffer(updates, 32)").count(), 1);
        assert!(code.contains("partitioned_Scatter<<<groups > 32 ? 32 : groups, 0, stream>>>"));
        for entry in ["Scatter", "Finish"] {
            let start = code
                .find(&format!("extern \"C\" int gpu_launch_{entry}("))
                .unwrap();
            let end = start + code[start..].find("\n}\n").unwrap() + 3;
            code.replace_range(start..end, "");
        }
        fs::write(
            root.join("atomic_dma.hpp"),
            &code[code.find("struct GpuDim").unwrap()..],
        )
        .unwrap();
        let model = root.join("atomics");
        success(
            Command::new(&clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-O2",
                    "-Werror",
                    "-pthread",
                    "-I",
                ])
                .arg(root)
                .arg("tests/gpu/atomic_dma.cpp")
                .arg("-o")
                .arg(&model),
        );
        success(&mut Command::new(&model));
    }
    let backend = std::env::var("CSXX_TEST_GPU").unwrap_or_else(|_| "cpu".into());
    assert_eq!(
        success(gpu("run", root, &backend).arg("--release")),
        "Atomic scatter passed two streams, 8198 lanes and five overloads\n"
    );
}

#[test]
fn atomic_dma_rejects_observed_values_nonatomic_aliases_and_private_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Bad.csxx");
    for (helper, body, reason) in [
        ("", "int old=atomicAdd(p,1);", "previous value"),
        ("", "atomicSub(p,atomicAdd(p,1));", "previous value"),
        (
            "static int Fetch(int* p) => atomicMax(p,1);",
            "Fetch(p);",
            "previous value",
        ),
        ("", "atomicCAS(p,1,2);", "supports int"),
        ("", "atomicExch(p,1);", "supports int"),
        ("", "atomicAdd(p,p[1]);", "ordinary pointer"),
        (
            "static void Store(int* p){p[0]=2;}",
            "Store(p+1);atomicAdd(p,1);",
            "ordinary pointer",
        ),
        ("", "int x=0; atomicAdd(&x,1);", "private storage"),
        ("", "atomicAdd(p,1);__syncthreads();", "collectives"),
    ] {
        fs::write(&path,format!("static unsafe class Kernels {{ {helper} public static void Update(int* p) {{ {body} }} }}")).unwrap();
        let result = gpu("check", &path, "ascend-a2").output().unwrap();
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && message.contains(reason),
            "{body} {message}"
        );
    }
}

#[test]
fn block_atomic_runs_generated_histograms_and_launch_guards() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("Kernels.csxx");
    fs::copy("libraries/TorchSharp/Kernels.Histogram.csxx", &path).unwrap();
    let clang = std::env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang++".into());
    for backend in ["ascend-a2", "ascend-a3"] {
        let plan: serde_json::Value =
            serde_json::from_str(&success(&mut gpu("plan", &path, backend))).unwrap();
        for (name, targets, reads) in [("HistogramF32", vec![3], 3), ("BinCount", vec![5, 6], 5)] {
            let effects = &plan["launch_abi"][name]["effects"];
            assert_eq!(effects["atomics"], serde_json::json!(targets));
            assert_eq!(effects["writes"], effects["atomics"]);
            assert_eq!(effects["atomic_dma_bytes"], 32);
            assert_eq!(plan["dispatch"][name], "ascend-atomic-dma");
            let spans = &plan["block_plans"][name];
            assert_eq!(spans["staging_bytes"], reads * 4096);
            for i in targets {
                assert_eq!(spans["spans"][i.to_string()]["access"], "atomic");
                assert_eq!(spans["spans"][i.to_string()]["bytes"], 0);
            }
        }
        let emitted = success(&mut gpu("emit", &path, backend));
        let body = emitted[emitted.find("struct GpuDim").unwrap()..]
            .lines()
            .filter(|line| !line.contains("<<<"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(root.join("histogram_dma.hpp"), body).unwrap();
        let exe = root.join("histogram_dma");
        success(
            Command::new(&clang)
                .args([
                    "--driver-mode=g++",
                    "-std=c++17",
                    "-Werror",
                    "-ffp-contract=off",
                    "-O2",
                    "-I",
                ])
                .arg(root)
                .arg("tests/gpu/histogram_dma.cpp")
                .arg("-o")
                .arg(&exe),
        );
        success(&mut Command::new(exe));
    }
}

#[test]
fn block_atomic_rejects_aliases_mixed_ordinary_access_and_observed_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Kernels.csxx");
    for (body, reason) in [
        (
            "BlockAtomic(y,1); int* p=y; atomicAdd(p,x[0]);",
            "direct atomic destination",
        ),
        (
            "BlockAtomic(y,1); atomicAdd(y,y[0]+x[0]);",
            "direct atomic destination",
        ),
        (
            "BlockAtomic(y,1); y[0]=0; atomicAdd(y,x[0]);",
            "direct atomic destination",
        ),
        (
            "BlockAtomic(y,1); atomicAdd(x,y[0]);",
            "direct indexed accesses",
        ),
        (
            "BlockAtomic(y,1); int previous=atomicAdd(y,x[0]);",
            "previous value",
        ),
        ("BlockAtomic(y,1); atomicExch(y,x[0]);", "supports int"),
        (
            "BlockAtomic(y,1); atomicAdd(y,x[0]); __syncthreads();",
            "collectives",
        ),
        (
            "BlockAtomic(y,1); atomicAdd(y,x[0]); int local=0; atomicAdd(&local,2);",
            "private storage",
        ),
        ("BlockAtomic(y,1); atomicAdd(y,x[0]); x[0]=1;", "read-only"),
        (
            "BlockWrite(y,1); atomicAdd(y,x[0]);",
            "direct indexed accesses",
        ),
    ] {
        fs::write(&path, format!("static unsafe class Kernels {{ public static void Deposit(int* x,int* y) {{ BlockRead(x,1); {body} }} }}")).unwrap();
        let result = gpu("check", &path, "ascend-a2").output().unwrap();
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && message.contains(reason),
            "{body} {message}"
        );
    }
}
