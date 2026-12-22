//! Deterministic `csxx.lock` lockfile serialization, verification, and DAG ordering.
use super::{
    Archive, DeclaredPackage,
    archive::{validate_name, validate_version},
    digest,
    semver::{SemVer, VersionReq},
    validate_source,
};
use crate::project::relative_include;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    io::Write,
    path::Path,
};
use tempfile::NamedTempFile;

pub(crate) const LOCKFILE_NAME: &str = "csxx.lock";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lockfile {
    pub format: u32,
    pub packages: Vec<LockedPackage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockedPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    pub sha256: String,
    pub dependencies: Vec<String>,
}

pub(crate) fn parse_dep_ref(value: &str) -> Result<(&str, &str)> {
    let (name, version) = value
        .split_once('@')
        .with_context(|| format!("invalid lockfile dependency '{value}', expected Name@Version"))?;
    validate_name(name)?;
    validate_version(version)?;
    Ok((name, version))
}

pub(crate) fn format_dep_ref(name: &str, version: &str) -> String {
    format!("{name}@{version}")
}

fn count_colons(bytes: &[u8]) -> usize {
    let mut colons = 0;
    let mut quoted = false;
    let mut input = bytes.iter().copied();
    while let Some(byte) = input.next() {
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                input.next();
            }
            b':' if !quoted => colons += 1,
            _ => {}
        }
    }
    colons
}

impl Lockfile {
    pub fn new(mut packages: Vec<LockedPackage>) -> Result<Self> {
        for pkg in &mut packages {
            pkg.dependencies.sort_unstable();
        }
        packages.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let lock = Self {
            format: 1,
            packages,
        };
        lock.validate()?;
        Ok(lock)
    }

    pub fn read(path: &Path) -> Result<Self> {
        let bytes = super::read(path).with_context(|| format!("reading {}", path.display()))?;
        let colons = count_colons(&bytes);
        let lock: Self = serde_json::from_slice(&bytes)
            .with_context(|| format!("invalid lockfile JSON in {}", path.display()))?;
        ensure!(
            colons == 2 + 5 * lock.packages.len(),
            "duplicate or unexpected fields in {}",
            path.display()
        );
        lock.validate()
            .with_context(|| format!("invalid lockfile {}", path.display()))?;
        Ok(lock)
    }

