//! Source packages are immutable. Only explicit add and restore commands can
//! fetch content. Direct references and `csxx.lock` verify exact digests.
mod archive;
pub(crate) mod lockfile;
pub(crate) mod registry;
pub(crate) mod semver;

use crate::project::{Project, escape_attribute, relative_include};
use anyhow::{Context, Result, bail, ensure};
use archive::{Archive, MAX_BYTES};
use lockfile::{LOCKFILE_NAME, LockedPackage, Lockfile, format_dep_ref};
use registry::{
    GraphConstraint, PinnedNode, Registry, RegistryDep, RegistryLocation, solve_registry_graph,
};
use roxmltree::Node;
use semver::{SemVer, VersionReq};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{NamedTempFile, tempdir, tempdir_in};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    pub version: String,
    pub source: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct DeclaredPackage {
    pub at: String,
    pub declaring_dir: PathBuf,
    pub dependency: Dependency,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PackageMode<'a> {
    Load,
    Restore {
        locked: bool,
        registry: Option<&'a str>,
    },
}

pub(crate) type PrefetchedMap = HashMap<String, (Vec<u8>, Archive)>;

pub(crate) struct PendingArchive {
    sha256: String,
    bytes: Vec<u8>,
    archive: Archive,
}

pub(crate) struct PreparedAdd {
    pub lockfile: Option<Lockfile>,
    packages_to_store: Vec<PendingArchive>,
}

impl PreparedAdd {
    pub fn commit_cache(&self, project_dir: &Path) -> Result<()> {
        for item in &self.packages_to_store {
            store_archive(project_dir, &item.sha256, &item.bytes, &item.archive)?;
        }
        Ok(())
    }
}

pub(crate) fn is_direct_package_ref(reference: &str) -> bool {
    reference.contains("://") || reference.ends_with(".csxxpkg") || reference.contains(['/', '\\'])
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn digest(value: &str) -> Result<String> {
    ensure!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected a 64-digit SHA-256 digest"
    );
    Ok(value.to_ascii_lowercase())
}

pub fn pack(project: &Project, version: &str, output: Option<&Path>) -> Result<()> {
    let archive = Archive::from_project(project, version)?;
    let bytes = archive.encode()?;
    let dir = output
        .map(Path::to_owned)
        .unwrap_or_else(|| project.directory.join("bin/packages"));
    fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{}.{}.csxxpkg", archive.name, archive.version));
    let mut tmp = NamedTempFile::new_in(&dir)?;
    tmp.write_all(&bytes)?;
    if dest.exists() {
        ensure!(
            read(&dest)? == bytes,
            "{} already exists with different contents. Bump the package version.",
            dest.display()
        );
    } else {
        tmp.persist_noclobber(&dest)?;
    }
    println!("{}  {}", hash(&bytes), dest.display());
    Ok(())
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_BYTES as u64,
        "expected a regular file of at most {MAX_BYTES} bytes at {}",
        path.display()
    );
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= MAX_BYTES, "package exceeds size limit");
    Ok(data)
}

pub(crate) fn validate_source(source: &str) -> Result<()> {
    ensure!(
        !source.chars().any(char::is_control),
        "invalid package source"
    );
    if let Some(url) = source.strip_prefix("https://") {
        let (authority, path) = url
            .split_once('/')
            .context("expected an HTTPS package URL")?;
        ensure!(
            !authority.is_empty()
                && !authority.contains('@')
                && !url.contains(['\\', '?', '#', ' '])
                && path.ends_with(".csxxpkg"),
            "use a public HTTPS .csxxpkg URL without credentials, query or fragment"
        );
    } else {
        ensure!(
            source.ends_with(".csxxpkg")
                && !Path::new(source).has_root()
                && !source.contains([':', '\\']),
            "expected a relative .csxxpkg path or an HTTPS URL"
        );
    }
    Ok(())
}

pub(crate) fn download_https(url: &str) -> Result<Vec<u8>> {
    // Ignore curl configuration, use an argv array, and bound redirects, bytes and time.
    let work = tempdir()?;
    let file = work.path().join("download");
    let status = Command::new("curl")
        .args([
            "--disable",
            "--globoff",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-redirs",
            "4",
            "--max-time",
            "45",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-filesize",
        ])
        .arg(MAX_BYTES.to_string())
        .arg("--output")
        .arg(&file)
        .arg("--url")
        .arg(url)
        .status()
        .context("HTTPS package downloads require curl on PATH")?;
    ensure!(status.success(), "package download failed ({status})");
    read(&file)
}

