//! Coverage-guided fuzzing driver (`csxx fuzz`) for `[FuzzTarget]` methods.
use crate::{
    ast::{self, Type},
    frontend::{self, Snapshot},
    llvm::FuzzParamKind,
    project::Project,
    sema, tools,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::PathBuf,
    process::{Command, ExitCode},
};

pub struct FuzzOptions {
    pub path: Option<PathBuf>,
    pub target_name: Option<String>,
    pub runs: u64,
    pub max_len: u32,
    pub seed: Option<u64>,
    pub corpus: Option<PathBuf>,
    pub artifacts: Option<PathBuf>,
    pub repro: Option<PathBuf>,
    pub sanitize: Option<String>,
    pub memory_profile: Option<ast::MemoryProfile>,
}

struct DiscoveredFuzzTarget {
    display_name: String,
    resolve_name: String,
    short_name: String,
    loc: ast::Loc,
    param_kind: FuzzParamKind,
}

fn classify_fuzz_param(ty: &Type) -> Option<FuzzParamKind> {
    match ty {
        Type::Struct(s) if s == "System.ReadOnlySpan<byte>" || s == "System.Span<byte>" => {
            Some(FuzzParamKind::SpanByte)
        }
        Type::Generic(g, args)
            if (g == "System.ReadOnlySpan" || g == "System.Span")
                && args.as_slice() == [Type::Byte] =>
        {
            Some(FuzzParamKind::SpanByte)
        }
        Type::Array(elem) if **elem == Type::Byte => Some(FuzzParamKind::ByteArray),
        _ => None,
    }
}

fn discover_targets(files: &[ast::File]) -> Result<Vec<DiscoveredFuzzTarget>> {
    let mut found = Vec::new();
    for cls in files.iter().flat_map(|f| &f.classes) {
        let owner_display = ast::struct_owner(&cls.name).unwrap_or_else(|| cls.name.clone());
        for m in cls.methods.iter().filter(|m| m.is_fuzz_target) {
            ensure!(
                cls.type_params.is_empty() && m.type_params.is_empty(),
                "{}: error CSXX1003: [FuzzTarget] method '{}.{}' cannot be generic",
                m.loc,
                owner_display,
                m.name
            );
            ensure!(
                matches!(m.ret, Type::Void | Type::Int),
                "{}: error CSXX1003: [FuzzTarget] method '{}.{}' must return void or int",
                m.loc,
                owner_display,
                m.name
            );
            let Some(param_kind) = (m.params.len() == 1)
                .then(|| classify_fuzz_param(&m.params[0].1))
                .flatten()
            else {
                bail!(
                    "{}: error CSXX1003: [FuzzTarget] method '{}.{}' must take exactly one ReadOnlySpan<byte>, Span<byte>, or byte[] parameter",
                    m.loc,
                    owner_display,
                    m.name
                );
            };
            found.push(DiscoveredFuzzTarget {
                display_name: format!("{}.{}", owner_display, m.name),
                resolve_name: format!("{}.{}", cls.name, m.name),
                short_name: m.name.clone(),
                loc: m.loc.clone(),
                param_kind,
            });
        }
    }
    ensure!(
        !found.is_empty(),
        "no [FuzzTarget] methods found (annotate a static method with `[FuzzTarget] static void Fuzz(ReadOnlySpan<byte> data)`)"
    );
    Ok(found)
}

