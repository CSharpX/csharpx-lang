//! Content-addressed snapshots for command-line and editor invocations.
//! Read each source once. Parsing, the graph key and symbol locations must
//! describe the same bytes even if an editor saves mid-build.
use crate::{
    ast, cache, hir, llvm, namespaces, native_abi, parser, project::Project, sema, stdlib, tools,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Instant,
};

pub struct Source<'a> {
    pub path: &'a Path,
    pub text: String,
    own: bool,
    implicit_usings: bool,
    pub owner_id: usize,
    pub defines: Arc<[String]>,
    stamp: Stamp,
}

type Units = Vec<ast::File>;
type Stamp = [u8; 32];

struct Symbols {
    platform: Arc<[String]>,
    projects: HashMap<usize, Arc<[String]>>,
}

fn read<'a>(
    paths: &'a [PathBuf],
    owned: &HashSet<&PathBuf>,
    implicit: &HashSet<PathBuf>,
    owners: &HashMap<PathBuf, usize>,
    configs: &Symbols,
    generated: &[(&Path, &str)],
) -> Result<Vec<Source<'a>>> {
    paths
        .iter()
        .map(|path| {
            // Generated bindings are compiler-owned. Their stable diagnostic
            // paths are cache identities, never files to trust on disk.
            let text = match generated.iter().find(|(p, _)| *p == path) {
                Some((_, text)) => (*text).to_owned(),
                None => fs::read_to_string(path)
                    .with_context(|| format!("reading {}", path.display()))?,
            };
            let owner_id = owners.get(path).copied().unwrap_or(0);
            // Source packages use only the platform symbols. Project-defined
            // constants never flow into an imported compilation unit.
            let defines = configs
                .projects
                .get(&owner_id)
                .unwrap_or(&configs.platform)
                .clone();
            let stamp = if cache::enabled() {
                cache::digest(&[
                    path.as_os_str().as_encoded_bytes(),
                    text.as_bytes(),
                    defines.join(";").as_bytes(),
                ])
            } else {
                [0; 32]
            };
            Ok(Source {
                path,
                text,
                stamp,
                own: owned.contains(path),
                implicit_usings: implicit.contains(path),
                owner_id,
                defines,
            })
        })
        .collect()
}

pub struct Snapshot<'a> {
    pack: String,
    pub sources: Vec<Source<'a>>,
    pub memory_profile: ast::MemoryProfile,
    pub defines: Vec<String>,
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct Product {
    pub ir: String,
    pub features: tools::Runtime,
    pub header: Option<String>,
}

fn miss() -> &'static str {
    if cache::enabled() { "miss" } else { "disabled" }
}

#[allow(dead_code)]
pub fn parse(path: &Path, text: &str, stamp: &[u8; 32]) -> Result<Vec<ast::File>> {
    parse_with_defines(path, text, stamp, &parser::default_defines())
}

pub fn parse_with_defines(
    path: &Path,
    text: &str,
    stamp: &[u8; 32],
    defines: &[String],
) -> Result<Vec<ast::File>> {
    let start = Instant::now();
    let key = cache::key(&[stamp]);
    if let Some(units) = cache::read("syntax", &key) {
        cache::trace_file("hit", path, start);
        return Ok(units);
    }
    // Only cache the unbound tree. Imports, generated declarations and
    // enum constants must be rebound in the context of the current graph.
    let result = parser::parse_uncached_with_defines(path, text, defines);
    if let Ok(units) = &result {
        cache::write("syntax", &key, units);
    }
    cache::trace_file(miss(), path, start);
    result
}

pub(crate) fn optimization(name: &str) -> bool {
    std::env::var_os(name).is_none_or(|value| value != "0")
}

impl<'a> Snapshot<'a> {
    pub fn load(project: &'a Project) -> Result<Self> {
        Self::load_for_target(project, None)
    }

    pub fn load_for_target(
        project: &'a Project,
        target: Option<crate::target::TargetSpec>,
    ) -> Result<Self> {
        Self::load_with_generated(project, target, &[])
    }