fn fetch(dir: &Path, source: &str) -> Result<Vec<u8>> {
    validate_source(source)?;
    if !source.starts_with("https://") {
        return read(&dir.join(source));
    }
    download_https(source)
}

// Never traverse a symlink in the writable package cache.
fn child(dir: &Path, name: &str, create: bool) -> Result<PathBuf> {
    let path = dir.join(name);
    if create
        && let Err(e) = fs::create_dir(&path)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    ensure!(
        fs::symlink_metadata(&path)?.is_dir(),
        "expected a directory at {}",
        path.display()
    );
    Ok(path)
}

fn store_archive(dir: &Path, sha256: &str, bytes: &[u8], archive: &Archive) -> Result<()> {
    let obj = child(dir, "obj", true)?;
    let base = child(&obj, "packages", true)?;
    let dest = base.join(sha256);
    if dest.try_exists()? {
        return Ok(());
    }
    let work = tempdir_in(&base)?;
    fs::write(work.path().join("archive.csxxpkg"), bytes)?;
    for (name, text) in &archive.sources {
        // Archive::decode accepts only safe relative source paths.
        let path = work.path().join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        File::create_new(&path)?.write_all(text.as_bytes())?;
    }
    if let Err(e) = fs::rename(work.path(), &dest)
        && !dest.try_exists()?
    {
        return Err(e.into());
    }
    Ok(())
}

fn verify_archive_bytes(name: &str, version: &str, sha256: &str, bytes: &[u8]) -> Result<Archive> {
    ensure!(
        hash(bytes) == sha256,
        "package SHA-256 mismatch for '{name}'"
    );
    let package = Archive::decode(bytes)?;
    ensure!(
        package.name == name && package.version == version,
        "package name or version does not match the manifest"
    );
    Ok(package)
}

fn verify_cached_folder(
    cache_base: &Path,
    name: &str,
    version: &str,
    sha256: &str,
) -> Result<(Archive, Vec<PathBuf>)> {
    let obj = child(cache_base, "obj", false)?;
    let base = child(&obj, "packages", false)?;
    let folder = child(&base, sha256, false)?;
    let archive = verify_archive_bytes(
        name,
        version,
        sha256,
        &read(&folder.join("archive.csxxpkg"))?,
    )?;
    let mut paths = Vec::with_capacity(archive.sources.len());
    for (rel_name, text) in &archive.sources {
        let mut cur = folder.clone();
        let mut components = rel_name.split('/').peekable();
        while let Some(part) = components.next() {
            if components.peek().is_none() {
                cur.push(part);
            } else {
                cur = child(&cur, part, false)?;
            }
        }
        ensure!(
            read(&cur)? == text.as_bytes(),
            "modified package source at {}. Move {} aside and run 'csxx restore'.",
            cur.display(),
            folder.display()
        );
        paths.push(cur);
    }
    Ok((archive, paths))
}

impl Dependency {
    pub fn parse(node: Node) -> Result<Self> {
        let attr = |key: &str| {
            node.attribute(key)
                .with_context(|| format!("missing {key}"))
        };
        let name = attr("Include")?;
        let version = attr("Version")?;
        archive::validate_name(name)?;
        VersionReq::parse(version)?;
        let source = match node.attribute("Source") {
            Some(s) => {
                validate_source(s)?;
                archive::validate_version(version)?;
                Some(s.to_owned())
            }
            None => None,
        };
        let sha256 = match node.attribute("Sha256") {
            Some(s) => Some(digest(s)?),
            None => {
                ensure!(source.is_none(), "missing Sha256");
                None
            }
        };
        Ok(Self {
            name: name.into(),
            version: version.into(),
            source,
            sha256,
        })
    }

    pub fn item(&self) -> String {
        match (&self.source, &self.sha256) {
            (Some(source), Some(sha256)) => format!(
                r#"<PackageReference Include="{}" Version="{}" Source="{}" Sha256="{}" />"#,
                self.name,
                escape_attribute(&self.version),
                escape_attribute(source),
                sha256
            ),
            (None, Some(sha256)) => format!(
                r#"<PackageReference Include="{}" Version="{}" Sha256="{}" />"#,
                self.name,
                escape_attribute(&self.version),
                sha256
            ),
            _ => format!(
                r#"<PackageReference Include="{}" Version="{}" />"#,
                self.name,
                escape_attribute(&self.version)
            ),
        }
    }
}

