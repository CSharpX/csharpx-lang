//! Central package registry index loading and SemVer transitive dependency solver.
use super::{
    archive::{validate_name, validate_version},
    digest, download_https, read,
    semver::{SemVer, VersionReq},
    validate_source,
};
use crate::project::relative_include;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

const MAX_SOLVER_STEPS: usize = 20_000;

#[derive(Clone, Debug)]
pub(crate) enum RegistryLocation {
    Local {
        index_path: PathBuf,
        base_dir: PathBuf,
    },
    Https {
        index_url: String,
        base_url: String,
    },
}

impl RegistryLocation {
    pub fn discover(
        cli_registry: Option<&str>,
        manifest_registry: Option<&str>,
        project_dir: &Path,
    ) -> Result<Option<Self>> {
        if let Some(raw) = cli_registry {
            let cwd = env::current_dir().context("cannot determine current directory")?;
            return Self::parse(raw, &cwd).map(Some);
        }
        if let Some(raw) = manifest_registry {
            return Self::parse(raw, project_dir).map(Some);
        }
        if let Ok(env_val) = env::var("CSXX_REGISTRY") {
            let trimmed = env_val.trim();
            if !trimmed.is_empty() {
                let cwd = env::current_dir().context("cannot determine current directory")?;
                return Self::parse(trimmed, &cwd).map(Some);
            }
        }
        Ok(None)
    }