    pub fn load_with_generated(
        project: &'a Project,
        target: Option<crate::target::TargetSpec>,
        generated: &[(&Path, &str)],
    ) -> Result<Self> {
        cache::measured("sources", || {
            let effective_target = target.unwrap_or_else(crate::target::TargetSpec::host);
            let platform: Vec<String> = effective_target
                .preproc_symbols(project.memory_profile)
                .into_iter()
                .map(str::to_owned)
                .collect();
            let symbols = |extras: &[String]| {
                let mut defined = platform.clone();
                for extra in extras {
                    if !defined.contains(extra) {
                        defined.push(extra.clone());
                    }
                }
                defined
            };
            let defines = symbols(&project.defines);
            let mut projects = HashMap::from([(0, Arc::from(defines.clone()))]);
            for (owner, options) in &project.reference_options {
                let set = if let Some((target, profile)) = &options.bundle {
                    anyhow::ensure!(
                        target == effective_target.triple
                            && profile == project.memory_profile.as_str(),
                        "error CSXX2012: .csxxlib requires {target}/{profile}, building for {}/{}. Rebuild the library for this target and memory profile.",
                        effective_target.triple,
                        project.memory_profile.as_str()
                    );
                    options.defines.clone()
                } else {
                    symbols(&options.defines)
                };
                projects.insert(*owner, Arc::from(set));
            }
            let configs = Symbols {
                platform: platform.into(),
                projects,
            };
            let defines_blob = defines.join(";");
            let owned: HashSet<_> = project.own_files.iter().collect();
            let implicit = &project.implicit_usings_files;
            let owners = &project.file_owners;
            let paths = &project.files;
            let sources = if paths.len() < 128 {
                read(paths, &owned, implicit, owners, &configs, generated)?
            } else {
                // Bound parallel I/O. Join in discovery order so scheduling
                // never determines source positions or diagnostic priority.
                thread::scope(|scope| -> Result<Vec<_>> {
                    let workers: Vec<_> = paths
                        .chunks(paths.len().div_ceil(4))
                        .map(|part| {
                            scope
                                .spawn(|| read(part, &owned, implicit, owners, &configs, generated))
                        })
                        .collect();
                    let mut sources = Vec::with_capacity(paths.len());
                    for worker in workers {
                        sources.extend(worker.join().unwrap()?);
                    }
                    Ok(sources)
                })?
            };
            let mut graph = Vec::with_capacity(42 * sources.len());
            for source in &sources {
                graph.push(u8::from(source.own));
                graph.push(u8::from(source.implicit_usings));
                graph.extend_from_slice(&(source.owner_id as u64).to_le_bytes());
                graph.extend_from_slice(&source.stamp);
            }
            let options = [
                u8::from(project.is_library),
                project.memory_profile as u8,
                u8::from(optimization("CSXX_LINQ_FUSION")),
                u8::from(optimization("CSXX_SPLIT_VIEWS")),
                u8::from(optimization("CSXX_ARRAY_BOUNDS")),
                u8::from(optimization("CSXX_INLINE")),
            ];
            let id = cache::key(&[&graph, &options, defines_blob.as_bytes()]);
            let pack = cache::key(&[
                project.directory.as_os_str().as_encoded_bytes(),
                project.name.as_bytes(),
                defines_blob.as_bytes(),
            ]);
            Ok(Self {
                sources,
                memory_profile: project.memory_profile,
                defines,
                id,
                pack,
            })
        })
    }