pub(crate) fn prepare_new_dependency(
    project_dir: &Path,
    manifest_registry: Option<&str>,
    reference: &str,
    sha256: Option<&str>,
    version: Option<&str>,
    cli_registry: Option<&str>,
) -> Result<(Dependency, PrefetchedMap)> {
    let expected = sha256.map(digest).transpose()?;
    let mut prefetched = HashMap::new();

    if is_direct_package_ref(reference) {
        let source = if reference.contains("://") {
            validate_source(reference)?;
            ensure!(
                expected.is_some(),
                "HTTPS packages require --sha256 from a trusted source"
            );
            reference.to_owned()
        } else {
            let path = Path::new(reference);
            ensure!(
                fs::symlink_metadata(path)?.is_file(),
                "expected a .csxxpkg file"
            );
            relative_include(&project_dir.canonicalize()?, &path.canonicalize()?)?
        };
        let bytes = fetch(project_dir, &source)?;
        let actual_sha = hash(&bytes);
        ensure!(
            expected.as_deref().is_none_or(|pin| pin == actual_sha),
            "package SHA-256 mismatch"
        );
        let archive = Archive::decode(&bytes)?;
        if let Some(ver_req) = version {
            let req = VersionReq::parse(ver_req)?;
            let semver = SemVer::parse(&archive.version)?;
            ensure!(
                req.matches(&semver),
                "package '{}' version {} does not match --version '{}'",
                archive.name,
                archive.version,
                ver_req
            );
        }
        let dep = Dependency {
            name: archive.name.clone(),
            version: archive.version.clone(),
            source: Some(source),
            sha256: Some(actual_sha.clone()),
        };
        prefetched.insert(actual_sha, (bytes, archive));
        return Ok((dep, prefetched));
    }

    archive::validate_name(reference)?;
    let location = RegistryLocation::discover(cli_registry, manifest_registry, project_dir)?
        .context(
            "no package registry configured; pass --registry, set <PackageRegistry> in .csxxproj, or set CSXX_REGISTRY",
        )?;
    let registry = Registry::load(&location)?;
    let version_spec = if let Some(ver_req) = version {
        VersionReq::parse(ver_req)?;
        ver_req.trim().to_owned()
    } else {
        let (_, highest) = registry.highest_stable(reference)?;
        highest.to_string()
    };
    let dep = Dependency {
        name: reference.to_owned(),
        version: version_spec,
        source: None,
        sha256: expected,
    };
    Ok((dep, prefetched))
}

pub(crate) fn finish_prepare_add(
    project_dir: &Path,
    manifest_registry: Option<&str>,
    cli_registry: Option<&str>,
    declared: &[DeclaredPackage],
    prefetched: PrefetchedMap,
) -> Result<PreparedAdd> {
    let (lockfile, packages_to_store) = resolve_full_graph(
        project_dir,
        manifest_registry,
        cli_registry,
        declared,
        prefetched,
    )?;
    Ok(PreparedAdd {
        lockfile: (!lockfile.packages.is_empty()).then_some(lockfile),
        packages_to_store,
    })
}