    pub fn write(&self, project_dir: &Path) -> Result<()> {
        self.validate()?;
        let mut canonical = self.clone();
        for pkg in &mut canonical.packages {
            pkg.dependencies.sort_unstable();
        }
        canonical
            .packages
            .sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let mut text = serde_json::to_string_pretty(&canonical)?;
        text.push('\n');
        let dest = project_dir.join(LOCKFILE_NAME);
        if dest.is_file() && fs::read_to_string(&dest).ok().as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        let mut tmp = NamedTempFile::new_in(project_dir)?;
        tmp.write_all(text.as_bytes())?;
        tmp.persist(&dest)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.format == 1,
            "unsupported csxx.lock format {}",
            self.format
        );
        let mut by_key = HashMap::with_capacity(self.packages.len());
        for (idx, pkg) in self.packages.iter().enumerate() {
            validate_name(&pkg.name)?;
            validate_version(&pkg.version)?;
            SemVer::parse(&pkg.version)?;
            validate_source(&pkg.source)?;
            let normalized = digest(&pkg.sha256)?;
            ensure!(
                normalized == pkg.sha256,
                "expected lowercase 64-digit SHA-256 digest for '{}'",
                pkg.name
            );
            ensure!(
                by_key.insert(pkg.name.to_ascii_lowercase(), idx).is_none(),
                "duplicate package '{}' in csxx.lock",
                pkg.name
            );
        }
        for pkg in &self.packages {
            let mut seen_deps = HashSet::new();
            for dep_ref in &pkg.dependencies {
                let (dep_name, dep_ver) = parse_dep_ref(dep_ref)?;
                ensure!(
                    !dep_name.eq_ignore_ascii_case(&pkg.name),
                    "cyclic package dependency in csxx.lock: {} -> {}",
                    pkg.name,
                    dep_name
                );
                ensure!(
                    seen_deps.insert(dep_name.to_ascii_lowercase()),
                    "duplicate dependency '{}' on '{}' in csxx.lock",
                    dep_name,
                    pkg.name
                );
                let Some(&target_idx) = by_key.get(&dep_name.to_ascii_lowercase()) else {
                    bail!(
                        "missing dependency '{}' referenced by '{}' in csxx.lock",
                        dep_ref,
                        pkg.name
                    );
                };
                let target = &self.packages[target_idx];
                ensure!(
                    target.name == dep_name && target.version == dep_ver,
                    "dependency '{}' of '{}' does not match locked '{}@{}' in csxx.lock",
                    dep_ref,
                    pkg.name,
                    target.name,
                    target.version
                );
            }
        }
        self.topological_order()?;
        Ok(())
    }

    /// Returns all locked packages in deterministic topological order
    /// (dependencies before dependents, ties broken alphabetically by name).
    pub fn topological_order(&self) -> Result<Vec<&LockedPackage>> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum State {
            Unvisited,
            Visiting,
            Visited,
        }

        let mut index_by_key = HashMap::with_capacity(self.packages.len());
        let mut sorted_keys = BTreeMap::new();
        for (idx, pkg) in self.packages.iter().enumerate() {
            index_by_key.insert(pkg.name.to_ascii_lowercase(), idx);
            sorted_keys.insert(pkg.name.as_str(), idx);
        }

        let mut states = vec![State::Unvisited; self.packages.len()];
        let mut active_path: Vec<usize> = Vec::new();
        let mut ordered = Vec::with_capacity(self.packages.len());

        fn visit<'a>(
            idx: usize,
            packages: &'a [LockedPackage],
            index_by_key: &HashMap<String, usize>,
            states: &mut [State],
            active_path: &mut Vec<usize>,
            ordered: &mut Vec<&'a LockedPackage>,
        ) -> Result<()> {
            match states[idx] {
                State::Visited => return Ok(()),
                State::Visiting => {
                    let start = active_path.iter().position(|&i| i == idx).unwrap_or(0);
                    let mut chain: Vec<&str> = active_path[start..]
                        .iter()
                        .map(|&i| packages[i].name.as_str())
                        .collect();
                    chain.push(packages[idx].name.as_str());
                    bail!(
                        "cyclic package dependency in csxx.lock: {}",
                        chain.join(" -> ")
                    );
                }
                State::Unvisited => {}
            }
            states[idx] = State::Visiting;
            active_path.push(idx);

            let mut dep_indices: Vec<usize> = Vec::with_capacity(packages[idx].dependencies.len());
            for dep_ref in &packages[idx].dependencies {
                let (dep_name, _) = parse_dep_ref(dep_ref)?;
                let &dep_idx = index_by_key
                    .get(&dep_name.to_ascii_lowercase())
                    .with_context(|| format!("missing locked dependency '{dep_name}'"))?;
                dep_indices.push(dep_idx);
            }
            dep_indices.sort_unstable_by(|&a, &b| packages[a].name.cmp(&packages[b].name));

            for dep_idx in dep_indices {
                visit(
                    dep_idx,
                    packages,
                    index_by_key,
                    states,
                    active_path,
                    ordered,
                )?;
            }

            active_path.pop();
            states[idx] = State::Visited;
            ordered.push(&packages[idx]);
            Ok(())
        }

        for &idx in sorted_keys.values() {
            visit(
                idx,
                &self.packages,
                &index_by_key,
                &mut states,
                &mut active_path,
                &mut ordered,
            )?;
        }
        Ok(ordered)
    }

    pub fn verify_matches_manifest(
        &self,
        project_dir: &Path,
        declared: &[DeclaredPackage],
    ) -> Result<()> {
        let mut by_key = HashMap::with_capacity(self.packages.len());
        for (idx, pkg) in self.packages.iter().enumerate() {
            by_key.insert(pkg.name.to_ascii_lowercase(), idx);
        }

        let mut queue = VecDeque::new();
        let mut reachable = HashSet::new();

        for item in declared {
            let dep = &item.dependency;
            let key = dep.name.to_ascii_lowercase();
            let Some(&idx) = by_key.get(&key) else {
                bail!(
                    "csxx.lock is out of sync with manifest: missing package '{}'",
                    dep.name
                );
            };
            let locked = &self.packages[idx];
            ensure!(
                locked.name == dep.name,
                "csxx.lock is out of sync with manifest: package name '{}' does not match '{}'",
                locked.name,
                dep.name
            );
            let req = VersionReq::parse(&dep.version)?;
            let locked_ver = SemVer::parse(&locked.version)?;
            ensure!(
                req.matches(&locked_ver),
                "csxx.lock is out of sync with manifest: locked version {} of '{}' does not satisfy '{}'",
                locked.version,
                locked.name,
                dep.version
            );
            if let Some(expected_sha) = &dep.sha256 {
                ensure!(
                    &locked.sha256 == expected_sha,
                    "csxx.lock is out of sync with manifest: SHA-256 mismatch for '{}'",
                    locked.name
                );
            }
            if let Some(expected_source) = &dep.source
                && !sources_match(
                    project_dir,
                    &locked.source,
                    &item.declaring_dir,
                    expected_source,
                )?
            {
                bail!(
                    "csxx.lock is out of sync with manifest: source '{}' for '{}' does not match '{}'",
                    locked.source,
                    locked.name,
                    expected_source
                );
            }
            if reachable.insert(idx) {
                queue.push_back(idx);
            }
        }

        while let Some(idx) = queue.pop_front() {
            for dep_ref in &self.packages[idx].dependencies {
                let (dep_name, _) = parse_dep_ref(dep_ref)?;
                if let Some(&dep_idx) = by_key.get(&dep_name.to_ascii_lowercase())
                    && reachable.insert(dep_idx)
                {
                    queue.push_back(dep_idx);
                }
            }
        }

        if reachable.len() != self.packages.len() {
            for (idx, pkg) in self.packages.iter().enumerate() {
                if !reachable.contains(&idx) {
                    bail!(
                        "csxx.lock is out of sync with manifest: unused package '{}'",
                        pkg.name
                    );
                }
            }
        }
        Ok(())
    }

    pub fn verify_archive_dependencies(
        &self,
        locked: &LockedPackage,
        archive: &Archive,
    ) -> Result<()> {
        let mut locked_deps = HashMap::with_capacity(locked.dependencies.len());
        for dep_ref in &locked.dependencies {
            let (dep_name, dep_ver) = parse_dep_ref(dep_ref)?;
            locked_deps.insert(
                dep_name.to_ascii_lowercase(),
                (dep_name, SemVer::parse(dep_ver)?),
            );
        }
        for adep in &archive.dependencies {
            let Some((locked_name, locked_ver)) = locked_deps.get(&adep.name.to_ascii_lowercase())
            else {
                bail!(
                    "csxx.lock is missing dependency '{}' required by '{}'",
                    adep.name,
                    locked.name
                );
            };
            ensure!(
                *locked_name == adep.name,
                "dependency name mismatch '{}' vs '{}' in csxx.lock",
                locked_name,
                adep.name
            );
            if adep.sha256.is_none() {
                let req = VersionReq::parse(&adep.version)?;
                ensure!(
                    req.matches(locked_ver),
                    "locked dependency '{}@{}' does not satisfy '{}' required by '{}'",
                    locked_name,
                    locked_ver,
                    adep.version,
                    locked.name
                );
            }
        }
        Ok(())
    }
}

