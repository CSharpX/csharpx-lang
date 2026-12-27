use crate::ast::MemoryProfile;
use crate::packages::{DeclaredPackage, Dependency, PackageMode};
use anyhow::{Context, Result, bail, ensure};
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const SDK: &str = "CSharpX.Sdk";
pub const PROGRAM: &str = "Console.WriteLine(\"Hello, World!\");\n";
pub const IMPLICIT_USINGS: &[&str] = &[
    "System",
    "System.Collections.Generic",
    "System.IO",
    "System.Linq",
    "System.Net.Http",
    "System.Threading",
    "System.Threading.Tasks",
];

#[derive(Clone, Copy)]
pub struct NewOptions<'a> {
    pub directory: &'a Path,
    pub name: Option<&'a str>,
    pub library: bool,
    pub use_program_main: bool,
}

#[derive(Debug)]
pub struct Project {
    pub name: String,
    pub directory: PathBuf,
    pub is_library: bool,
    pub memory_profile: MemoryProfile,
    pub has_references: bool,
    pub packages: Vec<Dependency>,
    /// Sources of the requested project only, for edits such as formatting.
    pub own_files: Vec<PathBuf>,
    /// All CSharpX sources in the dependency graph, including own_files.
    pub files: Vec<PathBuf>,
    /// Source files belonging to projects that enabled `<ImplicitUsings>`.
    pub implicit_usings_files: HashSet<PathBuf>,
    /// Compilation-unit owner ID per source file (for scoping `global using`).
    pub file_owners: HashMap<PathBuf, usize>,
    /// Referenced projects own their symbols. Bundles also pin the compilation target.
    pub reference_options: HashMap<usize, ReferenceOptions>,
    /// Explicitly requested C sources from the same graph.
    pub native_sources: Vec<PathBuf>,
    /// Project-level `<DefineConstants>` preprocessor symbols.
    pub defines: Vec<String>,
    /// Optional custom linker script (`<LinkerScript>`) for bare-metal builds.
    pub linker_script: Option<PathBuf>,
    /// Optional CPU tuning (`<TargetCpu>`, e.g. `native`, `x86-64-v3`, `apple-m1`).
    pub target_cpu: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReferenceOptions {
    pub defines: Vec<String>,
    pub bundle: Option<(String, String)>,
}

#[derive(Debug)]
struct Manifest {
    name: String,
    is_library: bool,
    memory_profile: MemoryProfile,
    implicit_usings: bool,
    defines: Vec<String>,
    linker_script: Option<PathBuf>,
    target_cpu: Option<String>,
    source_generators: Vec<PathBuf>,
    registry: Option<String>,
    items: Vec<Item>,
}

#[derive(Debug)]
enum Item {
    Local { at: String, include: PathBuf },
    Package { at: String, dependency: Dependency },
}

struct Frame {
    project: PathBuf,
    items: std::vec::IntoIter<Item>,
    references: HashSet<PathBuf>,
}

impl Frame {
    fn new(project: PathBuf, items: Vec<Item>) -> Self {
        Self {
            project,
            items: items.into_iter(),
            references: HashSet::new(),
        }
    }
}

impl Project {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        crate::cache::measured("discovery", || {
            Self::open(path, Some("Exe"), PackageMode::Load)
        })
    }

    pub fn load_for_check(path: Option<&Path>) -> Result<Self> {
        crate::cache::measured("discovery", || Self::open(path, None, PackageMode::Load))
    }

    /// Locate a project's display name and root directory for `csxx clean` without
    /// requiring intact restored packages in `obj/packages` or valid `.csxx` syntax.
    pub fn locate_for_clean(path: Option<&Path>) -> Result<(String, PathBuf)> {
        let input = Self::input(path)?;
        let directory = input
            .parent()
            .context("missing project directory")?
            .to_owned();
        let name = match input.extension().and_then(|ext| ext.to_str()) {
            Some("csxx") => default_name(&input)?,
            Some("csxxproj") => fs::read_to_string(&input)
                .ok()
                .and_then(|xml| parse_project(&input, &xml, None).ok().map(|m| m.name))
                .unwrap_or_else(|| default_name(&input).unwrap_or_else(|_| "project".into())),
            _ => bail!("{}: expected a .csxx or .csxxproj file", input.display()),
        };
        Ok((name, directory))
    }