pub(crate) fn resolve_project_packages(
    project_dir: &Path,
    manifest_registry: Option<&str>,
    declared: &[DeclaredPackage],
    mode: PackageMode<'_>,
) -> Result<Vec<Vec<PathBuf>>> {
    let lock_path = project_dir.join(LOCKFILE_NAME);
    let has_lock = lock_path.try_exists()?;

    if declared.is_empty() {
        match mode {
            PackageMode::Restore { locked: true, .. } => {
                ensure!(
                    has_lock,
                    "missing csxx.lock; run 'csxx restore' without --locked"
                );
                let lock = Lockfile::read(&lock_path)?;
                lock.verify_matches_manifest(project_dir, declared)?;
            }
            PackageMode::Restore { locked: false, .. } => {
                if has_lock {
                    let _ = Lockfile::read(&lock_path)?;
                    let _ = fs::remove_file(&lock_path);
                }
            }
            PackageMode::Load => {
                if has_lock {
                    let lock = Lockfile::read(&lock_path)?;
                    lock.verify_matches_manifest(project_dir, declared)?;
                }
            }
        }
        return Ok(Vec::new());
    }

    match mode {
        PackageMode::Load => {
            if has_lock {
                let lock = Lockfile::read(&lock_path)?;
                lock.verify_matches_manifest(project_dir, declared)?;
                return load_from_lockfile(project_dir, &lock, declared, false, None);
            }
            load_legacy_unlocked(project_dir, declared)
        }
        PackageMode::Restore {
            locked: true,
            registry,
        } => {
            ensure!(
                has_lock,
                "missing csxx.lock; run 'csxx restore' without --locked"
            );
            let lock = Lockfile::read(&lock_path)?;
            lock.verify_matches_manifest(project_dir, declared)?;
            let fallback_reg = load_optional_registry(registry, manifest_registry, project_dir)?;
            load_from_lockfile(project_dir, &lock, declared, true, fallback_reg.as_ref())
        }
        PackageMode::Restore {
            locked: false,
            registry,
        } => {
            if has_lock {
                let lock = Lockfile::read(&lock_path)?;
                if lock.verify_matches_manifest(project_dir, declared).is_ok() {
                    let fallback_reg =
                        load_optional_registry(registry, manifest_registry, project_dir)?;
                    let files = load_from_lockfile(
                        project_dir,
                        &lock,
                        declared,
                        true,
                        fallback_reg.as_ref(),
                    )?;
                    lock.write(project_dir)?;
                    return Ok(files);
                }
            }
            let (lock, to_store) = resolve_full_graph(
                project_dir,
                manifest_registry,
                registry,
                declared,
                HashMap::new(),
            )?;
            for item in &to_store {
                store_archive(project_dir, &item.sha256, &item.bytes, &item.archive)?;
            }
            lock.write(project_dir)?;
            load_from_lockfile(project_dir, &lock, declared, false, None)
        }
    }
}

fn load_optional_registry(
    cli_registry: Option<&str>,
    manifest_registry: Option<&str>,
    project_dir: &Path,
) -> Result<Option<Registry>> {
    let Some(loc) = RegistryLocation::discover(cli_registry, manifest_registry, project_dir)?
    else {
        return Ok(None);
    };
    Registry::load(&loc).map(Some)
}

fn load_from_lockfile(
    project_dir: &Path,
    lock: &Lockfile,
    declared: &[DeclaredPackage],
    restore: bool,
    fallback_registry: Option<&Registry>,
) -> Result<Vec<Vec<PathBuf>>> {
    let ordered = lock.topological_order()?;
    let mut files = Vec::new();

    for pkg in ordered {
        let primary_cache = project_dir.join("obj/packages").join(&pkg.sha256);
        let mut cache_root = project_dir;
        if !primary_cache.try_exists()? {
            // Check if a referenced ProjectReference already cached this exact digest locally.
            let alt_root = if !restore {
                declared
                    .iter()
                    .find(|d| {
                        d.dependency.sha256.as_deref() == Some(pkg.sha256.as_str())
                            && d.declaring_dir
                                .join("obj/packages")
                                .join(&pkg.sha256)
                                .is_dir()
                    })
                    .map(|d| d.declaring_dir.as_path())
            } else {
                None
            };

            if let Some(alt) = alt_root {
                cache_root = alt;
            } else {
                if !restore {
                    bail!("package '{}' is missing. Run 'csxx restore'.", pkg.name);
                }
                let bytes = fetch_locked_package(project_dir, pkg, fallback_registry)?;
                let archive = verify_archive_bytes(&pkg.name, &pkg.version, &pkg.sha256, &bytes)?;
                lock.verify_archive_dependencies(pkg, &archive)?;
                store_archive(project_dir, &pkg.sha256, &bytes, &archive)?;
            }
        }
        let (archive, pkg_files) =
            verify_cached_folder(cache_root, &pkg.name, &pkg.version, &pkg.sha256)?;
        lock.verify_archive_dependencies(pkg, &archive)?;
        files.push(pkg_files);
    }

    Ok(files)
}