    // Amortize filesystem work for larger projects. The pack is just
    // a lookup table. Each tree still needs an exact path+content match.
    pub fn trees(&self) -> Vec<Result<Units>> {
        if self.sources.len() < 8 || !cache::enabled() {
            return self
                .sources
                .iter()
                .map(|s| parse_with_defines(s.path, &s.text, &s.stamp, &s.defines))
                .collect();
        }
        let mut old: HashMap<_, _> = cache::measured("unpack", || {
            cache::read::<Vec<(Stamp, Units)>>("trees", &self.pack)
                .unwrap_or_default()
                .into_iter()
                .collect()
        });
        let mut changed = old.len() != self.sources.len();
        let trees: Vec<_> = self
            .sources
            .iter()
            .map(|source| {
                let start = Instant::now();
                if let Some(units) = old.remove(&source.stamp) {
                    cache::trace_file("hit", source.path, start);
                    return Ok(units);
                }
                changed = true;
                let result =
                    parser::parse_uncached_with_defines(source.path, &source.text, &source.defines);
                cache::trace_file("miss", source.path, start);
                result
            })
            .collect();
        if changed {
            let entries: Vec<_> = self
                .sources
                .iter()
                .zip(&trees)
                .filter_map(|(s, t)| Some((s.stamp, t.as_ref().ok()?)))
                .collect();
            cache::measured("pack", || cache::write("trees", &self.pack, &entries));
        }
        trees
    }

    pub fn resolve(&self) -> Result<Vec<ast::File>> {
        let mut parsed = Vec::with_capacity(self.sources.len());
        let mut globals_by_owner: HashMap<usize, Vec<ast::Import>> = HashMap::new();
        let mut aliases_by_owner: HashMap<usize, Vec<ast::UsingAlias>> = HashMap::new();
        for (source, units) in self.sources.iter().zip(self.trees()) {
            let units = units?;
            for file in &units {
                if !source.own
                    && (!file.top_level.is_empty()
                        || file.classes.iter().any(|c| {
                            c.type_params.is_empty()
                                && c.methods.iter().any(ast::Method::entry_point)
                        }))
                {
                    anyhow::bail!(
                        "{}: error CSXX2012: referenced libraries cannot define an entry point",
                        file.loc
                    );
                }
                for alias in file.aliases.iter().filter(|a| a.global) {
                    let entry = aliases_by_owner.entry(source.owner_id).or_default();
                    // A namespace scope inherits its compilation-unit aliases.
                    // Repeated declarations at different locations must be diagnosed.
                    if !entry.iter().any(|a| {
                        a.loc.file == alias.loc.file
                            && a.loc.line == alias.loc.line
                            && a.loc.column == alias.loc.column
                    }) {
                        entry.push(alias.clone());
                    }
                }
                for import in file.imports.iter().filter(|i| i.global) {
                    let entry = globals_by_owner.entry(source.owner_id).or_default();
                    if !entry.iter().any(|existing| {
                        existing.path == import.path && existing.is_static == import.is_static
                    }) {
                        entry.push(import.clone());
                    }
                }
            }
            parsed.push((source, units));
        }
        let mut files = Vec::new();
        for (source, units) in parsed {
            let shared_globals = globals_by_owner.get(&source.owner_id);
            for mut file in units {
                if let Some(aliases) = aliases_by_owner.get(&source.owner_id) {
                    file.aliases.retain(|a| !a.global);
                    file.aliases.extend(aliases.iter().cloned());
                }
                if let Some(globals) = shared_globals {
                    for g in globals {
                        if !file.imports.iter().any(|i| {
                            i.scope.is_empty() && i.path == g.path && i.is_static == g.is_static
                        }) {
                            file.imports.push(ast::Import {
                                loc: g.loc.clone(),
                                scope: String::new(),
                                path: g.path.clone(),
                                is_static: g.is_static,
                                global: true,
                                implicit: false,
                            });
                        }
                    }
                }
                if source.implicit_usings {
                    for &ns in crate::project::IMPLICIT_USINGS {
                        if !file
                            .imports
                            .iter()
                            .any(|i| i.scope.is_empty() && !i.is_static && i.path == ns)
                        {
                            file.imports.push(ast::Import {
                                loc: file.loc.clone(),
                                scope: String::new(),
                                path: ns.to_owned(),
                                is_static: false,
                                global: true,
                                implicit: true,
                            });
                        }
                    }
                }
                file.using_system = file.imports.iter().any(|i| i.path == "System");
                file.using_io = file.imports.iter().any(|i| i.path == "System.IO");
                files.push(file);
            }
        }
        cache::measured("resolve", || namespaces::resolve(&mut files))?;
        Ok(files)
    }