    fn input(path: Option<&Path>) -> Result<PathBuf> {
        let path = std::path::absolute(path.unwrap_or(Path::new(".")))?;
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("cannot inspect {}", path.display()))?;
        if meta.is_dir() {
            let projects = find_files(&path, "csxxproj", false)?;
            match projects.as_slice() {
                [] => bail!("no .csxxproj found in {}", path.display()),
                [project] => Ok(project.clone()),
                _ => bail!(
                    "multiple projects in {}, specify a .csxxproj file",
                    path.display()
                ),
            }
        } else {
            ensure!(meta.is_file(), "{} is not a regular file", path.display());
            Ok(path)
        }
    }

    #[allow(dead_code)]
    pub fn restore(path: Option<&Path>) -> Result<Self> {
        Self::restore_with_options(path, false, None)
    }

    pub fn restore_with_options(
        path: Option<&Path>,
        locked: bool,
        registry: Option<&str>,
    ) -> Result<Self> {
        Self::open(path, None, PackageMode::Restore { locked, registry })
    }

    fn open(path: Option<&Path>, expected: Option<&str>, mode: PackageMode<'_>) -> Result<Self> {
        let input = Self::input(path)?;
        let manifest = match input.extension().and_then(|ext| ext.to_str()) {
            Some("csxx") => Manifest {
                name: default_name(&input)?,
                is_library: false,
                memory_profile: MemoryProfile::Managed,
                implicit_usings: false,
                defines: vec![],
                linker_script: None,
                target_cpu: None,
                source_generators: vec![],
                registry: None,
                items: vec![],
            },
            Some("csxxproj") => read_manifest(&input, expected)?,
            _ => bail!("{}: expected a .csxx or .csxxproj file", input.display()),
        };
        Self::load_sources(&input, manifest, mode)
    }

    fn load_sources(input: &Path, manifest: Manifest, mode: PackageMode<'_>) -> Result<Self> {
        let directory = input
            .parent()
            .context("missing project directory")?
            .to_owned();
        let is_script = input.extension().is_some_and(|ext| ext == "csxx");
        let mut own_files = if is_script {
            vec![input.to_owned()]
        } else {
            source_files(input)?
        };
        if !manifest.source_generators.is_empty() {
            let excluded: HashSet<PathBuf> = manifest
                .source_generators
                .iter()
                .filter_map(|rel| directory.join(rel).canonicalize().ok())
                .collect();
            own_files.retain(|f| {
                f.canonicalize()
                    .ok()
                    .is_none_or(|canon| !excluded.contains(&canon))
            });
            if !matches!(mode, PackageMode::Restore { .. }) {
                let generated = crate::cache::measured("generators", || {
                    crate::generators::run_project_generators(
                        &directory,
                        &manifest.source_generators,
                        &own_files,
                    )
                })?;
                own_files.extend(generated);
                own_files.sort_unstable();
            }
        }
        let has_references = manifest
            .items
            .iter()
            .any(|item| matches!(item, Item::Local { .. }));
        let packages: Vec<Dependency> = manifest
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Package { dependency, .. } => Some(dependency.clone()),
                Item::Local { .. } => None,
            })
            .collect();

        let mut local_files = own_files.clone();
        let mut implicit_usings_files = HashSet::new();
        let mut file_owners = HashMap::new();
        for file in &own_files {
            file_owners.insert(file.clone(), 0);
            if manifest.implicit_usings {
                implicit_usings_files.insert(file.clone());
            }
        }
        let mut native_sources = Vec::new();
        let mut declared_packages = Vec::new();
        let mut reference_options = HashMap::new();

        if !manifest.items.is_empty() {
            let (extra_files, extra_implicit, extra_owners, extra_native, pkgs) =
                collect_graph(input, &directory, manifest.items, &mut reference_options)?;
            local_files.extend(extra_files);
            implicit_usings_files.extend(extra_implicit);
            file_owners.extend(extra_owners);
            native_sources = extra_native;
            declared_packages = pkgs;
        }

        local_files.sort_unstable();
        native_sources.sort_unstable();

        let files = if is_script {
            if let PackageMode::Restore { locked: true, .. } = mode {
                bail!("--locked requires a .csxxproj project");
            }
            local_files
        } else {
            let packages = crate::packages::resolve_project_packages(
                &directory,
                manifest.registry.as_deref(),
                &declared_packages,
                mode,
            )?;
            let next_owner = file_owners.values().copied().max().unwrap_or(0) + 1;
            // A package remains one compilation unit even when its sources
            // occupy several subdirectories or use an alternate cache root.
            let mut package_files = Vec::new();
            for (offset, group) in packages.into_iter().enumerate() {
                for file in group {
                    file_owners.insert(file.clone(), next_owner + offset);
                    package_files.push(file);
                }
            }
            if package_files.is_empty() {
                local_files
            } else {
                package_files.extend(local_files);
                package_files
            }
        };

        let linker_script = manifest.linker_script.map(|rel| directory.join(rel));

        Ok(Self {
            name: manifest.name,
            is_library: manifest.is_library,
            memory_profile: manifest.memory_profile,
            has_references,
            packages,
            directory,
            files,
            own_files,
            implicit_usings_files,
            file_owners,
            reference_options,
            native_sources,
            defines: manifest.defines,
            linker_script,
            target_cpu: manifest.target_cpu,
        })
    }

    pub fn add_reference(path: Option<&Path>, reference: &Path) -> Result<()> {
        let input = Self::input(path)?;
        for file in [input.as_path(), reference] {
            ensure!(
                file.extension().is_some_and(|ext| ext == "csxxproj")
                    && fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file()),
                "expected an existing .csxxproj file, got '{}'",
                file.display()
            );
        }
        let directory = input.parent().context("missing project directory")?;
        let include = relative_include(&directory.canonicalize()?, &reference.canonicalize()?)?;
        Self::edit(&input, |xml| insert_reference(xml, &include))
    }

    #[allow(dead_code)]
    pub fn add_package(path: Option<&Path>, source: &str, sha256: Option<&str>) -> Result<()> {
        Self::add_package_with_options(path, source, sha256, None, None)
    }

    pub fn add_package_with_options(
        path: Option<&Path>,
        reference: &str,
        sha256: Option<&str>,
        version: Option<&str>,
        registry: Option<&str>,
    ) -> Result<()> {
        let input = Self::input(path)?;
        ensure!(
            input.extension().is_some_and(|ext| ext == "csxxproj")
                && fs::symlink_metadata(&input)?.is_file(),
            "expected a regular .csxxproj file"
        );
        let directory = input.parent().context("missing project directory")?;
        let original = fs::read_to_string(&input)
            .with_context(|| format!("cannot read {}", input.display()))?;
        let current = parse_project(&input, &original, None)?;
        let (dependency, prefetched) = crate::packages::prepare_new_dependency(
            directory,
            current.registry.as_deref(),
            reference,
            sha256,
            version,
            registry,
        )?;
        let updated = insert_item(&original, &dependency.item())
            .with_context(|| format!("cannot update {}", input.display()))?;
        let proposed = parse_project(&input, &updated, None)?;
        let (_, _, _, _, declared) =
            collect_graph(&input, directory, proposed.items, &mut HashMap::new())?;
        let prepared = crate::packages::finish_prepare_add(
            directory,
            proposed.registry.as_deref(),
            registry,
            &declared,
            prefetched,
        )?;
        prepared.commit_cache(directory)?;

        let mut temp = NamedTempFile::new_in(directory)?;
        temp.write_all(updated.as_bytes())?;
        temp.as_file()
            .set_permissions(fs::metadata(&input)?.permissions())?;
        ensure!(
            fs::read_to_string(&input)? == original,
            "{} changed while adding the reference",
            input.display()
        );
        temp.persist(&input)?;
        if let Some(lockfile) = &prepared.lockfile {
            lockfile.write(directory)?;
        }
        Self::load_sources(
            &input,
            parse_project(&input, &updated, None)?,
            PackageMode::Load,
        )?;
        Ok(())
    }

    fn edit(input: &Path, change: impl FnOnce(&str) -> Result<String>) -> Result<()> {
        let directory = input.parent().context("missing project directory")?;
        let original = fs::read_to_string(input)
            .with_context(|| format!("cannot read {}", input.display()))?;
        let updated =
            change(&original).with_context(|| format!("cannot update {}", input.display()))?;
        // Validate the proposed graph without fetching any unrelated dependencies.
        Self::load_sources(
            input,
            parse_project(input, &updated, None)?,
            PackageMode::Load,
        )?;
        let mut temp = NamedTempFile::new_in(directory)?;
        temp.write_all(updated.as_bytes())?;
        temp.as_file()
            .set_permissions(fs::metadata(input)?.permissions())?;
        ensure!(
            fs::read_to_string(input)? == original,
            "{} changed while adding the reference",
            input.display()
        );
        temp.persist(input)?;
        Ok(())
    }

    #[cfg(test)]
    pub fn create(path: &Path) -> Result<()> {
        Self::create_with_options(NewOptions {
            directory: path,
            name: None,
            library: false,
            use_program_main: false,
        })?;
        Ok(())
    }

    #[cfg(test)]
    pub fn create_library(path: &Path) -> Result<()> {
        Self::create_with_options(NewOptions {
            directory: path,
            name: None,
            library: true,
            use_program_main: false,
        })?;
        Ok(())
    }

    pub fn create_with_options(options: NewOptions<'_>) -> Result<PathBuf> {
        ensure!(
            !(options.library && options.use_program_main),
            "--use-program-main is only valid for the 'console' template"
        );
        let directory = std::path::absolute(options.directory)?;
        let inferred = directory
            .file_name()
            .and_then(|s| s.to_str())
            .with_context(|| format!("invalid project directory {}", directory.display()))?;
        let name = options.name.unwrap_or(inferred);
        ensure!(safe_name(name), "invalid project name '{name}'");
        ensure!(
            !directory.is_symlink(),
            "{} is a symlink",
            directory.display()
        );
        fs::create_dir_all(&directory)
            .with_context(|| format!("cannot create {}", directory.display()))?;
        ensure!(
            find_files(&directory, "csxxproj", false)?.is_empty(),
            "{} already contains a .csxxproj file",
            directory.display()
        );

        let project = directory.join(format!("{name}.csxxproj"));
        let (output, program, source) = if options.library {
            (
                "Library",
                directory.join("Library.csxx"),
                library_source(name),
            )
        } else if options.use_program_main {
            (
                "Exe",
                directory.join("Program.csxx"),
                program_main_source(name),
            )
        } else {
            ("Exe", directory.join("Program.csxx"), PROGRAM.to_owned())
        };
        let xml = format!(
            r#"<Project Sdk="{SDK}">
  <PropertyGroup>
    <OutputType>{output}</OutputType>
    <LangVersion>14.0</LangVersion>
    <ImplicitUsings>enable</ImplicitUsings>
    <Nullable>enable</Nullable>
    <AssemblyName>{name}</AssemblyName>
  </PropertyGroup>
</Project>
"#
        );
        // Use exclusive creation even after discovery: a file may appear in between.
        write_new(&project, &xml)?;
        if let Err(error) = write_new(&program, &source) {
            let _ = fs::remove_file(&project);
            return Err(error);
        }
        Ok(project)
    }

    pub fn watched_files(path: Option<&Path>) -> Vec<PathBuf> {
        let Ok(input) = Self::input(path) else {
            return vec![];
        };
        let mut tracked = vec![input.clone()];
        if input.extension().is_some_and(|e| e == "csxxproj")
            && let Some(dir) = input.parent()
        {
            let lock = dir.join("csxx.lock");
            if lock.is_file() {
                tracked.push(lock);
            }
            if let Ok(files) = find_files(dir, "csxx", true) {
                tracked.extend(files);
            }
            if let Ok(c_files) = find_files(dir, "c", true) {
                tracked.extend(c_files);
            }
        }
        if let Ok(project) = Self::load_for_check(path) {
            for file in project.files.into_iter().chain(project.native_sources) {
                tracked.push(file);
            }
        }
        tracked.sort_unstable();
        tracked.dedup();
        tracked
    }
}

