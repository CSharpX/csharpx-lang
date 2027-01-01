//! An opt-in CSharpX device compilation pipeline, independent of the host RID.
mod artifact;
mod atomic;
mod blocks;
mod check;
mod effects;
mod emit;
mod globals;
mod handles;
mod image;
mod integer;
mod records;
mod soft64;
mod sources;
mod spaces;
mod specialize;
mod tile;
mod tiling;
mod uniform;
mod warp;

use crate::{Project, Snapshot, cache, sema, tools};
use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Backend {
    /// CUDA Toolkit and NVIDIA GPU.
    #[value(alias = "cuda")]
    Nvidia,
    /// Ascend 950PR/950DT SIMT, CANN 9.2.
    #[value(alias = "huawei")]
    Ascend,
    /// Atlas A2/A3 (dav-2201), AIV scalar, collective and tiled execution.
    #[value(alias = "ascend-a3")]
    AscendA2,
    /// Synchronous host reference executor.
    Cpu,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Action {
    /// Type-check the kernels and host without a vendor SDK.
    Check,
    /// Print the generated device source and C launch wrappers.
    Emit,
    /// Print the corresponding CSharpX host bindings, including vendor operators.
    Bindings,
    /// Inspect kernel argument layouts, tile operations and scratch buffers.
    Plan,
    /// Print portable standard-dialect MLIR for the module's tile entries.
    Mlir,
    /// Compile the device library and CSharpX host, then print the executable path.
    Build,
    /// Build and run on the selected backend.
    Run,
}

#[derive(Args)]
pub(crate) struct Options {
    #[arg(value_enum)]
    action: Action,
    /// Directory with Kernels.csxx and Program.csxx, or a .csxxproj.
    /// A single kernel file is also accepted for inspection and check.
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Explicit target. Hardware requests never fall back to the CPU.
    #[arg(long, value_enum)]
    backend: Backend,
    /// CUDA code generation target, e.g. sm_80 or sm_90a. Defaults to nvcc's target.
    #[arg(long, value_name = "SM", value_parser = CudaArch::parse)]
    cuda_arch: Option<CudaArch>,
    /// CANN workspace query results for Atlas A2/A3. See tools/probe_ascend_math.cpp.
    #[arg(long, value_name = "JSON")]
    ascend_math_profile: Option<PathBuf>,
    /// Log generated host launch names and return codes to stderr, without synchronizing.
    #[arg(long)]
    trace_launches: bool,
    /// Close an entry, e.g. --specialize 'Fill<float>' or 'Convert<System.Half,float>'. Repeat for more variants.
    #[arg(long, value_name = "KERNEL<T>")]
    specialize: Vec<String>,
    /// Optimize both the host and the device library.
    #[arg(long)]
    release: bool,
    /// Arguments forwarded to the host by run.
    #[arg(last = true)]
    args: Vec<std::ffi::OsString>,
}

#[derive(Clone)]
struct CudaArch {
    name: String,
    capability: u16,
}

struct CudaLink<'a> {
    arch: Option<&'a CudaArch>,
    conditions: bool,
}

impl CudaArch {
    fn parse(name: &str) -> std::result::Result<Self, String> {
        let invalid = || format!("expected an NVIDIA target such as sm_80 or sm_90a, got '{name}'");
        let number = name.strip_prefix("sm_").ok_or_else(invalid)?;
        let number = number.strip_suffix(['a', 'f']).unwrap_or(number);
        if !(2..=3).contains(&number.len())
            || number.starts_with('0')
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        Ok(Self {
            name: name.to_owned(),
            capability: number.parse().map_err(|_| invalid())?,
        })
    }
}