fn fetch_locked_package(
    project_dir: &Path,
    pkg: &LockedPackage,
    fallback_registry: Option<&Registry>,
) -> Result<Vec<u8>> {
    if pkg.source.starts_with("https://") || project_dir.join(&pkg.source).is_file() {
        return fetch(project_dir, &pkg.source);
    }
    if let Some(reg) = fallback_registry
        && let Some(entry) = reg.lookup_exact(&pkg.name, &pkg.version)
    {
        ensure!(
            entry.sha256 == pkg.sha256,
            "package SHA-256 mismatch for '{}'",
            pkg.name
        );
        let (proj_src, local_path) = entry.source.to_project_source(project_dir)?;
        return match local_path {
            Some(path) => read(&path),
            None => fetch(project_dir, &proj_src),
        };
    }
    fetch(project_dir, &pkg.source)
}

fn load_legacy_unlocked(
    project_dir: &Path,
    declared: &[DeclaredPackage],
) -> Result<Vec<Vec<PathBuf>>> {
    struct CachedEntry {
        name: String,
        version: String,
        sha256: String,
        dep_names: Vec<String>,
        files: Vec<PathBuf>,
    }

    struct LegacyWalker<'a> {
        project_dir: &'a Path,
        entries: BTreeMap<String, CachedEntry>,
        visiting: HashSet<String>,
    }

    impl LegacyWalker<'_> {
        fn visit_dep(
            &mut self,
            declaring_dir: &Path,
            at: &str,
            name: &str,
            version_req: &str,
            sha256: Option<&str>,
        ) -> Result<()> {
            let Some(sha256) = sha256 else {
                bail!("{at}: package '{name}' is not locked. Run 'csxx restore'.");
            };
            let key = name.to_ascii_lowercase();
            ensure!(
                self.visiting.insert(key.clone()),
                "{at}: cyclic package dependency on '{name}'"
            );
            if let Some(existing) = self.entries.get(&key) {
                self.visiting.remove(&key);
                ensure!(
                    existing.sha256 == sha256,
                    "{at}: conflicting package pins for '{name}'"
                );
                let req = VersionReq::parse(version_req)?;
                let ver = SemVer::parse(&existing.version)?;
                ensure!(
                    req.matches(&ver),
                    "{at}: conflicting package versions for '{name}'"
                );
                return Ok(());
            }

            let cache_root = if self
                .project_dir
                .join("obj/packages")
                .join(sha256)
                .try_exists()?
            {
                self.project_dir
            } else if declaring_dir
                .join("obj/packages")
                .join(sha256)
                .try_exists()?
            {
                declaring_dir
            } else {
                self.visiting.remove(&key);
                bail!(
                    "{at}: cannot resolve package '{name}': package '{name}' is missing. Run 'csxx restore'."
                );
            };

            let obj = child(cache_root, "obj", false)?;
            let base = child(&obj, "packages", false)?;
            let folder = child(&base, sha256, false)?;
            let raw_bytes = read(&folder.join("archive.csxxpkg"))
                .with_context(|| format!("{at}: cannot resolve package '{name}'"))?;
            ensure!(
                hash(&raw_bytes) == sha256,
                "{at}: package SHA-256 mismatch for '{name}'"
            );
            let decoded = Archive::decode(&raw_bytes)?;
            let req = VersionReq::parse(version_req)?;
            let ver = SemVer::parse(&decoded.version)?;
            ensure!(
                decoded.name == name && req.matches(&ver),
                "{at}: package name or version does not match the manifest"
            );
            let (archive, files) =
                verify_cached_folder(cache_root, &decoded.name, &decoded.version, sha256)
                    .with_context(|| format!("{at}: cannot resolve package '{name}'"))?;

            let mut dep_names = Vec::with_capacity(archive.dependencies.len());
            for adep in &archive.dependencies {
                dep_names.push(adep.name.clone());
                self.visit_dep(
                    declaring_dir,
                    at,
                    &adep.name,
                    &adep.version,
                    adep.sha256.as_deref(),
                )?;
            }

            self.visiting.remove(&key);
            self.entries.insert(
                key,
                CachedEntry {
                    name: archive.name,
                    version: archive.version,
                    sha256: sha256.to_owned(),
                    dep_names,
                    files,
                },
            );
            Ok(())
        }
    }

    let mut walker = LegacyWalker {
        project_dir,
        entries: BTreeMap::new(),
        visiting: HashSet::new(),
    };

    for item in declared {
        walker.visit_dep(
            &item.declaring_dir,
            &item.at,
            &item.dependency.name,
            &item.dependency.version,
            item.dependency.sha256.as_deref(),
        )?;
    }
    let mut entries = walker.entries;

    // Order entries topologically using Lockfile's deterministic DAG sort.
    let synthetic = Lockfile::new(
        entries
            .values()
            .map(|e| LockedPackage {
                name: e.name.clone(),
                version: e.version.clone(),
                source: format!("{}.{}.csxxpkg", e.name, e.version),
                sha256: e.sha256.clone(),
                dependencies: e
                    .dep_names
                    .iter()
                    .map(|dn| {
                        let target = &entries[&dn.to_ascii_lowercase()];
                        format_dep_ref(&target.name, &target.version)
                    })
                    .collect(),
            })
            .collect(),
    )?;

    let mut all_files = Vec::new();
    for pkg in synthetic.topological_order()? {
        if let Some(entry) = entries.remove(&pkg.name.to_ascii_lowercase()) {
            all_files.push(entry.files);
        }
    }
    Ok(all_files)
}