fn normalize_lexical(base: &Path, rel: &str) -> Vec<String> {
    let mut parts: Vec<String> = base
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_owned()),
        }
    }
    parts
}

fn sources_match(
    project_dir: &Path,
    locked_source: &str,
    declaring_dir: &Path,
    manifest_source: &str,
) -> Result<bool> {
    if locked_source.starts_with("https://") || manifest_source.starts_with("https://") {
        return Ok(locked_source == manifest_source);
    }
    if project_dir == declaring_dir && locked_source == manifest_source {
        return Ok(true);
    }
    let proj_canon = project_dir
        .canonicalize()
        .unwrap_or_else(|_| project_dir.to_path_buf());
    let decl_canon = declaring_dir
        .canonicalize()
        .unwrap_or_else(|_| declaring_dir.to_path_buf());
    let a = proj_canon.join(locked_source);
    let b = decl_canon.join(manifest_source);
    if let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) {
        let rel = relative_include(&proj_canon, &cb)?;
        return Ok(ca == cb && rel == locked_source);
    }
    Ok(normalize_lexical(&proj_canon, locked_source)
        == normalize_lexical(&decl_canon, manifest_source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::Dependency;

    fn sample_lock() -> Result<Lockfile> {
        Lockfile::new(vec![
            LockedPackage {
                name: "ServicePkg".into(),
                version: "1.0.0".into(),
                source: "../reg/ServicePkg.1.0.0.csxxpkg".into(),
                sha256: "b".repeat(64),
                dependencies: vec!["CorePkg@1.2.0".into()],
            },
            LockedPackage {
                name: "CorePkg".into(),
                version: "1.2.0".into(),
                source: "../reg/CorePkg.1.2.0.csxxpkg".into(),
                sha256: "a".repeat(64),
                dependencies: vec![],
            },
        ])
    }

    #[test]
    fn write_read_and_topological_order_are_deterministic() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let lock = sample_lock()?;
        assert_eq!(lock.packages[0].name, "CorePkg");
        assert_eq!(lock.packages[1].name, "ServicePkg");
        lock.write(temp.path())?;
        let loaded = Lockfile::read(&temp.path().join(LOCKFILE_NAME))?;
        assert_eq!(loaded, lock);
        let order: Vec<&str> = loaded
            .topological_order()?
            .into_iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(order, ["CorePkg", "ServicePkg"]);
        Ok(())
    }

    #[test]
    fn detects_cycles_and_manifest_drift() -> Result<()> {
        let cyclic = Lockfile::new(vec![
            LockedPackage {
                name: "Alpha".into(),
                version: "1.0.0".into(),
                source: "Alpha.1.0.0.csxxpkg".into(),
                sha256: "a".repeat(64),
                dependencies: vec!["Beta@1.0.0".into()],
            },
            LockedPackage {
                name: "Beta".into(),
                version: "1.0.0".into(),
                source: "Beta.1.0.0.csxxpkg".into(),
                sha256: "b".repeat(64),
                dependencies: vec!["Alpha@1.0.0".into()],
            },
        ]);
        assert!(cyclic.is_err());

        let temp = tempfile::tempdir()?;
        let lock = sample_lock()?;
        let ok_decl = vec![DeclaredPackage {
            at: "App.csxxproj:1:1".into(),
            declaring_dir: temp.path().to_path_buf(),
            dependency: Dependency {
                name: "ServicePkg".into(),
                version: "^1.0.0".into(),
                source: None,
                sha256: None,
            },
        }];
        lock.verify_matches_manifest(temp.path(), &ok_decl)?;

        // Unused package in lockfile when manifest is empty
        assert!(lock.verify_matches_manifest(temp.path(), &[]).is_err());

        // Incompatible version range in manifest
        let bad_ver = vec![DeclaredPackage {
            at: "App.csxxproj:1:1".into(),
            declaring_dir: temp.path().to_path_buf(),
            dependency: Dependency {
                name: "ServicePkg".into(),
                version: "^2.0.0".into(),
                source: None,
                sha256: None,
            },
        }];
        assert!(lock.verify_matches_manifest(temp.path(), &bad_ver).is_err());
        Ok(())
    }
}