    pub fn analyze(&self, mode: sema::Mode) -> Result<hir::Program> {
        crate::check_files_with_profile(self.resolve()?, mode, self.memory_profile)
    }

    pub fn check(&self, library: bool) -> Result<()> {
        self.check_using(|| {
            self.analyze(if library {
                sema::Mode::Library
            } else {
                sema::Mode::Application
            })
        })
    }

    pub(crate) fn check_using(&self, analyze: impl FnOnce() -> Result<hir::Program>) -> Result<()> {
        let start = Instant::now();
        if cache::get("checked", &self.id).as_deref() == Some(b"ok") {
            cache::trace("frontend", "hit", start);
            return Ok(());
        }
        cache::trace("frontend", miss(), start);
        analyze()?;
        cache::put("checked", &self.id, b"ok");
        Ok(())
    }

    #[allow(dead_code)]
    pub fn product(&self, mode: sema::Mode, release: bool, native: bool) -> Result<Product> {
        self.product_for_target(mode, release, native, None)
    }

    pub fn product_for_target(
        &self,
        mode: sema::Mode,
        release: bool,
        native: bool,
        target: Option<crate::target::TargetSpec>,
    ) -> Result<Product> {
        self.product_using(mode, release, native, target, || self.analyze(mode))
    }

    pub(crate) fn product_using(
        &self,
        mode: sema::Mode,
        release: bool,
        native: bool,
        target: Option<crate::target::TargetSpec>,
        analyze: impl FnOnce() -> Result<hir::Program>,
    ) -> Result<Product> {
        let start = Instant::now();
        let tests = matches!(mode, sema::Mode::Tests(_));
        let options = [tests, release, native].map(u8::from);
        let triple = target.map_or("", |t| t.triple);
        let key = cache::key(&[self.id.as_bytes(), &options, triple.as_bytes()]);
        if let Some(product) = cache::read("frontend", &key) {
            cache::trace("frontend", "hit", start);
            return Ok(product);
        }
        cache::trace("frontend", miss(), start);
        let program = analyze()?;
        let product = lower_product_for_target(&program, release, native, target)?;
        cache::write("frontend", &key, &product);
        if !tests {
            cache::put("checked", &self.id, b"ok");
        }
        Ok(product)
    }
}

#[allow(dead_code)]
pub fn lower_product(program: &hir::Program, release: bool, native: bool) -> Result<Product> {
    lower_product_for_target(program, release, native, None)
}