pub fn run(opts: FuzzOptions) -> Result<ExitCode> {
    let mut project = Project::load_for_check(opts.path.as_deref())?;
    if let Some(mem) = opts.memory_profile {
        project.memory_profile = mem;
    }
    ensure!(
        project.memory_profile != ast::MemoryProfile::Kernel,
        "`csxx fuzz` runs on the host OS and supports Managed, Hybrid, or Freestanding (--no-gc) profiles"
    );
    let snapshot = Snapshot::load(&project)?;
    let files = snapshot.resolve()?;
    let candidates = discover_targets(&files)?;
    let selected = if let Some(filter) = &opts.target_name {
        let mut matches: Vec<_> = candidates
            .into_iter()
            .filter(|c| c.display_name == *filter || c.short_name == *filter)
            .collect();
        ensure!(!matches.is_empty(), "no [FuzzTarget] matching '{filter}'");
        ensure!(
            matches.len() == 1,
            "ambiguous [FuzzTarget] '{filter}', specify Class.Method"
        );
        matches.remove(0)
    } else {
        ensure!(
            candidates.len() == 1,
            "multiple [FuzzTarget] methods found ({}); select one with --target <NAME>",
            candidates
                .iter()
                .map(|c| c.display_name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        candidates.into_iter().next().unwrap()
    };

    if project.memory_profile.is_no_gc() && selected.param_kind == FuzzParamKind::ByteArray {
        bail!(
            "{}: [FuzzTarget] in Freestanding (--no-gc) mode must take ReadOnlySpan<byte> or Span<byte>",
            selected.loc
        );
    }

    let program =
        crate::check_files_with_profile(files, sema::Mode::Validation, project.memory_profile)?;
    let target_fn_id = program
        .functions
        .iter()
        .enumerate()
        .find_map(|(id, f)| {
            f.source.as_ref().and_then(|(n, l)| {
                (n == &selected.resolve_name
                    && l.file == selected.loc.file
                    && l.line == selected.loc.line)
                    .then_some(id)
            })
        })
        .with_context(|| {
            format!(
                "could not resolve lowered function for {}",
                selected.display_name
            )
        })?;

    let product = frontend::lower_product_for_fuzz(&program, target_fn_id, selected.param_kind)?;
    let sanitizers = tools::parse_sanitizers(opts.sanitize.as_deref())?;
    let mut fuzz_project_name = format!("{}.fuzz", project.name);
    fuzz_project_name.retain(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));

    let exe = tools::build_fuzz(
        &project,
        &fuzz_project_name,
        &product.ir,
        product.features,
        product.header.as_deref(),
        &sanitizers,
    )?;

    let artifacts_dir = opts
        .artifacts
        .unwrap_or_else(|| project.directory.join("obj").join("fuzz").join("artifacts"));
    fs::create_dir_all(&artifacts_dir)
        .with_context(|| format!("creating {}", artifacts_dir.display()))?;
    if let Some(corpus_dir) = &opts.corpus {
        fs::create_dir_all(corpus_dir)
            .with_context(|| format!("creating {}", corpus_dir.display()))?;
    }

    eprintln!(
        "Fuzzing {} ({} runs, max {} bytes)",
        selected.display_name, opts.runs, opts.max_len
    );
    let mut cmd = Command::new(&exe);
    cmd.env("CSXX_FUZZ_RUNS", opts.runs.to_string())
        .env("CSXX_FUZZ_MAX_LEN", opts.max_len.to_string())
        .env("CSXX_FUZZ_ARTIFACTS", &artifacts_dir)
        .env(
            "UBSAN_OPTIONS",
            "abort_on_error=1:halt_on_error=1:print_stacktrace=1",
        )
        .env(
            "ASAN_OPTIONS",
            "abort_on_error=1:halt_on_error=1:detect_leaks=0",
        );
    if let Some(seed) = opts.seed {
        cmd.env("CSXX_FUZZ_SEED", seed.to_string());
    }
    if let Some(corpus_dir) = &opts.corpus {
        cmd.env("CSXX_FUZZ_CORPUS", corpus_dir);
    }
    if let Some(repro_file) = &opts.repro {
        cmd.env("CSXX_FUZZ_REPRO", repro_file);
    }
    let status = cmd
        .status()
        .with_context(|| format!("running fuzz harness {}", exe.display()))?;
    if status.success() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(status.code().unwrap_or(77) as u8))
    }
}