fn resolve_full_graph(
    project_dir: &Path,
    manifest_registry: Option<&str>,
    cli_registry: Option<&str>,
    declared: &[DeclaredPackage],
    mut prefetched: PrefetchedMap,
) -> Result<(Lockfile, Vec<PendingArchive>)> {
    struct DirectLoaded {
        name: String,
        version: String,
        semver: SemVer,
        project_source: String,
        sha256: String,
        dep_names: Vec<String>,
        bytes: Vec<u8>,
        archive: Archive,
    }

    let mut direct_map: BTreeMap<String, DirectLoaded> = BTreeMap::new();
    let mut root_reqs: Vec<GraphConstraint> = Vec::new();
    let mut visiting = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn load_direct_recursive(
        project_dir: &Path,
        base_dir: &Path,
        at: &str,
        expected_name: &str,
        version_req: &str,
        raw_source: &str,
        expected_sha: &str,
        prefetched: &mut HashMap<String, (Vec<u8>, Archive)>,
        direct_map: &mut BTreeMap<String, DirectLoaded>,
        root_reqs: &mut Vec<GraphConstraint>,
        visiting: &mut Vec<String>,
    ) -> Result<()> {
        let key = expected_name.to_ascii_lowercase();
        if let Some(pos) = visiting.iter().position(|k| k == &key) {
            let mut chain = visiting[pos..].to_vec();
            chain.push(expected_name.to_owned());
            bail!("cyclic package dependency: {}", chain.join(" -> "));
        }
        if let Some(existing) = direct_map.get(&key) {
            ensure!(
                existing.sha256 == expected_sha,
                "{at}: conflicting package pins for '{expected_name}'"
            );
            let req = VersionReq::parse(version_req)?;
            ensure!(
                req.matches(&existing.semver),
                "{at}: conflicting package versions for '{expected_name}'"
            );
            return Ok(());
        }

        let (project_source, bytes, parent_dir) =
            read_direct_package_bytes(project_dir, base_dir, raw_source, expected_sha, prefetched)?;
        ensure!(
            hash(&bytes) == expected_sha,
            "package SHA-256 mismatch for '{expected_name}'"
        );
        let archive = Archive::decode(&bytes)?;
        let semver = SemVer::parse(&archive.version)?;
        let req = VersionReq::parse(version_req)?;
        ensure!(
            archive.name == expected_name && req.matches(&semver),
            "{at}: package name or version does not match the manifest"
        );

        visiting.push(key.clone());
        let mut dep_names = Vec::with_capacity(archive.dependencies.len());
        for adep in &archive.dependencies {
            dep_names.push(adep.name.clone());
            if let (Some(sub_src), Some(sub_sha)) = (&adep.source, &adep.sha256) {
                let next_base = parent_dir.as_deref().unwrap_or(project_dir);
                load_direct_recursive(
                    project_dir,
                    next_base,
                    at,
                    &adep.name,
                    &adep.version,
                    sub_src,
                    sub_sha,
                    prefetched,
                    direct_map,
                    root_reqs,
                    visiting,
                )?;
            } else {
                root_reqs.push(GraphConstraint {
                    requester: format!("{} {}", archive.name, archive.version),
                    name: adep.name.clone(),
                    req: VersionReq::parse(&adep.version)?,
                    sha256: adep.sha256.clone(),
                });
            }
        }
        visiting.pop();

        direct_map.insert(
            key,
            DirectLoaded {
                name: archive.name.clone(),
                version: archive.version.clone(),
                semver,
                project_source,
                sha256: expected_sha.to_owned(),
                dep_names,
                bytes,
                archive,
            },
        );
        Ok(())
    }

    for item in declared {
        let dep = &item.dependency;
        if let (Some(source), Some(sha256)) = (&dep.source, &dep.sha256) {
            load_direct_recursive(
                project_dir,
                &item.declaring_dir,
                &item.at,
                &dep.name,
                &dep.version,
                source,
                sha256,
                &mut prefetched,
                &mut direct_map,
                &mut root_reqs,
                &mut visiting,
            )?;
        } else {
            root_reqs.push(GraphConstraint {
                requester: "project manifest".into(),
                name: dep.name.clone(),
                req: VersionReq::parse(&dep.version)?,
                sha256: dep.sha256.clone(),
            });
        }
    }

    let mut locked_packages = Vec::new();
    let mut to_store = Vec::new();
    let mut resolved_versions: HashMap<String, (String, String)> = HashMap::new();

    for (key, d) in &direct_map {
        resolved_versions.insert(key.clone(), (d.name.clone(), d.version.clone()));
    }

    if !root_reqs.is_empty() {
        let loc = RegistryLocation::discover(cli_registry, manifest_registry, project_dir)?
            .context(
                "no package registry configured; pass --registry, set <PackageRegistry> in .csxxproj, or set CSXX_REGISTRY",
            )?;
        let registry = Registry::load(&loc)?;

        let pinned_nodes: BTreeMap<String, PinnedNode> = direct_map
            .iter()
            .map(|(k, d)| {
                (
                    k.clone(),
                    PinnedNode {
                        name: d.name.clone(),
                        semver: d.semver.clone(),
                        sha256: d.sha256.clone(),
                        dep_names: d.dep_names.clone(),
                    },
                )
            })
            .collect();

        let mut extra_deps: HashMap<(String, String), Vec<RegistryDep>> = HashMap::new();
        let mut fetched_cache: HashMap<String, (String, PendingArchive)> = HashMap::new();

        let solved = loop {
            let candidate_graph =
                solve_registry_graph(&registry, &pinned_nodes, &root_reqs, &extra_deps)?;
            let mut discovered_extra = false;

            for choice in candidate_graph.values() {
                if !fetched_cache.contains_key(&choice.sha256) {
                    let (proj_source, local_path) = choice.source.to_project_source(project_dir)?;
                    let bytes = read_or_fetch_registry_pkg(
                        project_dir,
                        &proj_source,
                        local_path.as_deref(),
                        &choice.sha256,
                        &mut prefetched,
                    )?;
                    let archive = verify_archive_bytes(
                        &choice.name,
                        &choice.version,
                        &choice.sha256,
                        &bytes,
                    )?;
                    fetched_cache.insert(
                        choice.sha256.clone(),
                        (
                            proj_source,
                            PendingArchive {
                                sha256: choice.sha256.clone(),
                                bytes,
                                archive,
                            },
                        ),
                    );
                }
                let (_, pending) = &fetched_cache[&choice.sha256];
                for adep in &pending.archive.dependencies {
                    if !choice
                        .dep_names
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&adep.name))
                    {
                        extra_deps
                            .entry((choice.name.to_ascii_lowercase(), choice.version.clone()))
                            .or_default()
                            .push(RegistryDep {
                                name: adep.name.clone(),
                                req: VersionReq::parse(&adep.version)?,
                            });
                        discovered_extra = true;
                    }
                }
            }

            if !discovered_extra {
                break candidate_graph;
            }
        };

        for (key, choice) in &solved {
            resolved_versions.insert(key.clone(), (choice.name.clone(), choice.version.clone()));
        }

        // Verify archive range dependencies against final selected versions.
        for choice in solved.values() {
            let (proj_source, pending) = fetched_cache
                .remove(&choice.sha256)
                .expect("verified archive in cache");
            for adep in &pending.archive.dependencies {
                if adep.sha256.is_none() {
                    let (_, target_ver) = &resolved_versions[&adep.name.to_ascii_lowercase()];
                    let req = VersionReq::parse(&adep.version)?;
                    let target_semver = SemVer::parse(target_ver)?;
                    ensure!(
                        req.matches(&target_semver),
                        "package '{} {}' requires '{} {}', but '{}' resolved",
                        choice.name,
                        choice.version,
                        adep.name,
                        adep.version,
                        target_ver
                    );
                }
            }
            let dependencies: Vec<String> = choice
                .dep_names
                .iter()
                .map(|dn| {
                    let (canon_name, ver) = &resolved_versions[&dn.to_ascii_lowercase()];
                    format_dep_ref(canon_name, ver)
                })
                .collect();
            locked_packages.push(LockedPackage {
                name: choice.name.clone(),
                version: choice.version.clone(),
                source: proj_source,
                sha256: choice.sha256.clone(),
                dependencies,
            });
            to_store.push(pending);
        }
    }

    for (_, d) in direct_map {
        let dependencies: Vec<String> = d
            .dep_names
            .iter()
            .map(|dn| {
                let (canon_name, ver) = &resolved_versions[&dn.to_ascii_lowercase()];
                format_dep_ref(canon_name, ver)
            })
            .collect();
        locked_packages.push(LockedPackage {
            name: d.name,
            version: d.version,
            source: d.project_source,
            sha256: d.sha256.clone(),
            dependencies,
        });
        to_store.push(PendingArchive {
            sha256: d.sha256,
            bytes: d.bytes,
            archive: d.archive,
        });
    }

    let lockfile = Lockfile::new(locked_packages)?;
    Ok((lockfile, to_store))
}