// Traverse manifests in declaration order. A shared dependency in a diamond
// is loaded once, but a reference back into the active path is a cycle.
type CollectedGraph = (
    Vec<PathBuf>,
    HashSet<PathBuf>,
    HashMap<PathBuf, usize>,
    Vec<PathBuf>,
    Vec<DeclaredPackage>,
);

fn collect_graph(
    root: &Path,
    root_dir: &Path,
    items: Vec<Item>,
    options: &mut HashMap<usize, ReferenceOptions>,
) -> Result<CollectedGraph> {
    let root = root.canonicalize()?;
    let mut loaded = HashSet::from([root.clone()]);
    let mut source_roots = HashSet::from([root_dir.canonicalize()?]);
    let mut native_seen = HashSet::new();
    let mut extra_files = Vec::new();
    let mut extra_implicit = HashSet::new();
    let mut extra_owners = HashMap::new();
    let mut next_owner = 1usize;
    let mut native_sources = Vec::new();
    let mut declared_packages = Vec::new();
    let mut stack = vec![Frame::new(root, items)];

    while let Some(frame) = stack.last_mut() {
        let (at, include) = match frame.items.next() {
            Some(Item::Local { at, include }) => (at, include),
            Some(Item::Package { at, dependency }) => {
                // Local references are absolute. Package keys are single components.
                let key = dependency.name.to_ascii_lowercase();
                ensure!(
                    frame.references.insert(PathBuf::from(&key)),
                    "{at}: duplicate package '{}'",
                    dependency.name
                );
                declared_packages.push(DeclaredPackage {
                    at,
                    declaring_dir: frame.project.parent().unwrap().to_owned(),
                    dependency,
                });
                continue;
            }
            None => {
                stack.pop();
                continue;
            }
        };
        let path = frame.project.parent().unwrap().join(&include);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("{at}: cannot inspect '{}'", include.display()))?;
        ensure!(
            metadata.is_file(),
            "{at}: expected a regular file for '{}'",
            include.display()
        );
        let path = path
            .canonicalize()
            .with_context(|| format!("{at}: cannot resolve '{}'", include.display()))?;
        if include.extension().is_some_and(|ext| ext == "c") {
            ensure!(
                native_seen.insert(path.clone()),
                "{at}: duplicate NativeCompile '{}'",
                include.display()
            );
            native_sources.push(path);
            continue;
        }
        if include.extension().is_some_and(|ext| ext == "csxxlib") {
            ensure!(
                frame.references.insert(path.clone()),
                "{at}: duplicate CsxxLibReference '{}'",
                include.display()
            );
            if loaded.insert(path.clone()) {
                let unpacked =
                    crate::csxxlib::unpack_sources(&path, &root_dir.join("obj").join("csxxlib"))
                        .with_context(|| {
                            format!("{at}: invalid CsxxLibReference '{}'", include.display())
                        })?;
                let mut remap = HashMap::new();
                for source in unpacked.sources {
                    let owner_id = *remap.entry(source.owner).or_insert_with(|| {
                        let id = next_owner;
                        next_owner += 1;
                        id
                    });
                    let config = ReferenceOptions {
                        defines: source.defines,
                        bundle: Some((unpacked.target.clone(), unpacked.memory_profile.clone())),
                    };
                    ensure!(
                        options
                            .get(&owner_id)
                            .is_none_or(|existing| existing == &config),
                        "{at}: conflicting defines within one library project"
                    );
                    options.insert(owner_id, config);
                    let file = source.path;
                    extra_owners.insert(file.clone(), owner_id);
                    if source.implicit_usings {
                        extra_implicit.insert(file.clone());
                    }
                    extra_files.push(file);
                }
            }
            continue;
        }
        ensure!(
            frame.references.insert(path.clone()),
            "{at}: duplicate ProjectReference '{}'",
            include.display()
        );
        if !loaded.insert(path.clone()) {
            ensure!(
                !stack.iter().any(|frame| frame.project == path),
                "{at}: cyclic ProjectReference to '{}'",
                path.display()
            );
            continue;
        }
        let manifest = read_manifest(&path, Some("Library"))
            .with_context(|| format!("{at}: invalid ProjectReference '{}'", include.display()))?;
        if source_roots.insert(path.parent().unwrap().to_owned()) {
            let owner_id = next_owner;
            next_owner += 1;
            options.insert(
                owner_id,
                ReferenceOptions {
                    defines: manifest.defines,
                    bundle: None,
                },
            );
            for file in source_files(&path)? {
                extra_owners.insert(file.clone(), owner_id);
                if manifest.implicit_usings {
                    extra_implicit.insert(file.clone());
                }
                extra_files.push(file);
            }
        }
        stack.push(Frame::new(path, manifest.items));
    }
    Ok((
        extra_files,
        extra_implicit,
        extra_owners,
        native_sources,
        declared_packages,
    ))
}