impl Backend {
    fn soft64(self) -> bool {
        matches!(self, Self::Ascend | Self::AscendA2)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Ascend => "ascend",
            Self::AscendA2 => "ascend-a2",
            Self::Cpu => "cpu",
        }
    }

    fn compile(
        self,
        source: &Path,
        library: &Path,
        output: &Path,
        device_key: &str,
        release: bool,
        cuda: CudaLink<'_>,
    ) -> Result<()> {
        let (variable, compiler, flags): (_, _, &[&str]) = match self {
            Self::Nvidia => (
                "CSXX_NVCC",
                "nvcc",
                &["--shared", "--cudart", "shared", "-Xcompiler", "-fPIC"],
            ),
            Self::Ascend => (
                "CSXX_BISHENG",
                "bisheng",
                &["-shared", "-fPIC", "--npu-arch=dav-3510", "--enable-simt"],
            ),
            Self::AscendA2 => (
                "CSXX_BISHENG",
                "bisheng",
                &["-shared", "-fPIC", "--npu-arch=dav-2201"],
            ),
            Self::Cpu => (
                "CSXX_CXX",
                "clang++",
                &["-shared", "-fPIC", "-std=c++17", "-pthread", "-fwrapv"],
            ),
        };
        let mut cmd = Command::new(env::var_os(variable).unwrap_or_else(|| compiler.into()));
        cmd.args(flags).arg(if release { "-O2" } else { "-O0" });
        if cuda.conditions && self == Self::Nvidia {
            // cudaGraphSetConditional is provided by the CUDA device
            // runtime. Include the nvlink step in the shared library build.
            cmd.args(["--relocatable-device-code=true", "--cudadevrt=static"]);
        }
        if let Some(target) = cuda.arch {
            cmd.arg(format!("--gpu-architecture={}", target.name));
        }
        let start = std::time::Instant::now();
        let manifest = artifact::Manifest::probe(self, &cmd, device_key, source, output);
        if manifest.as_ref().is_some_and(|m| m.matches(output)) {
            cache::trace("gpu-device", "hit", start);
            return Ok(());
        }
        if let Some(m) = &manifest {
            m.record_dependencies(&mut cmd);
        }
        cmd.arg(source);
        if matches!(self, Self::Ascend | Self::AscendA2) {
            cmd.arg("-lascendcl");
        }
        let status = cmd.arg("-o").arg(library).status().with_context(|| {
            format!(
                "starting {compiler} for {} (set {variable} to the compiler path)",
                self.name()
            )
        })?;
        ensure!(
            status.success(),
            "{compiler} failed for {} with {status}",
            self.name()
        );
        ensure!(
            library.is_file(),
            "{compiler} did not produce a shared library"
        );
        // Publish a complete replacement. Cache only the manifest of this
        // exact compilation, never executable bytes supplied by a cache.
        let record = manifest.as_ref().and_then(|m| m.capture(source, library));
        fs::rename(library, output)?;
        if let (Some(manifest), Some(record)) = (&manifest, record) {
            manifest.publish(&record);
        }
        cache::trace(
            "gpu-device",
            if manifest.is_some() {
                "miss"
            } else {
                "disabled"
            },
            start,
        );
        Ok(())
    }
}