fn read_direct_package_bytes(
    project_dir: &Path,
    base_dir: &Path,
    raw_source: &str,
    expected_sha: &str,
    prefetched: &mut PrefetchedMap,
) -> Result<(String, Vec<u8>, Option<PathBuf>)> {
    validate_source(raw_source)?;
    if raw_source.starts_with("https://") {
        if let Some((bytes, _)) = prefetched.remove(expected_sha) {
            return Ok((raw_source.to_owned(), bytes, None));
        }
        let cached = project_dir
            .join("obj/packages")
            .join(expected_sha)
            .join("archive.csxxpkg");
        if cached.is_file()
            && let Ok(bytes) = read(&cached)
            && hash(&bytes) == expected_sha
        {
            return Ok((raw_source.to_owned(), bytes, None));
        }
        let bytes = download_https(raw_source)?;
        return Ok((raw_source.to_owned(), bytes, None));
    }

    // Try resolving local path relative to base_dir, project_dir, or sibling filename in base_dir.
    let mut candidates = vec![base_dir.join(raw_source)];
    if base_dir != project_dir {
        candidates.push(project_dir.join(raw_source));
    }
    if let Some(fname) = Path::new(raw_source).file_name() {
        candidates.push(base_dir.join(fname));
    }

    for candidate in &candidates {
        if fs::symlink_metadata(candidate).is_ok_and(|m| m.is_file()) {
            let proj_rel =
                relative_include(&project_dir.canonicalize()?, &candidate.canonicalize()?)?;
            let parent = candidate.parent().map(Path::to_owned);
            let bytes = if let Some((b, _)) = prefetched.remove(expected_sha) {
                b
            } else {
                read(candidate)?
            };
            if candidate == &candidates[0] || hash(&bytes) == expected_sha {
                return Ok((proj_rel, bytes, parent));
            }
        }
    }

    // Fallback to already-cached archive in obj/packages/<sha> if the original external file was moved.
    let cached = project_dir
        .join("obj/packages")
        .join(expected_sha)
        .join("archive.csxxpkg");
    if cached.is_file()
        && let Ok(bytes) = read(&cached)
        && hash(&bytes) == expected_sha
    {
        return Ok((raw_source.to_owned(), bytes, None));
    }

    let bytes = read(&base_dir.join(raw_source))?;
    Ok((raw_source.to_owned(), bytes, None))
}

fn read_or_fetch_registry_pkg(
    project_dir: &Path,
    proj_source: &str,
    local_path: Option<&Path>,
    expected_sha: &str,
    prefetched: &mut PrefetchedMap,
) -> Result<Vec<u8>> {
    if let Some((bytes, _)) = prefetched.remove(expected_sha) {
        return Ok(bytes);
    }
    if let Some(path) = local_path {
        return read(path);
    }
    let cached = project_dir
        .join("obj/packages")
        .join(expected_sha)
        .join("archive.csxxpkg");
    if cached.is_file()
        && let Ok(bytes) = read(&cached)
        && hash(&bytes) == expected_sha
    {
        return Ok(bytes);
    }
    fetch(project_dir, proj_source)
}