fn csharp_identifier(name: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "abstract",
        "as",
        "base",
        "bool",
        "break",
        "byte",
        "case",
        "catch",
        "char",
        "checked",
        "class",
        "const",
        "continue",
        "decimal",
        "default",
        "delegate",
        "do",
        "double",
        "else",
        "enum",
        "event",
        "explicit",
        "extern",
        "false",
        "finally",
        "fixed",
        "float",
        "for",
        "foreach",
        "goto",
        "if",
        "implicit",
        "in",
        "int",
        "interface",
        "internal",
        "is",
        "lock",
        "long",
        "namespace",
        "new",
        "null",
        "object",
        "operator",
        "out",
        "override",
        "params",
        "private",
        "protected",
        "public",
        "readonly",
        "ref",
        "return",
        "sbyte",
        "sealed",
        "short",
        "sizeof",
        "stackalloc",
        "static",
        "string",
        "struct",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "uint",
        "ulong",
        "unchecked",
        "unsafe",
        "ushort",
        "using",
        "virtual",
        "void",
        "volatile",
        "while",
    ];
    let mut ident = name.replace(|c: char| !c.is_alphanumeric(), "_");
    if !ident.starts_with(char::is_alphabetic) && !ident.starts_with('_') {
        ident.insert(0, '_');
    }
    if KEYWORDS.contains(&ident.as_str()) || ident == "System" {
        ident.insert(0, '@');
    }
    ident
}

fn program_main_source(name: &str) -> String {
    let ns = csharp_identifier(name);
    format!(
        "namespace {ns};\n\nclass Program\n{{\n    static void Main(string[] args)\n    {{\n        Console.WriteLine(\"Hello, World!\");\n    }}\n}}\n"
    )
}

fn library_source(name: &str) -> String {
    let mut class = name.replace(|c: char| !c.is_alphanumeric(), "_");
    if !class.starts_with(char::is_alphabetic) && !class.starts_with('_') {
        class.insert(0, '_');
    }
    format!(
        "public static class {class}Library
{{
    public static int Add(int left, int right) => left + right;

    public static bool TestAdd() => Add(2, 3) == 5;
}}
"
    )
}

pub(crate) fn relative_include(directory: &Path, target: &Path) -> Result<String> {
    let mut relative = String::new();
    for base in directory.ancestors() {
        if let Ok(rest) = target.strip_prefix(base) {
            for part in rest.iter() {
                let name = part.to_str().context("reference path must be UTF-8")?;
                ensure!(
                    !name.contains(['\\', '\t', '\r', '\n']),
                    "invalid character in reference path"
                );
                relative.push_str(name);
                relative.push('/');
            }
            relative.pop();
            return Ok(relative);
        }
        relative.push_str("../");
    }
    bail!("project and reference must be on the same volume")
}

// Insert at the actual root closing tag so comments, formatting, and trailing
// XML are preserved. A new ItemGroup avoids editing any existing item lists.
pub(crate) fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn insert_reference(xml: &str, include: &str) -> Result<String> {
    insert_item(
        xml,
        &format!(
            r#"<ProjectReference Include="{}" />"#,
            escape_attribute(include)
        ),
    )
}

fn insert_item(xml: &str, item: &str) -> Result<String> {
    let range = Document::parse(xml)?.root_element().range();
    let root = &xml[range.clone()];
    let short = root.ends_with("/>");
    let offset = if short {
        range.end - 2
    } else {
        range.start + root.rfind("</").context("missing root closing tag")?
    };
    let newline = if xml.contains("\r\n") { "\r\n" } else { "\n" };
    let mut result = xml[..offset].to_owned();
    if short {
        result.push('>');
    }
    if !result.ends_with('\n') {
        result.push_str(newline);
    }
    result.push_str(&format!(
        "  <ItemGroup>{newline}    {item}{newline}  </ItemGroup>{newline}"
    ));
    if short {
        result.push_str("</Project>");
        result.push_str(&xml[range.end..]);
    } else {
        result.push_str(&xml[offset..]);
    }
    Ok(result)
}

fn read_manifest(input: &Path, expected: Option<&str>) -> Result<Manifest> {
    let xml =
        fs::read_to_string(input).with_context(|| format!("cannot read {}", input.display()))?;
    parse_project(input, &xml, expected)
}