fn program_uses_os_sys(program: &hir::Program) -> bool {
    fn expr_uses(e: &hir::Expr) -> bool {
        use hir::{Builtin as B, ExprKind as E};
        match &e.kind {
            E::Builtin(
                B::SocketCreate
                | B::SocketErrorText
                | B::SocketBindIp
                | B::SocketBindUnix
                | B::SocketListen
                | B::SocketConnectIp
                | B::SocketConnectUnix
                | B::SocketAccept
                | B::SocketSendArr
                | B::SocketRecvArr
                | B::SocketSendSpan
                | B::SocketRecvSpan
                | B::SocketSendPtr
                | B::SocketRecvPtr
                | B::SocketSendToArr
                | B::SocketRecvFromArr
                | B::SocketSetOpt
                | B::SocketInfo
                | B::SocketAddr
                | B::SocketShutdown
                | B::SocketClose
                | B::PipeCreateServer
                | B::PipeWaitConnection
                | B::PipeDisconnect
                | B::PipeCreateClient
                | B::PipeConnectClient
                | B::PipeIsConnected
                | B::PipeRead
                | B::PipeWrite
                | B::PipeFlush
                | B::PipeClose
                | B::ProcStart
                | B::ProcWriteStdin
                | B::ProcCloseStdin
                | B::ProcReadArr
                | B::ProcReadLine
                | B::ProcReadToEnd
                | B::ProcWait
                | B::ProcKill
                | B::ProcKillPid
                | B::ProcClose
                | B::MmfCreateFromFile
                | B::MmfCreateNamed
                | B::MmfMapView
                | B::MmfViewPtr
                | B::MmfViewFlush
                | B::MmfViewClose
                | B::MmfClose
                | B::FsStat
                | B::FsChmod
                | B::FsSymLink
                | B::FsReadLink
                | B::FsHardLink
                | B::RegOpen
                | B::RegQuery
                | B::RegQueryBytes
                | B::RegSet
                | B::RegDeleteValue
                | B::RegDeleteTree
                | B::RegEnumNames
                | B::RegClose,
                _,
            ) => true,
            E::Builtin(_, args) | E::Call(_, args) => args.iter().any(expr_uses),
            E::InstanceCall(_, recv, args) => expr_uses(recv) || args.iter().any(expr_uses),
            E::NewObject { args, fields, .. } => {
                args.iter().any(expr_uses) || fields.iter().any(|(_, v)| expr_uses(v))
            }
            E::CollectionInit(recv, entries) => {
                expr_uses(recv) || entries.iter().any(|(_, xs)| xs.iter().any(expr_uses))
            }
            E::Array(len, items) => expr_uses(len) || items.iter().any(expr_uses),
            E::Matrix(r, c, items) => expr_uses(r) || expr_uses(c) || items.iter().any(expr_uses),
            E::RecordCopy(base, updates) => {
                expr_uses(base) || updates.iter().any(|(_, v)| expr_uses(v))
            }
            E::Borrow(x)
            | E::Deref(x)
            | E::Widen(x)
            | E::Unary(_, x)
            | E::Length(x)
            | E::Field(x, _)
            | E::ObjectField(x, _)
            | E::AsInterface(x)
            | E::IsInstance(x, _) => expr_uses(x),
            E::Binary(_, a, b)
            | E::Sequence(a, b)
            | E::Index(a, b)
            | E::Assign {
                target: a,
                value: b,
                ..
            } => expr_uses(a) || expr_uses(b),
            E::Cell(a, b, c) => expr_uses(a) || expr_uses(b) || expr_uses(c),
            E::Choice(a, b, c) => {
                expr_uses(a) || expr_uses(b) || c.as_deref().is_some_and(expr_uses)
            }
            E::Struct(base, fields) => {
                base.as_deref().is_some_and(expr_uses) || fields.iter().any(|(_, v)| expr_uses(v))
            }
            E::Item {
                receiver, index, ..
            } => expr_uses(receiver) || expr_uses(index),
            _ => false,
        }
    }
    fn stmt_uses(s: &hir::Stmt) -> bool {
        use hir::Stmt as S;
        match s {
            S::Located(_, inner) => stmt_uses(inner),
            S::Block(items) => items.iter().any(stmt_uses),
            S::Expr(e) | S::Return(Some(e)) | S::Throw(e) => expr_uses(e),
            S::If(c, y, n) => expr_uses(c) || stmt_uses(y) || n.as_deref().is_some_and(stmt_uses),
            S::While(c, b) | S::Do(c, b) => expr_uses(c) || stmt_uses(b),
            S::For(i, c, st, b) => {
                i.as_deref().is_some_and(stmt_uses)
                    || c.as_ref().is_some_and(expr_uses)
                    || st.as_ref().is_some_and(expr_uses)
                    || stmt_uses(b)
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                stmt_uses(body)
                    || catches.iter().any(|c| stmt_uses(&c.body))
                    || finally.as_deref().is_some_and(stmt_uses)
            }
            S::TypeSwitch { receiver, cases } => {
                expr_uses(receiver) || cases.iter().any(|(_, b)| stmt_uses(b))
            }
            _ => false,
        }
    }
    program.functions.iter().any(|f| stmt_uses(&f.body))
}