    pub fn parse(raw: &str, relative_to: &Path) -> Result<Self> {
        let raw = raw.trim();
        ensure!(
            !raw.is_empty() && !raw.chars().any(char::is_control),
            "invalid package registry location"
        );
        if raw.contains("://") {
            let rest = raw
                .strip_prefix("https://")
                .context("package registry URL must use https://")?;
            ensure!(
                !rest.is_empty() && !rest.contains(['\\', '?', '#', ' ']),
                "use a public HTTPS registry URL without query or fragment"
            );
            let authority = rest.split('/').next().unwrap_or_default();
            ensure!(
                !authority.is_empty() && !authority.contains('@'),
                "use a public HTTPS registry URL without credentials"
            );
            let (index_url, base_url) = if rest.contains('/') && raw.ends_with(".json") {
                let slash = raw.rfind('/').unwrap();
                (raw.to_owned(), raw[..=slash].to_owned())
            } else if raw.ends_with('/') {
                (format!("{raw}index.json"), raw.to_owned())
            } else {
                (format!("{raw}/index.json"), format!("{raw}/"))
            };
            return Ok(Self::Https {
                index_url,
                base_url,
            });
        }

        let candidate = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            relative_to.join(raw)
        };
        let meta = fs::metadata(&candidate).with_context(|| {
            format!("cannot inspect package registry at {}", candidate.display())
        })?;
        let (index_path, base_dir) = if meta.is_dir() {
            (candidate.join("index.json"), candidate)
        } else {
            let parent = candidate
                .parent()
                .context("invalid registry index path")?
                .to_owned();
            (candidate, parent)
        };
        ensure!(
            fs::symlink_metadata(&index_path)
                .with_context(|| format!("missing registry index at {}", index_path.display()))?
                .is_file(),
            "expected a regular file for registry index at {}",
            index_path.display()
        );
        Ok(Self::Local {
            index_path,
            base_dir,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RegistrySource {
    Local(PathBuf),
    Https(String),
}

impl RegistrySource {
    pub fn to_project_source(&self, project_dir: &Path) -> Result<(String, Option<PathBuf>)> {
        match self {
            Self::Https(url) => Ok((url.clone(), None)),
            Self::Local(path) => {
                ensure!(
                    fs::symlink_metadata(path)
                        .with_context(|| format!("missing registry package at {}", path.display()))?
                        .is_file(),
                    "expected a regular .csxxpkg file at {}",
                    path.display()
                );
                let rel = relative_include(&project_dir.canonicalize()?, &path.canonicalize()?)?;
                validate_source(&rel)?;
                Ok((rel, Some(path.clone())))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RegistryDep {
    pub name: String,
    pub req: VersionReq,
}

#[derive(Clone, Debug)]
pub(crate) struct RegistryEntry {
    pub version: String,
    pub semver: SemVer,
    pub source: RegistrySource,
    pub sha256: String,
    pub dependencies: Vec<RegistryDep>,
}

#[derive(Clone, Debug)]
pub(crate) struct RegistryPackage {
    pub name: String,
    /// Sorted from highest SemVer precedence to lowest.
    pub entries: Vec<RegistryEntry>,
}

#[derive(Clone, Debug)]
pub(crate) struct Registry {
    packages: BTreeMap<String, RegistryPackage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndex {
    format: u32,
    packages: BTreeMap<String, Vec<RawEntry>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    version: String,
    source: String,
    sha256: String,
    #[serde(default)]
    dependencies: Vec<RawDep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDep {
    name: String,
    version: String,
}

fn resolve_https_source(base_url: &str, rel_or_url: &str) -> Result<String> {
    if rel_or_url.starts_with("https://") {
        validate_source(rel_or_url)?;
        return Ok(rel_or_url.to_owned());
    }
    ensure!(
        !rel_or_url.contains("://")
            && !rel_or_url.starts_with('/')
            && !rel_or_url.contains(['\\', '?', '#', ' '])
            && !rel_or_url.chars().any(char::is_control),
        "invalid relative package source '{rel_or_url}' in HTTPS registry"
    );
    let without_scheme = base_url
        .strip_prefix("https://")
        .context("expected https:// base URL")?;
    let (authority, base_path) = without_scheme
        .split_once('/')
        .unwrap_or((without_scheme, ""));
    let mut segments: Vec<&str> = base_path.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel_or_url.split('/') {
        match seg {
            "" | "." => bail!("invalid relative package source '{rel_or_url}' in HTTPS registry"),
            ".." => {
                ensure!(
                    segments.pop().is_some(),
                    "package source '{rel_or_url}' escapes HTTPS registry root"
                );
            }
            part => segments.push(part),
        }
    }
    let resolved = format!("https://{authority}/{}", segments.join("/"));
    validate_source(&resolved)?;
    Ok(resolved)
}

fn resolve_local_source(base_dir: &Path, rel_or_url: &str) -> Result<RegistrySource> {
    if rel_or_url.starts_with("https://") {
        validate_source(rel_or_url)?;
        return Ok(RegistrySource::Https(rel_or_url.to_owned()));
    }
    validate_source(rel_or_url)?;
    Ok(RegistrySource::Local(base_dir.join(rel_or_url)))
}

impl Registry {
    pub fn load(location: &RegistryLocation) -> Result<Self> {
        let bytes = match location {
            RegistryLocation::Local { index_path, .. } => {
                read(index_path).with_context(|| format!("reading {}", index_path.display()))?
            }
            RegistryLocation::Https { index_url, .. } => download_https(index_url)
                .with_context(|| format!("downloading registry index {index_url}"))?,
        };
        Self::from_bytes(&bytes, location)
    }

    fn from_bytes(bytes: &[u8], location: &RegistryLocation) -> Result<Self> {
        let raw: RawIndex = serde_json::from_slice(bytes).context("invalid registry index JSON")?;
        ensure!(
            raw.format == 1,
            "unsupported package registry format {}",
            raw.format
        );
        let mut packages = BTreeMap::new();
        for (pkg_name, raw_entries) in raw.packages {
            validate_name(&pkg_name)?;
            let key = pkg_name.to_ascii_lowercase();
            ensure!(
                !packages.contains_key(&key),
                "duplicate package '{}' in registry index",
                pkg_name
            );
            let mut seen_versions = HashSet::new();
            let mut entries = Vec::with_capacity(raw_entries.len());
            for raw_entry in raw_entries {
                validate_version(&raw_entry.version)?;
                let semver = SemVer::parse(&raw_entry.version)?;
                ensure!(
                    seen_versions.insert(raw_entry.version.clone()),
                    "duplicate version '{}' for package '{}' in registry index",
                    raw_entry.version,
                    pkg_name
                );
                let sha256 = digest(&raw_entry.sha256)?;
                let source = match location {
                    RegistryLocation::Local { base_dir, .. } => {
                        resolve_local_source(base_dir, &raw_entry.source)?
                    }
                    RegistryLocation::Https { base_url, .. } => {
                        RegistrySource::Https(resolve_https_source(base_url, &raw_entry.source)?)
                    }
                };
                let mut seen_deps = HashSet::new();
                let mut dependencies = Vec::with_capacity(raw_entry.dependencies.len());
                for dep in raw_entry.dependencies {
                    validate_name(&dep.name)?;
                    ensure!(
                        seen_deps.insert(dep.name.to_ascii_lowercase()),
                        "duplicate dependency '{}' on '{} {}' in registry index",
                        dep.name,
                        pkg_name,
                        raw_entry.version
                    );
                    let req = VersionReq::parse(&dep.version)?;
                    dependencies.push(RegistryDep {
                        name: dep.name,
                        req,
                    });
                }
                entries.push(RegistryEntry {
                    version: raw_entry.version,
                    semver,
                    source,
                    sha256,
                    dependencies,
                });
            }
            entries.sort_unstable_by(|a, b| b.semver.cmp(&a.semver));
            packages.insert(
                key,
                RegistryPackage {
                    name: pkg_name,
                    entries,
                },
            );
        }
        Ok(Self { packages })
    }

    pub fn highest_stable(&self, name: &str) -> Result<(String, SemVer)> {
        validate_name(name)?;
        let Some(pkg) = self.packages.get(&name.to_ascii_lowercase()) else {
            bail!("package '{name}' was not found in registry");
        };
        ensure!(
            pkg.name == name,
            "package name casing mismatch: requested '{name}', registry has '{}'",
            pkg.name
        );
        let Some(entry) = pkg.entries.iter().find(|e| !e.semver.is_prerelease()) else {
            bail!("package '{name}' has no non-prerelease versions in registry; specify --version");
        };
        Ok((pkg.name.clone(), entry.semver.clone()))
    }

    pub fn lookup_exact(&self, name: &str, version: &str) -> Option<&RegistryEntry> {
        let pkg = self.packages.get(&name.to_ascii_lowercase())?;
        if pkg.name != name {
            return None;
        }
        pkg.entries.iter().find(|e| e.version == version)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PinnedNode {
    pub name: String,
    pub semver: SemVer,
    pub sha256: String,
    pub dep_names: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct GraphConstraint {
    pub requester: String,
    pub name: String,
    pub req: VersionReq,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedChoice {
    pub name: String,
    pub version: String,
    pub source: RegistrySource,
    pub sha256: String,
    pub dep_names: Vec<String>,
}

#[derive(Clone)]
enum Selected<'a> {
    Pinned(&'a PinnedNode),
    Registry(&'a RegistryPackage, &'a RegistryEntry),
}

impl<'a> Selected<'a> {
    fn name(&self) -> &'a str {
        match self {
            Self::Pinned(p) => &p.name,
            Self::Registry(pkg, _) => &pkg.name,
        }
    }

    fn semver(&self) -> &'a SemVer {
        match self {
            Self::Pinned(p) => &p.semver,
            Self::Registry(_, e) => &e.semver,
        }
    }

    fn sha256(&self) -> &'a str {
        match self {
            Self::Pinned(p) => &p.sha256,
            Self::Registry(_, e) => &e.sha256,
        }
    }

    fn dep_keys(&self, extra_deps: &HashMap<(String, String), Vec<RegistryDep>>) -> Vec<String> {
        match self {
            Self::Pinned(p) => p.dep_names.iter().map(|n| n.to_ascii_lowercase()).collect(),
            Self::Registry(pkg, entry) => {
                let mut keys: Vec<String> = entry
                    .dependencies
                    .iter()
                    .map(|d| d.name.to_ascii_lowercase())
                    .collect();
                if let Some(extras) =
                    extra_deps.get(&(pkg.name.to_ascii_lowercase(), entry.version.clone()))
                {
                    for d in extras {
                        let k = d.name.to_ascii_lowercase();
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                }
                keys
            }
        }
    }
}

pub(crate) fn solve_registry_graph(
    registry: &Registry,
    pinned: &BTreeMap<String, PinnedNode>,
    root_reqs: &[GraphConstraint],
    extra_deps: &HashMap<(String, String), Vec<RegistryDep>>,
) -> Result<BTreeMap<String, ResolvedChoice>> {
    struct Solver<'a> {
        registry: &'a Registry,
        root_reqs: &'a [GraphConstraint],
        extra_deps: &'a HashMap<(String, String), Vec<RegistryDep>>,
        steps: usize,
        last_cycle: Option<String>,
        best_conflict: Option<(usize, String)>,
    }

    impl<'a> Solver<'a> {
        fn record_conflict(&mut self, depth: usize, msg: String) {
            if self
                .best_conflict
                .as_ref()
                .is_none_or(|(best_depth, _)| depth >= *best_depth)
            {
                self.best_conflict = Some((depth, msg));
            }
        }

        fn active_constraints(
            &self,
            selected: &BTreeMap<String, Selected<'a>>,
        ) -> Vec<GraphConstraint> {
            let mut all = self.root_reqs.to_vec();
            for sel in selected.values() {
                if let Selected::Registry(pkg, entry) = sel {
                    let requester = format!("{} {}", pkg.name, entry.version);
                    let mut seen = HashSet::new();
                    for dep in &entry.dependencies {
                        seen.insert(dep.name.to_ascii_lowercase());
                        all.push(GraphConstraint {
                            requester: requester.clone(),
                            name: dep.name.clone(),
                            req: dep.req.clone(),
                            sha256: None,
                        });
                    }
                    if let Some(extras) = self
                        .extra_deps
                        .get(&(pkg.name.to_ascii_lowercase(), entry.version.clone()))
                    {
                        for dep in extras {
                            if seen.insert(dep.name.to_ascii_lowercase()) {
                                all.push(GraphConstraint {
                                    requester: requester.clone(),
                                    name: dep.name.clone(),
                                    req: dep.req.clone(),
                                    sha256: None,
                                });
                            }
                        }
                    }
                }
            }
            all
        }

        fn detect_cycle(&self, selected: &BTreeMap<String, Selected<'a>>) -> Option<String> {
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Color {
                White,
                Gray,
                Black,
            }

            fn dfs<'b>(
                key: &'b str,
                selected: &'b BTreeMap<String, Selected<'b>>,
                extra_deps: &HashMap<(String, String), Vec<RegistryDep>>,
                colors: &mut HashMap<&'b str, Color>,
                path: &mut Vec<&'b str>,
            ) -> Option<String> {
                colors.insert(key, Color::Gray);
                let node = &selected[key];
                path.push(node.name());

                for dep_key in node.dep_keys(extra_deps) {
                    if dep_key == key {
                        return Some(format!("{} -> {}", node.name(), node.name()));
                    }
                    let Some((target_key, target_node)) = selected.get_key_value(&dep_key) else {
                        continue;
                    };
                    match colors
                        .get(target_key.as_str())
                        .copied()
                        .unwrap_or(Color::White)
                    {
                        Color::Gray => {
                            let start = path
                                .iter()
                                .position(|&n| n == target_node.name())
                                .unwrap_or(0);
                            let mut chain: Vec<&str> = path[start..].to_vec();
                            chain.push(target_node.name());
                            return Some(chain.join(" -> "));
                        }
                        Color::White => {
                            if let Some(cycle) =
                                dfs(target_key.as_str(), selected, extra_deps, colors, path)
                            {
                                return Some(cycle);
                            }
                        }
                        Color::Black => {}
                    }
                }

                path.pop();
                colors.insert(key, Color::Black);
                None
            }

            let mut colors = HashMap::with_capacity(selected.len());
            let mut path = Vec::new();
            for key in selected.keys() {
                // Also catch immediate self-dependency even if dep_keys contains self
                if colors.get(key.as_str()).copied().unwrap_or(Color::White) == Color::White
                    && let Some(cycle) = dfs(
                        key.as_str(),
                        selected,
                        self.extra_deps,
                        &mut colors,
                        &mut path,
                    )
                {
                    return Some(cycle);
                }
            }
            None
        }

        fn search(
            &mut self,
            depth: usize,
            selected: &mut BTreeMap<String, Selected<'a>>,
        ) -> Result<bool> {
            self.steps += 1;
            ensure!(
                self.steps <= MAX_SOLVER_STEPS,
                "dependency resolution exceeded step limit"
            );

            if let Some(cycle) = self.detect_cycle(selected) {
                self.last_cycle = Some(cycle);
                return Ok(false);
            }

            let constraints = self.active_constraints(selected);

            // Check that all currently selected packages satisfy all active constraints.
            for c in &constraints {
                let key = c.name.to_ascii_lowercase();
                if let Some(sel) = selected.get(&key) {
                    ensure!(
                        sel.name() == c.name,
                        "package name casing mismatch: '{}' vs '{}'",
                        c.name,
                        sel.name()
                    );
                    if !c.req.matches(sel.semver())
                        || c.sha256.as_deref().is_some_and(|s| s != sel.sha256())
                    {
                        let related: Vec<String> = constraints
                            .iter()
                            .filter(|r| r.name.eq_ignore_ascii_case(&c.name))
                            .map(|r| format!("{} requires '{}'", r.requester, r.req))
                            .collect();
                        self.record_conflict(
                            depth,
                            format!(
                                "version conflict for package '{}': {}",
                                sel.name(),
                                related.join(", ")
                            ),
                        );
                        return Ok(false);
                    }
                }
            }

            // Pick next unselected package (preserving discovery order so direct deps resolve first).
            let next_name = constraints
                .iter()
                .find(|c| !selected.contains_key(&c.name.to_ascii_lowercase()))
                .map(|c| c.name.clone());

            let Some(pkg_name) = next_name else {
                return Ok(true);
            };
            let key = pkg_name.to_ascii_lowercase();
            let Some(reg_pkg) = self.registry.packages.get(&key) else {
                bail!("package '{pkg_name}' was not found in registry");
            };
            ensure!(
                reg_pkg.name == pkg_name,
                "package name casing mismatch: requested '{pkg_name}', registry has '{}'",
                reg_pkg.name
            );

            let reqs_for_key: Vec<&GraphConstraint> = constraints
                .iter()
                .filter(|c| c.name.eq_ignore_ascii_case(&pkg_name))
                .collect();
            for r in &reqs_for_key {
                ensure!(
                    r.name == reg_pkg.name,
                    "package name casing mismatch: '{}' requires '{}', registry has '{}'",
                    r.requester,
                    r.name,
                    reg_pkg.name
                );
            }

            let candidates: Vec<&RegistryEntry> = reg_pkg
                .entries
                .iter()
                .filter(|entry| {
                    // Self-dependency check before even recursing
                    reqs_for_key.iter().all(|r| {
                        r.req.matches(&entry.semver)
                            && r.sha256.as_deref().is_none_or(|s| s == entry.sha256)
                    })
                })
                .collect();

            if candidates.is_empty() {
                let available = if reg_pkg.entries.is_empty() {
                    "none".to_owned()
                } else {
                    reg_pkg
                        .entries
                        .iter()
                        .map(|e| e.version.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let msg = if reqs_for_key.len() > 1 {
                    let details: Vec<String> = reqs_for_key
                        .iter()
                        .map(|r| format!("{} requires '{}'", r.requester, r.req))
                        .collect();
                    format!(
                        "version conflict for package '{}': {} (available: {available})",
                        reg_pkg.name,
                        details.join(", ")
                    )
                } else {
                    let r = reqs_for_key[0];
                    format!(
                        "no version of package '{}' matches '{}' required by {} (available: {available})",
                        reg_pkg.name, r.req, r.requester
                    )
                };
                self.record_conflict(depth, msg);
                return Ok(false);
            }

            for entry in candidates {
                selected.insert(key.clone(), Selected::Registry(reg_pkg, entry));
                if self.search(depth + 1, selected)? {
                    return Ok(true);
                }
                selected.remove(&key);
            }
            Ok(false)
        }
    }

    let mut selected: BTreeMap<String, Selected<'_>> = BTreeMap::new();
    for (k, p) in pinned {
        selected.insert(k.clone(), Selected::Pinned(p));
    }

    let mut solver = Solver {
        registry,
        root_reqs,
        extra_deps,
        steps: 0,
        last_cycle: None,
        best_conflict: None,
    };

    if !solver.search(0, &mut selected)? {
        if let Some((_, conflict)) = solver.best_conflict {
            bail!("{conflict}");
        }
        if let Some(cycle) = solver.last_cycle {
            bail!("cyclic package dependency: {cycle}");
        }
        bail!("unable to resolve package dependency graph");
    }

    let mut out = BTreeMap::new();
    for (key, sel) in &selected {
        if let Selected::Registry(pkg, entry) = sel {
            let mut dep_names: Vec<String> =
                entry.dependencies.iter().map(|d| d.name.clone()).collect();
            if let Some(extras) =
                extra_deps.get(&(pkg.name.to_ascii_lowercase(), entry.version.clone()))
            {
                for d in extras {
                    if !dep_names.iter().any(|n| n.eq_ignore_ascii_case(&d.name)) {
                        dep_names.push(d.name.clone());
                    }
                }
            }
            dep_names.sort_unstable();
            out.insert(
                key.clone(),
                ResolvedChoice {
                    name: pkg.name.clone(),
                    version: entry.version.clone(),
                    source: entry.source.clone(),
                    sha256: entry.sha256.clone(),
                    dep_names,
                },
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mock_registry(data: serde_json::Value) -> Result<Registry> {
        let loc = RegistryLocation::Https {
            index_url: "https://example.com/reg/index.json".into(),
            base_url: "https://example.com/reg/".into(),
        };
        Registry::from_bytes(&serde_json::to_vec(&data)?, &loc)
    }

    #[test]
    fn resolves_diamond_unification_and_backtracking() -> Result<()> {
        let h = "a".repeat(64);
        let reg = mock_registry(json!({
            "format": 1,
            "packages": {
                "B": [{
                    "version": "1.0.0",
                    "source": "pkgs/B.1.0.0.csxxpkg",
                    "sha256": h,
                    "dependencies": [{ "name": "D", "version": "^1.0.0" }]
                }],
                "C": [{
                    "version": "1.0.0",
                    "source": "pkgs/C.1.0.0.csxxpkg",
                    "sha256": h,
                    "dependencies": [{ "name": "D", "version": ">=1.1.0, <2.0.0" }]
                }],
                "D": [
                    { "version": "1.0.0", "source": "pkgs/D.1.0.0.csxxpkg", "sha256": h, "dependencies": [] },
                    { "version": "1.2.0", "source": "pkgs/D.1.2.0.csxxpkg", "sha256": h, "dependencies": [] },
                    { "version": "2.0.0", "source": "pkgs/D.2.0.0.csxxpkg", "sha256": h, "dependencies": [] }
                ]
            }
        }))?;
        let roots = vec![
            GraphConstraint {
                requester: "App".into(),
                name: "B".into(),
                req: VersionReq::parse("^1.0.0")?,
                sha256: None,
            },
            GraphConstraint {
                requester: "App".into(),
                name: "C".into(),
                req: VersionReq::parse("^1.0.0")?,
                sha256: None,
            },
        ];
        let solved = solve_registry_graph(&reg, &BTreeMap::new(), &roots, &HashMap::new())?;
        assert_eq!(solved["d"].version, "1.2.0");
        assert_eq!(
            solved["d"].source,
            RegistrySource::Https("https://example.com/reg/pkgs/D.1.2.0.csxxpkg".into())
        );
        Ok(())
    }

    #[test]
    fn reports_incompatible_diamond_conflicts_and_cycles() -> Result<()> {
        let h = "a".repeat(64);
        let reg = mock_registry(json!({
            "format": 1,
            "packages": {
                "B": [{
                    "version": "1.0.0",
                    "source": "pkgs/B.1.0.0.csxxpkg",
                    "sha256": h,
                    "dependencies": [{ "name": "D", "version": "^1.0.0" }]
                }],
                "C": [{
                    "version": "1.0.0",
                    "source": "pkgs/C.1.0.0.csxxpkg",
                    "sha256": h,
                    "dependencies": [{ "name": "D", "version": "^2.0.0" }]
                }],
                "D": [
                    { "version": "1.2.0", "source": "pkgs/D.1.2.0.csxxpkg", "sha256": h, "dependencies": [] },
                    { "version": "2.0.0", "source": "pkgs/D.2.0.0.csxxpkg", "sha256": h, "dependencies": [] }
                ],
                "CycleA": [{
                    "version": "1.0.0",
                    "source": "pkgs/CycleA.1.0.0.csxxpkg",
                    "sha256": h,
                    "dependencies": [{ "name": "CycleB", "version": "^1.0.0" }]
                }],
                "CycleB": [{
                    "version": "1.0.0",
                    "source": "pkgs/CycleB.1.0.0.csxxpkg",
                    "sha256": h,
                    "dependencies": [{ "name": "CycleA", "version": "^1.0.0" }]
                }]
            }
        }))?;
        let conflict_roots = vec![
            GraphConstraint {
                requester: "App".into(),
                name: "B".into(),
                req: VersionReq::parse("^1.0.0")?,
                sha256: None,
            },
            GraphConstraint {
                requester: "App".into(),
                name: "C".into(),
                req: VersionReq::parse("^1.0.0")?,
                sha256: None,
            },
        ];
        let err = solve_registry_graph(&reg, &BTreeMap::new(), &conflict_roots, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("version conflict for package 'D'"), "{err}");

        let cycle_roots = vec![GraphConstraint {
            requester: "App".into(),
            name: "CycleA".into(),
            req: VersionReq::parse("^1.0.0")?,
            sha256: None,
        }];
        let cycle_err = solve_registry_graph(&reg, &BTreeMap::new(), &cycle_roots, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(
            cycle_err.contains("cyclic package dependency"),
            "{cycle_err}"
        );
        Ok(())
    }
}