fn source_files(manifest: &Path) -> Result<Vec<PathBuf>> {
    let files = find_files(manifest.parent().unwrap(), "csxx", true)?;
    ensure!(
        !files.is_empty(),
        "{}: no .csxx sources found",
        manifest.display()
    );
    Ok(files)
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    let mut file =
        File::create_new(path).with_context(|| format!("cannot create {}", path.display()))?;
    if let Err(error) = file.write_all(text.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error).with_context(|| format!("cannot write {}", path.display()));
    }
    Ok(())
}

fn find_files(root: &Path, extension: &str, recursive: bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let context = || format!("cannot list {}", dir.display());
        let entries = fs::read_dir(&dir)
            .with_context(context)?
            .collect::<std::io::Result<Vec<_>>>()
            .with_context(context)?;
        // Nested projects own their sources, even when the parent references them.
        if dir != root
            && entries.iter().any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "csxxproj")
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
            })
        {
            continue;
        }
        for entry in entries {
            let kind = entry
                .file_type()
                .with_context(|| format!("cannot inspect {}", entry.path().display()))?;
            // DirEntry::file_type never follows symlinks.
            if kind.is_dir() && recursive {
                let name = entry.file_name();
                if name != "bin" && name != "obj" && !name.as_encoded_bytes().starts_with(b".") {
                    pending.push(entry.path());
                }
            } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == extension)
            {
                files.push(entry.path());
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn default_name(path: &Path) -> Result<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|name| safe_name(name))
        .map(str::to_owned)
        .with_context(|| format!("{}: invalid output name", path.display()))
}

fn safe_name(name: &str) -> bool {
    // Keep output within one path component and safe to embed in template XML.
    name.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        && !name.ends_with(['.', ' '])
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
}