pub fn lower_product_for_target(
    program: &hir::Program,
    release: bool,
    native: bool,
    target: Option<crate::target::TargetSpec>,
) -> Result<Product> {
    let used = |name: &str| program.structs.iter().any(|s| s.name == name);
    let os_sys = used(stdlib::SOCKET)
        || used(stdlib::NAMED_PIPE_SERVER)
        || used(stdlib::NAMED_PIPE_CLIENT)
        || program_uses_os_sys(program);
    let features = tools::Runtime {
        memory_profile: program.memory_profile,
        sqlite: used(stdlib::SQLITE_HANDLE),
        postgres: used(stdlib::POSTGRES_HANDLE),
        streams: used(stdlib::STREAM_HANDLE),
        listener: used(stdlib::LISTENER),
        http: used(stdlib::HTTP_CLIENT),
        json: used(stdlib::JSON_ELEMENT),
        tasks: program.tasks,
        queue: program.structs.iter().any(|s| stdlib::is_queue(&s.name)),
        channels: program.structs.iter().any(|s| stdlib::is_channel(&s.name)),
        ffi: used(stdlib::INT_PTR)
            || used(stdlib::UINT_PTR)
            || program.functions.iter().any(|f| f.ffi.is_some()),
        os_sys,
        fuzz: false,
    };
    if let Some(spec) = target
        && spec.is_wasm()
        && (features.sqlite
            || features.postgres
            || features.streams
            || features.listener
            || features.http
            || features.tasks
            || features.queue
            || features.channels
            || features.os_sys)
    {
        anyhow::bail!(
            "error CSXX4010: WebAssembly target '{}' does not support OS socket, thread pool, or database runtimes",
            spec.triple
        );
    }
    let ir = cache::measured("ir", || llvm::emit_for_target(program, !release, target));
    let header = native.then(|| native_abi::header(program)).transpose()?;
    let product = Product {
        ir,
        features,
        header,
    };
    Ok(product)
}

pub fn lower_product_for_fuzz(
    program: &hir::Program,
    target_fn_id: usize,
    param_kind: llvm::FuzzParamKind,
) -> Result<Product> {
    let used = |name: &str| program.structs.iter().any(|s| s.name == name);
    let os_sys = used(stdlib::SOCKET)
        || used(stdlib::NAMED_PIPE_SERVER)
        || used(stdlib::NAMED_PIPE_CLIENT)
        || program_uses_os_sys(program);
    let features = tools::Runtime {
        memory_profile: program.memory_profile,
        sqlite: used(stdlib::SQLITE_HANDLE),
        postgres: used(stdlib::POSTGRES_HANDLE),
        streams: used(stdlib::STREAM_HANDLE),
        listener: used(stdlib::LISTENER),
        http: used(stdlib::HTTP_CLIENT),
        json: used(stdlib::JSON_ELEMENT),
        tasks: program.tasks,
        queue: program.structs.iter().any(|s| stdlib::is_queue(&s.name)),
        channels: program.structs.iter().any(|s| stdlib::is_channel(&s.name)),
        ffi: used(stdlib::INT_PTR)
            || used(stdlib::UINT_PTR)
            || program.functions.iter().any(|f| f.ffi.is_some()),
        os_sys,
        fuzz: true,
    };
    let ir = llvm::emit_fuzz_for_target(program, target_fn_id, param_kind, None);
    let header = native_abi::header(program).ok();
    Ok(Product {
        ir,
        features,
        header,
    })
}

pub fn optimize(program: &mut hir::Program) {
    if optimization("CSXX_SPLIT_VIEWS") {
        crate::split_views::optimize(program);
    }
    if optimization("CSXX_LINQ_FUSION") {
        sema::linq::optimize(program);
    }
    if optimization("CSXX_ARRAY_BOUNDS") {
        // Run last. Any rewrite of the body would invalidate the slot facts.
        let inline_helpers: HashSet<_> = program
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                (hir::bounds::slice_helper(f) || hir::bounds::utf8_helper(f)).then_some(i)
            })
            .collect();
        program.array_bounds = program
            .functions
            .iter_mut()
            .map(|f| hir::bounds::analyze(f, &inline_helpers))
            .collect();
    }
}