pub(crate) fn execute(options: Options) -> Result<ExitCode> {
    let Options {
        action,
        path,
        backend,
        cuda_arch,
        ascend_math_profile,
        trace_launches,
        specialize,
        release,
        args,
    } = options;
    ensure!(
        args.is_empty() || action == Action::Run,
        "only gpu run accepts host arguments"
    );
    ensure!(
        !trace_launches
            || matches!(
                action,
                Action::Check | Action::Bindings | Action::Build | Action::Run
            ),
        "--trace-launches requires a host action (check, bindings, build or run)"
    );
    ensure!(
        cuda_arch.is_none() || backend == Backend::Nvidia,
        "--cuda-arch requires --backend nvidia"
    );
    ensure!(
        ascend_math_profile.is_none() || backend == Backend::AscendA2,
        "--ascend-math-profile requires --backend ascend-a2 or ascend-a3"
    );
    let profile = ascend_math_profile
        .as_deref()
        .map(tiling::Profile::read)
        .transpose()?
        .unwrap_or_default();
    let input = std::path::absolute(path)?;
    let single = input.extension().is_some_and(|ext| ext == "csxx") && !input.is_dir();
    let root = if input.is_dir() {
        input.as_path()
    } else {
        ensure!(
            single || input.extension().is_some_and(|ext| ext == "csxxproj"),
            "expected a directory, .csxxproj or .csxx kernel file"
        );
        input.parent().context("missing project directory")?
    };
    let mut standalone = false;
    let project = if single
        || (matches!(
            action,
            Action::Emit | Action::Bindings | Action::Plan | Action::Mlir
        ) && root.join("Kernels.csxx").is_file())
    {
        None
    } else {
        let host = if input.is_dir()
            && !fs::read_dir(root)?.any(|entry| {
                entry.is_ok_and(|e| e.path().extension().is_some_and(|ext| ext == "csxxproj"))
            }) {
            standalone = true;
            root.join("Program.csxx")
        } else {
            input.clone()
        };
        Some(Project::load(Some(&host))?)
    };
    let mut kernels = if single {
        input.clone()
    } else {
        root.join("Kernels.csxx")
    };
    if let Some(host) = &project {
        // A source library can own the device module. Preserve the usual
        // project boundary for defines in unrelated references.
        let candidates: Vec<_> = host
            .files
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == "Kernels.csxx"))
            .collect();
        ensure!(
            candidates.len() <= 1,
            "gpu requires a single Kernels.csxx across the project and its references"
        );
        if let Some(path) = candidates.first() {
            kernels = (*path).clone();
        }
    }
    let simt = backend != Backend::AscendA2;
    let sources = sources::Sources::read(&kernels, project.as_ref(), simt)?;
    let mut module = check::check_units(&kernels, sources.units, backend, &specialize, &profile)?;
    if matches!(action, Action::Plan | Action::Mlir) {
        if action == Action::Plan {
            // Validate target-specific field types and actual launch signatures.
            emit::device(&mut module, backend)?;
            println!(
                "{}",
                tile::describe(&mut module, backend, cuda_arch.as_ref())?
            );
        } else {
            ensure!(
                !module.tiles.is_empty(),
                "no TileStore, matrix or row tile entries in the module"
            );
            print!("{}", tile::mlir(&module)?);
        }
        return Ok(ExitCode::SUCCESS);
    }
    let device = emit::device(&mut module, backend)?;
    if action == Action::Emit {
        print!("{device}");
        return Ok(ExitCode::SUCCESS);
    }
    // An executable and its device library must agree on the argument ABI.
    let target = cuda_arch.as_ref().map_or("", |arch| arch.name.as_str());
    let key = cache::key(&[
        device.as_bytes(),
        backend.name().as_bytes(),
        target.as_bytes(),
    ]);
    let library = format!(
        "{}gpu_{}_{}{}",
        env::consts::DLL_PREFIX,
        backend.name(),
        &key[..16],
        env::consts::DLL_SUFFIX
    );
    let import = if cfg!(target_os = "macos") {
        format!("@executable_path/{library}")
    } else {
        format!("$ORIGIN/{library}")
    };
    let bindings = emit::bindings(&module, &import, backend, trace_launches)?;
    if action == Action::Bindings {
        print!("{bindings}");
        return Ok(ExitCode::SUCCESS);
    }
    if single {
        ensure!(
            action == Action::Check,
            "gpu build/run expects a directory or .csxxproj with a CSharpX host"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let mut project = project.context("missing GPU host project")?;
    if standalone {
        // Loading Program.csxx alone deliberately skips siblings. Only
        // import explicitly shared companions of its partial device module.
        for path in sources.shared {
            project.file_owners.insert(path.clone(), 0);
            project.own_files.push(path.clone());
            project.files.push(path);
        }
    }
    project
        .files
        .retain(|file| !sources.device_only.contains(file));
    project
        .own_files
        .retain(|file| !sources.device_only.contains(file));
    project.name.push_str(&format!(".{}", backend.name()));
    if trace_launches {
        project.name.push_str(".trace");
    }
    let define = match backend {
        Backend::Nvidia => "CSXX_NVIDIA",
        Backend::Ascend | Backend::AscendA2 => "CSXX_ASCEND",
        Backend::Cpu => "CSXX_CPU",
    };
    ensure!(
        !project.defines.iter().any(|name| matches!(
            name.as_str(),
            "CSXX_NVIDIA"
                | "CSXX_ASCEND"
                | "CSXX_CPU"
                | "CSXX_ASCEND_A2"
                | "CSXX_GPU_HOST"
                | "CSXX_GPU_SYMBOLS"
                | "CSXX_GPU_TRACE"
                | "CSXX_SIMT"
                | "CSXX_GPU"
        )),
        "gpu selects CSXX_NVIDIA, CSXX_ASCEND or CSXX_CPU automatically"
    );
    let mut defines = vec![define.to_owned(), "CSXX_GPU_HOST".into()];
    if !module.globals.fields.is_empty() {
        defines.push("CSXX_GPU_SYMBOLS".into());
    }
    if trace_launches {
        defines.push("CSXX_GPU_TRACE".into());
    }
    if backend == Backend::AscendA2 {
        defines.push("CSXX_ASCEND_A2".into());
    }
    project.defines.extend_from_slice(&defines);
    if let Some(owner) = project.file_owners.get(&kernels)
        && *owner != 0
    {
        let config = project
            .reference_options
            .get_mut(owner)
            .filter(|opts| opts.bundle.is_none())
            .context("device libraries require a source ProjectReference")?;
        config.defines.extend(defines);
    }

    let obj = root.join("obj").join(tools::profile(release)).join("gpu");
    let generated = obj.join(backend.name());
    let files = [
        (
            generated.join("Cuda.csxx"),
            include_str!("../runtime/gpu/Cuda.csxx"),
        ),
        (
            generated.join("Streams.csxx"),
            include_str!("../runtime/gpu/Streams.csxx"),
        ),
        (
            generated.join("Graphs.csxx"),
            include_str!("../runtime/gpu/Graphs.csxx"),
        ),
        (
            generated.join("GraphCapture.csxx"),
            include_str!("../runtime/gpu/GraphCapture.csxx"),
        ),
        (
            generated.join("Memory.csxx"),
            include_str!("../runtime/gpu/Memory.csxx"),
        ),
        (
            generated.join("Managed.csxx"),
            include_str!("../runtime/gpu/Managed.csxx"),
        ),
        (
            generated.join("Pools.csxx"),
            include_str!("../runtime/gpu/Pools.csxx"),
        ),
        (
            generated.join("PortablePools.csxx"),
            include_str!("../runtime/gpu/PortablePools.csxx"),
        ),
        (
            generated.join("PoolSharing.csxx"),
            include_str!("../runtime/gpu/PoolSharing.csxx"),
        ),
        (
            generated.join("Volume.csxx"),
            include_str!("../runtime/gpu/Volume.csxx"),
        ),
        (
            generated.join("Arrays.csxx"),
            include_str!("../runtime/gpu/Arrays.csxx"),
        ),
        (
            generated.join("PortableArrays.csxx"),
            include_str!("../runtime/gpu/PortableArrays.csxx"),
        ),
        (
            generated.join("Launch.csxx"),
            include_str!("../runtime/gpu/Launch.csxx"),
        ),
        (
            generated.join("GraphNodes.csxx"),
            include_str!("../runtime/gpu/GraphNodes.csxx"),
        ),
        (
            generated.join("GraphDag.csxx"),
            include_str!("../runtime/gpu/GraphDag.csxx"),
        ),
        (
            generated.join("GraphData.csxx"),
            include_str!("../runtime/gpu/GraphData.csxx"),
        ),
        (
            generated.join("GraphUpdate.csxx"),
            include_str!("../runtime/gpu/GraphUpdate.csxx"),
        ),
        (
            generated.join("GraphGeneric.csxx"),
            include_str!("../runtime/gpu/GraphGeneric.csxx"),
        ),
        (
            generated.join("GraphDot.csxx"),
            include_str!("../runtime/gpu/GraphDot.csxx"),
        ),
        (
            generated.join("Attributes.csxx"),
            include_str!("../runtime/gpu/Attributes.csxx"),
        ),
        (
            generated.join("GraphFrontier.csxx"),
            include_str!("../runtime/gpu/GraphFrontier.csxx"),
        ),
        (
            generated.join("GraphEvents.csxx"),
            include_str!("../runtime/gpu/GraphEvents.csxx"),
        ),
        (
            generated.join("GraphUsers.csxx"),
            include_str!("../runtime/gpu/GraphUsers.csxx"),
        ),
        (
            generated.join("GraphMemory.csxx"),
            include_str!("../runtime/gpu/GraphMemory.csxx"),
        ),
        (
            generated.join("Textures.csxx"),
            include_str!("../runtime/gpu/Textures.csxx"),
        ),
        (
            generated.join("PortableTextures.csxx"),
            include_str!("../runtime/gpu/PortableTextures.csxx"),
        ),
        (
            generated.join("DriverInterop.csxx"),
            include_str!("../runtime/gpu/DriverInterop.csxx"),
        ),
        (
            generated.join("Ipc.csxx"),
            include_str!("../runtime/gpu/Ipc.csxx"),
        ),
        (
            generated.join("CpuIpc.csxx"),
            include_str!("../runtime/gpu/CpuIpc.csxx"),
        ),
        (
            generated.join("Symbols.csxx"),
            include_str!("../runtime/gpu/Symbols.csxx"),
        ),
        (
            generated.join("ExternalResources.csxx"),
            include_str!("../runtime/gpu/ExternalResources.csxx"),
        ),
        (
            generated.join("ExternalMemory.csxx"),
            include_str!("../runtime/gpu/ExternalMemory.csxx"),
        ),
        (
            generated.join("DrmSync.csxx"),
            include_str!("../runtime/gpu/DrmSync.csxx"),
        ),
        (
            generated.join("ExternalSemaphores.csxx"),
            include_str!("../runtime/gpu/ExternalSemaphores.csxx"),
        ),
        (
            generated.join("GraphConditional.csxx"),
            include_str!("../runtime/gpu/GraphConditional.csxx"),
        ),
        (
            generated.join("DeviceControl.csxx"),
            include_str!("../runtime/gpu/DeviceControl.csxx"),
        ),
        (
            generated.join("DeviceProperties.csxx"),
            include_str!("../runtime/gpu/DeviceProperties.csxx"),
        ),
        (
            generated.join("PrimaryContext.csxx"),
            include_str!("../runtime/gpu/PrimaryContext.csxx"),
        ),
        (
            generated.join("Peers.csxx"),
            include_str!("../runtime/gpu/Peers.csxx"),
        ),
        (generated.join("Bindings.csxx"), bindings.as_str()),
    ];
    for (path, _) in &files {
        ensure!(
            !project.files.contains(path),
            "GPU source path collision at {}",
            path.display()
        );
        project.files.push(path.clone());
        project.own_files.push(path.clone());
    }
    let generated_sources = files
        .iter()
        .map(|(path, source)| (path.as_path(), *source))
        .collect::<Vec<_>>();
    let mut snapshot = Snapshot::load_with_generated(&project, None, &generated_sources)?;
    // Generated bindings already contribute their full source stamps to
    // the snapshot. Also isolate GPU checks from plain host certificates
    // and include the complete device/architecture key and requested types.
    snapshot.id = cache::key(&[
        b"gpu-host-v2",
        snapshot.id.as_bytes(),
        key.as_bytes(),
        sources.stamp.as_bytes(),
        &postcard::to_allocvec(&specialize)?,
    ]);
    let analyze = || specialize::analyze_host(&snapshot, &module.generic);
    if action == Action::Check {
        snapshot.check_using(analyze)?;
        return Ok(ExitCode::SUCCESS);
    }
    ensure!(
        cfg!(any(target_os = "macos", target_os = "linux")),
        "gpu build/run currently supports Linux and macOS hosts"
    );
    let native = !project.native_sources.is_empty();
    let product =
        snapshot.product_using(sema::Mode::Application, release, native, None, analyze)?;
    // A pure ACLNN module calls CANN entirely from the CSharpX host.
    if module
        .tiles
        .values()
        .filter(|plan| plan.uses_aclnn(backend))
        .count()
        < module.entries.len()
    {
        fs::create_dir_all(&obj)?;
        let work = tempfile::tempdir_in(&obj)?;
        let ext = match backend {
            Backend::Cpu => "cpp",
            Backend::Nvidia => "cu",
            Backend::Ascend | Backend::AscendA2 => "asc",
        };
        let device_file = work.path().join(format!("kernels.{ext}"));
        fs::write(&device_file, device)?;
        let staged = work.path().join(&library);
        let bin = root.join("bin").join(tools::profile(release));
        fs::create_dir_all(&bin)?;
        backend.compile(
            &device_file,
            &staged,
            &bin.join(&library),
            &key,
            release,
            CudaLink {
                arch: cuda_arch.as_ref(),
                conditions: module
                    .order
                    .iter()
                    .any(|&id| !module.handles[id].conditions.is_empty()),
            },
        )?;
    }
    let executable = tools::build(
        &project,
        &product.ir,
        tools::BuildOptions {
            release,
            reserve_stdout: true,
            target_cpu: project.target_cpu.clone(),
            ..Default::default()
        },
        product.features,
        product.header.as_deref(),
    )?;
    if action == Action::Build {
        println!("{}", executable.display());
        return Ok(ExitCode::SUCCESS);
    }
    let status = Command::new(executable)
        .args(args)
        .status()
        .context("starting GPU host")?;
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}