fn parse_project(path: &Path, xml: &str, expected: Option<&str>) -> Result<Manifest> {
    let doc = Document::parse(xml)
        .map_err(|error| anyhow::anyhow!("{}:{}: {error}", path.display(), error.pos()))?;
    let location = |offset| format!("{}:{}", path.display(), doc.text_pos_at(offset));
    let root = doc.root_element();
    let mut seen = HashSet::new();
    let mut name = None;
    let mut is_library = false;
    let mut memory_profile = MemoryProfile::Managed;
    let mut memory_profile_explicit = false;
    let mut implicit_usings = false;
    let mut defines = Vec::new();
    let mut linker_script = None;
    let mut target_cpu = None;
    let mut source_generators = Vec::new();
    let mut registry = None;
    let mut items = vec![];
    for node in doc.descendants().skip(1) {
        if node.is_comment() {
            continue;
        }
        let at = location(node.range().start);
        let parent = node.parent_element().map(|p| p.tag_name().name());
        if node.is_text() {
            ensure!(
                node.text().unwrap_or_default().trim().is_empty()
                    || matches!(
                        parent,
                        Some(
                            "OutputType"
                                | "LangVersion"
                                | "AssemblyName"
                                | "PackageRegistry"
                                | "ImplicitUsings"
                                | "Nullable"
                                | "RootNamespace"
                                | "InvariantGlobalization"
                                | "MemoryProfile"
                                | "RuntimeProfile"
                                | "DefineConstants"
                                | "LinkerScript"
                                | "TargetCpu"
                        )
                    ),
                "{at}: unexpected text"
            );
            continue;
        }
        ensure!(node.is_element(), "{at}: unexpected XML instruction");
        let tag = node.tag_name().name();
        ensure!(
            node.namespaces().len() == 0,
            "{at}: XML namespaces are unsupported"
        );
        for attr in node.attributes() {
            ensure!(
                attr.namespace().is_none()
                    && ((node == root && attr.name() == "Sdk")
                        || (matches!(
                            tag,
                            "ProjectReference"
                                | "CsxxLibReference"
                                | "NativeCompile"
                                | "SourceGenerator"
                        ) && attr.name() == "Include")
                        || (tag == "PackageReference"
                            && matches!(attr.name(), "Include" | "Source" | "Version" | "Sha256"))),
                "{}: unsupported attribute '{}' on <{tag}>",
                location(attr.range().start),
                attr.name()
            );
        }
        if !matches!(
            tag,
            "ItemGroup"
                | "ProjectReference"
                | "CsxxLibReference"
                | "NativeCompile"
                | "PackageReference"
                | "SourceGenerator"
        ) {
            ensure!(seen.insert(tag), "{at}: duplicate <{tag}>");
        }
        match (parent, tag) {
            (None, "Project") => ensure!(
                node.attribute("Sdk") == Some(SDK),
                "{at}: expected Sdk=\"{SDK}\""
            ),
            (Some("Project"), "PropertyGroup") => {}
            (Some("Project"), "ItemGroup") => {
                ensure!(
                    node.children().any(|child| child.is_element()),
                    "{at}: empty ItemGroup"
                );
            }
            (Some("ItemGroup"), "PackageReference") => {
                let dependency = Dependency::parse(node)
                    .with_context(|| format!("{at}: invalid PackageReference"))?;
                items.push(Item::Package { at, dependency });
            }
            (Some("ItemGroup"), "SourceGenerator") => {
                let raw = node
                    .attribute("Include")
                    .with_context(|| format!("{at}: missing Include on <SourceGenerator>"))?;
                let include = PathBuf::from(raw.replace('\\', "/"));
                ensure!(
                    !include.has_root()
                        && !raw.contains([':', '*', '?', ';'])
                        && !["$(", "%(", "@("].iter().any(|token| raw.contains(token))
                        && !raw.ends_with(['/', '\\'])
                        && include
                            .extension()
                            .is_some_and(|ext| ext == "csxx" || ext == "wasm"),
                    "{at}: <SourceGenerator> expects a literal relative .csxx or .wasm path, got '{raw}'"
                );
                source_generators.push(include);
            }
            (Some("ItemGroup"), "ProjectReference" | "CsxxLibReference" | "NativeCompile") => {
                let raw = node
                    .attribute("Include")
                    .with_context(|| format!("{at}: missing Include on <{tag}>"))?;
                // Accept both path separators. This loader never evaluates MSBuild,
                // wildcard expressions, environment variables or shell commands.
                let include = PathBuf::from(raw.replace('\\', "/"));
                let extension = match tag {
                    "ProjectReference" => "csxxproj",
                    "CsxxLibReference" => "csxxlib",
                    _ => "c",
                };
                ensure!(
                    !include.has_root()
                        && !raw.contains([':', '*', '?', ';'])
                        && !["$(", "%(", "@("].iter().any(|token| raw.contains(token))
                        && !raw.ends_with(['/', '\\'])
                        && include.extension().is_some_and(|ext| ext == extension),
                    "{at}: <{tag}> expects a literal relative .{extension} path, got '{raw}'"
                );
                items.push(Item::Local { at, include });
            }
            (
                Some("PropertyGroup"),
                "OutputType"
                | "LangVersion"
                | "AssemblyName"
                | "PackageRegistry"
                | "ImplicitUsings"
                | "Nullable"
                | "RootNamespace"
                | "InvariantGlobalization"
                | "MemoryProfile"
                | "RuntimeProfile"
                | "DefineConstants"
                | "LinkerScript"
                | "TargetCpu",
            ) => {
                let text = node
                    .children()
                    .filter(Node::is_text)
                    .filter_map(|n| n.text())
                    .collect::<String>();
                let value = text.trim();
                match tag {
                    "OutputType" => {
                        ensure!(
                            matches!(value, "Exe" | "Library"),
                            "{at}: invalid OutputType '{value}'"
                        );
                        if let Some(expected) = expected {
                            ensure!(
                                value == expected,
                                "{at}: expected OutputType {expected}, got '{value}'"
                            );
                        }
                        is_library = value == "Library";
                    }
                    "LangVersion" => {
                        ensure!(value == "14.0", "{at}: only LangVersion 14.0 is supported")
                    }
                    "ImplicitUsings" => {
                        implicit_usings = match value {
                            "enable" | "true" => true,
                            "disable" | "false" => false,
                            _ => bail!("{at}: invalid ImplicitUsings '{value}'"),
                        };
                    }
                    "Nullable" => {
                        ensure!(
                            matches!(value, "enable" | "disable" | "warnings" | "annotations"),
                            "{at}: invalid Nullable '{value}'"
                        );
                    }
                    "RootNamespace" => {
                        ensure!(
                            !value.is_empty()
                                && value.split('.').all(|part| {
                                    part.starts_with(|c: char| c.is_alphabetic() || c == '_')
                                        && part.chars().all(|c| c.is_alphanumeric() || c == '_')
                                }),
                            "{at}: invalid RootNamespace '{value}'"
                        );
                    }
                    "InvariantGlobalization" => {
                        ensure!(
                            matches!(value, "true" | "false"),
                            "{at}: invalid InvariantGlobalization '{value}'"
                        );
                    }
                    "MemoryProfile" | "RuntimeProfile" => {
                        ensure!(
                            !memory_profile_explicit,
                            "{at}: duplicate MemoryProfile / RuntimeProfile"
                        );
                        memory_profile_explicit = true;
                        memory_profile = MemoryProfile::parse(value).with_context(|| {
                            format!(
                                "{at}: invalid {tag} '{value}' (expected Managed, Hybrid, Freestanding, or Kernel)"
                            )
                        })?;
                    }
                    "LinkerScript" => {
                        let rel = PathBuf::from(value.replace('\\', "/"));
                        ensure!(
                            !value.is_empty()
                                && !rel.has_root()
                                && !value.contains([':', '*', '?', ';'])
                                && !["$(", "%(", "@("].iter().any(|token| value.contains(token)),
                            "{at}: <LinkerScript> expects a literal relative path, got '{value}'"
                        );
                        linker_script = Some(rel);
                    }
                    "TargetCpu" => {
                        ensure!(
                            !value.is_empty()
                                && value.chars().all(|c| {
                                    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '.')
                                }),
                            "{at}: invalid TargetCpu '{value}'"
                        );
                        target_cpu = Some(value.to_owned());
                    }
                    "DefineConstants" => {
                        for raw_sym in value.split([';', ',', ' ', '\t', '\r', '\n']) {
                            let sym = raw_sym.trim();
                            if sym.is_empty() {
                                continue;
                            }
                            let mut chars = sym.chars();
                            ensure!(
                                chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
                                    && chars.all(|c| c == '_' || c.is_alphanumeric())
                                    && !matches!(sym, "true" | "false"),
                                "{at}: invalid DefineConstants symbol '{sym}'"
                            );
                            if !defines.iter().any(|existing| existing == sym) {
                                defines.push(sym.to_owned());
                            }
                        }
                    }
                    "PackageRegistry" => {
                        ensure!(
                            !value.is_empty() && !value.chars().any(char::is_control),
                            "{at}: invalid PackageRegistry '{value}'"
                        );
                        registry = Some(value.to_owned());
                    }
                    _ => {
                        ensure!(safe_name(value), "{at}: invalid AssemblyName '{value}'");
                        name = Some(value.to_owned());
                    }
                }
            }
            _ => bail!("{at}: unsupported element <{tag}>"),
        }
    }
    ensure!(
        expected != Some("Library") || is_library,
        "{}: referenced projects require OutputType Library",
        path.display()
    );
    Ok(Manifest {
        name: name.map_or_else(|| default_name(path), Ok)?,
        is_library,
        memory_profile,
        implicit_usings,
        defines,
        linker_script,
        target_cpu,
        source_generators,
        registry,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_load_without_overwriting() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("Hello");
        Project::create(&dir)?;
        let project = Project::load(Some(&dir))?;
        assert_eq!(project.name, "Hello");
        assert_eq!(project.directory, dir);
        assert_eq!(project.files, [dir.join("Program.csxx")]);
        assert_eq!(fs::read_to_string(&project.files[0])?, PROGRAM);
        assert!(Project::create(&dir).is_err());
        fs::remove_file(dir.join("Hello.csxxproj"))?;
        fs::write(&project.files[0], "existing")?;
        assert!(Project::create(&dir).is_err());
        assert!(!dir.join("Hello.csxxproj").exists());
        assert_eq!(fs::read_to_string(&project.files[0])?, "existing");
        Ok(())
    }

    #[test]
    fn library_template_has_a_test_and_preserves_existing_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("2D Math.Tools");
        Project::create_library(&dir)?;
        let library = Project::load_for_check(Some(&dir))?;
        assert!(library.is_library);
        assert_eq!(library.files, [dir.join("Library.csxx")]);
        let source = fs::read_to_string(&library.files[0])?;
        assert!(source.contains("public static class _2D_Math_ToolsLibrary"));
        assert!(source.contains("public static bool TestAdd()"));
        assert!(!source.contains("Main("));
        fs::remove_file(dir.join("2D Math.Tools.csxxproj"))?;
        assert!(Project::create_library(&dir).is_err());
        assert_eq!(fs::read_to_string(&library.files[0])?, source);
        assert!(!dir.join("2D Math.Tools.csxxproj").exists());
        Ok(())
    }

    #[test]
    fn add_reference_preserves_xml_and_uses_manifest_relative_paths() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = temp.path().join("app");
        let path = app.join("app.csxxproj");
        Project::create(&app)?;
        let lib = temp.path().join("A & B/Math");
        Project::create_library(&lib)?;
        let first = lib.join("Math.csxxproj");
        let prefix = "\u{feff}<?xml version=\"1.0\"?>\r\n<!-- before -->\r\n";
        let suffix = "\r\n<!-- after </Project> -->\r\n";
        fs::write(
            &path,
            format!("{prefix}<Project Sdk='CSharpX.Sdk'/>{suffix}"),
        )?;
        Project::add_reference(Some(&app), &first)?;
        let edited = fs::read_to_string(&path)?;
        assert!(edited.starts_with(&format!("{prefix}<Project Sdk='CSharpX.Sdk'>\r\n")));
        assert!(edited.ends_with(&format!("</Project>{suffix}")));
        assert!(edited.contains("Include=\"../A &amp; B/Math/Math.csxxproj\""));
        assert!(!edited.replace("\r\n", "").contains('\n'));
        let second = app.join("Nested");
        Project::create_library(&second)?;
        Project::add_reference(Some(&path), &second.join("Nested.csxxproj"))?;
        let updated = fs::read_to_string(&path)?;
        assert!(updated.starts_with(edited.split_once("</Project>").unwrap().0));
        assert!(updated.contains("Include=\"Nested/Nested.csxxproj\""));
        assert!(updated.ends_with(&format!("</Project>{suffix}")));
        assert_eq!(Project::load(Some(&app))?.files.len(), 3);
        Ok(())
    }

    #[test]
    fn invalid_new_references_leave_the_manifest_untouched() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = temp.path().join("App");
        let lib = temp.path().join("Lib");
        let other = temp.path().join("Other");
        Project::create(&app)?;
        Project::create_library(&lib)?;
        Project::create_library(&other)?;
        let app = app.join("App.csxxproj");
        let lib = lib.join("Lib.csxxproj");
        let other = other.join("Other.csxxproj");
        let reject = |path: &Path, target: &Path| -> Result<()> {
            let before = fs::read(path)?;
            assert!(Project::add_reference(Some(path), target).is_err());
            assert_eq!(fs::read(path)?, before);
            Ok(())
        };
        reject(&app, &temp.path().join("Missing.csxxproj"))?;
        reject(&app, &lib.with_file_name("Library.csxx"))?;
        reject(&app.with_file_name("Program.csxx"), &lib)?;
        reject(&lib, &app)?;
        reject(&lib, &lib)?;
        Project::add_reference(Some(&lib), &other)?;
        reject(&other, &lib)?;
        Project::add_reference(Some(&app), &lib)?;
        reject(&app, &lib)?;
        fs::write(&app, "<Project Sdk='CSharpX.Sdk'><ItemGroup/></Project>")?;
        reject(&app, &other)?;
        fs::write(&app, "<Project")?;
        reject(&app, &other)?;
        Ok(())
    }

    #[test]
    fn inserted_include_is_escaped_as_an_xml_attribute() -> Result<()> {
        let xml = insert_reference(
            r#"<Project Sdk="CSharpX.Sdk"></Project>"#,
            r#"A "B" <C> & D/Lib.csxxproj"#,
        )?;
        assert!(xml.contains("A &quot;B&quot; &lt;C&gt; &amp; D/Lib.csxxproj"));
        Ok(())
    }

    #[test]
    fn discovery_is_sorted_and_excludes_generated_and_linked_sources() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let manifest = dir.join("App.csxxproj");
        fs::write(&manifest, r#"<Project Sdk="CSharpX.Sdk"/>"#)?;
        assert!(Project::load(Some(dir)).is_err());
        for folder in ["src", ".git", ".cache", "bin", "src/obj"] {
            fs::create_dir(dir.join(folder))?;
            fs::write(dir.join(folder).join("B.csxx"), "")?;
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir, dir.join("loop"))?;
            std::os::unix::fs::symlink(dir.join("src/B.csxx"), dir.join("link.csxx"))?;
        }
        let source = dir.join("A.csxx");
        fs::write(&source, "")?;
        let project = Project::load(Some(&manifest))?;
        assert_eq!(project.name, "App");
        assert_eq!(project.files, [source.clone(), dir.join("src/B.csxx")]);
        fs::write(dir.join("Other.csxxproj"), "")?;
        assert!(Project::load(Some(dir)).is_err());
        let single = Project::load(Some(&source))?;
        assert_eq!(single.name, "A");
        assert_eq!(single.files, [source]);
        Ok(())
    }

    #[test]
    fn project_name_can_override_the_filename() -> Result<()> {
        let xml = r#"<Project Sdk="CSharpX.Sdk">
            <PropertyGroup><AssemblyName>CaféMenu.Tools</AssemblyName></PropertyGroup>
        </Project>"#;
        assert_eq!(
            parse_project(Path::new("Test.csxxproj"), xml, Some("Exe"))?.name,
            "CaféMenu.Tools"
        );
        Ok(())
    }

    #[test]
    fn unsupported_settings_report_the_manifest_and_line() {
        let path = Path::new("Test.csxxproj");
        for invalid in [
            "<LangVersion>latest</LangVersion>",
            "<OutputType>Library</OutputType>",
            "<AssemblyName>../escape</AssemblyName>",
            "<AssemblyName Condition='false'>A</AssemblyName>",
            "<LangVersion>14.0</LangVersion><LangVersion>14.0</LangVersion>",
            "<ProjectReference Include='Other.csxxproj'/>",
        ] {
            let xml = format!(
                "<Project Sdk=\"CSharpX.Sdk\">\n<PropertyGroup>\n{invalid}\n</PropertyGroup></Project>"
            );
            let error = parse_project(path, &xml, Some("Exe"))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("Test.csxxproj:3:"), "{error}");
        }
    }

    #[test]
    fn standalone_libraries_allow_check_only() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        manifest(dir, "Lib", "Library", "")?;
        assert!(Project::load(Some(dir)).is_err());
        assert!(Project::load_for_check(Some(dir))?.is_library);
        manifest(dir, "Lib", "Exe", "")?;
        assert!(!Project::load_for_check(Some(dir))?.is_library);
        manifest(dir, "Lib", "Unsupported", "")?;
        assert!(Project::load_for_check(Some(dir)).is_err());
        Ok(())
    }

    fn manifest(dir: &Path, name: &str, output: &str, items: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(dir.join(format!("{name}.csxx")), "")?;
        let xml = format!(
            r#"<Project Sdk="CSharpX.Sdk">
            <PropertyGroup><OutputType>{output}</OutputType></PropertyGroup>
            {items}
        </Project>"#
        );
        fs::write(dir.join(format!("{name}.csxxproj")), xml)?;
        Ok(())
    }

    #[test]
    fn diamond_dependencies_and_nested_projects_keep_distinct_source_sets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let app = root.join("App");
        manifest(
            &app,
            "App",
            "Exe",
            r#"
            <ItemGroup>
                <ProjectReference Include="Left/Left.csxxproj"/>
                <ProjectReference Include="..\Right\Right.csxxproj"/>
            </ItemGroup>
            <ItemGroup><NativeCompile Include="main helper.c"/></ItemGroup>"#,
        )?;
        manifest(
            &app.join("Left"),
            "Left",
            "Library",
            r#"<ItemGroup><ProjectReference Include="../../Shared/Shared.csxxproj"/></ItemGroup>"#,
        )?;
        manifest(
            &root.join("Right"),
            "Right",
            "Library",
            r#"<ItemGroup><ProjectReference Include="../Shared/Shared.csxxproj"/></ItemGroup>"#,
        )?;
        manifest(
            &root.join("Shared"),
            "Shared",
            "Library",
            r#"<ItemGroup><NativeCompile Include="shared.c"/></ItemGroup>"#,
        )?;
        manifest(&app.join("Ignored"), "Ignored", "Exe", "")?;
        fs::write(root.join("Shared/shared.c"), "")?;
        fs::write(app.join("main helper.c"), "")?;
        fs::write(app.join("unlisted.c"), "")?;
        let project = Project::load(Some(&app))?;
        assert_eq!(project.own_files, [app.join("App.csxx")]);
        assert!(project.files.is_sorted());
        assert_eq!(project.files.len(), 4);
        for name in ["App", "Left", "Right", "Shared"] {
            assert!(
                project
                    .files
                    .iter()
                    .any(|path| path.ends_with(format!("{name}.csxx")))
            );
        }
        assert_eq!(
            project.native_sources,
            [
                app.join("main helper.c").canonicalize()?,
                root.join("Shared/shared.c").canonicalize()?,
            ]
        );
        Ok(())
    }

    #[test]
    fn missing_duplicate_cyclic_and_non_library_references_report_their_source() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let reference = r#"<ItemGroup><ProjectReference Include="Lib/Lib.csxxproj"/></ItemGroup>"#;
        let expect = |message: &str| {
            let error = Project::load(Some(dir)).unwrap_err();
            let details = format!("{error:#}");
            assert!(
                details.contains(message) && details.contains(".csxxproj:"),
                "{details}"
            );
        };
        manifest(dir, "App", "Exe", reference)?;
        expect("cannot inspect");
        let lib = dir.join("Lib");
        manifest(&lib, "Lib", "Exe", "")?;
        expect("expected OutputType Library");
        fs::write(lib.join("Lib.csxxproj"), r#"<Project Sdk="CSharpX.Sdk"/>"#)?;
        expect("require OutputType Library");
        manifest(
            &lib,
            "Lib",
            "Library",
            r#"<ItemGroup><ProjectReference Include="../App.csxxproj"/></ItemGroup>"#,
        )?;
        expect("cyclic ProjectReference");
        manifest(&lib, "Lib", "Library", "")?;
        manifest(dir, "App", "Exe", &reference.repeat(2))?;
        expect("duplicate ProjectReference");
        manifest(
            dir,
            "App",
            "Exe",
            r#"<ItemGroup>
            <NativeCompile Include="ops.c"/>
            <NativeCompile Include="./ops.c"/>
        </ItemGroup>"#,
        )?;
        expect("cannot inspect");
        fs::write(dir.join("ops.c"), "")?;
        expect("duplicate NativeCompile");
        Ok(())
    }

    #[test]
    fn item_paths_are_explicit_relative_files() {
        for item in [
            r#"<ProjectReference/>"#,
            r#"<ProjectReference Include="/Lib.csxxproj"/>"#,
            r#"<ProjectReference Include="C:\Lib.csxxproj"/>"#,
            r#"<ProjectReference Include="Lib.csproj"/>"#,
            r#"<ProjectReference Include="Lib.csxxproj" Condition="true"/>"#,
            r#"<NativeCompile Include="src/*.c"/>"#,
            r#"<NativeCompile Include="$(Src)/a.c"/>"#,
            r#"<NativeCompile Include="a.c;b.c"/>"#,
            r#"<NativeCompile Include="a.cpp"/>"#,
            r#"<NativeCompile Include="a.c">text</NativeCompile>"#,
        ] {
            let xml = format!(
                r#"<Project Sdk="CSharpX.Sdk"><ItemGroup>
                {item}
            </ItemGroup></Project>"#
            );
            let error = parse_project(Path::new("App.csxxproj"), &xml, Some("Exe"))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("App.csxxproj:2:"), "{item}: {error}");
        }
    }

    #[test]
    fn parses_and_validates_memory_profile_property() -> Result<()> {
        for (raw, expected) in [
            ("Managed", MemoryProfile::Managed),
            ("Hybrid", MemoryProfile::Hybrid),
            ("Freestanding", MemoryProfile::Freestanding),
            ("freestanding", MemoryProfile::Freestanding),
        ] {
            let xml = format!(
                r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><OutputType>Exe</OutputType><MemoryProfile>{raw}</MemoryProfile></PropertyGroup></Project>"#
            );
            let parsed = parse_project(Path::new("App.csxxproj"), &xml, Some("Exe"))?;
            assert_eq!(parsed.memory_profile, expected);
        }
        let invalid = r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><OutputType>Exe</OutputType><MemoryProfile>Manual</MemoryProfile></PropertyGroup></Project>"#;
        let err = parse_project(Path::new("App.csxxproj"), invalid, Some("Exe"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid MemoryProfile 'Manual'"), "{err}");
        Ok(())
    }
}
