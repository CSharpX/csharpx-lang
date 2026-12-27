//! A versioned source-only archive. Decoding never creates files.
use crate::project::Project;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
};

pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_FILES: usize = 512;
const MAX_DEPS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArchiveDependency {
    pub name: String,
    pub version: String,
    pub source: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Archive {
    pub name: String,
    pub version: String,
    pub dependencies: Vec<ArchiveDependency>,
    pub sources: Vec<(String, String)>,
}

fn portable_component(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    !device
        && name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && !name.ends_with([' ', '.'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.- ".contains(&b))
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    ensure!(
        name.len() <= 100
            && portable_component(name)
            && !name.contains(' ')
            && !name.contains(".."),
        "invalid package name '{name}'"
    );
    Ok(())
}

pub(crate) fn validate_version(version: &str) -> Result<()> {
    fn number(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
    }
    fn identifiers(s: &str, prerelease: bool) -> bool {
        s.split('.').all(|id| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && (!prerelease || !id.bytes().all(|b| b.is_ascii_digit()) || number(id))
        })
    }
    let (base, build) = version
        .split_once('+')
        .map_or((version, None), |(v, b)| (v, Some(b)));
    let (core, pre) = base
        .split_once('-')
        .map_or((base, None), |(v, p)| (v, Some(p)));
    ensure!(
        version.len() <= 64
            && core.split('.').count() == 3
            && core.split('.').all(number)
            && pre.is_none_or(|s| identifiers(s, true))
            && build.is_none_or(|s| identifiers(s, false)),
        "invalid package version '{version}', expected a semantic version such as 1.0.0"
    );
    Ok(())
}

impl Archive {
    fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        validate_version(&self.version)?;
        ensure!(
            self.dependencies.len() <= MAX_DEPS,
            "expected at most {MAX_DEPS} package dependencies"
        );
        let mut seen_deps = HashSet::new();
        for dep in &self.dependencies {
            validate_name(&dep.name)?;
            ensure!(
                !dep.name.eq_ignore_ascii_case(&self.name),
                "package '{}' cannot depend on itself",
                self.name
            );
            ensure!(
                seen_deps.insert(dep.name.to_ascii_lowercase()),
                "duplicate package dependency '{}'",
                dep.name
            );
            super::semver::VersionReq::parse(&dep.version)?;
            if let Some(source) = &dep.source {
                super::validate_source(source)?;
                ensure!(
                    dep.sha256.is_some(),
                    "package dependency '{}' with source requires sha256",
                    dep.name
                );
            }
            if let Some(sha256) = &dep.sha256 {
                let normalized = super::digest(sha256)?;
                ensure!(
                    &normalized == sha256,
                    "expected lowercase 64-digit SHA-256 digest"
                );
            }
        }
        ensure!(
            (1..=MAX_FILES).contains(&self.sources.len()),
            "expected 1 to {MAX_FILES} package sources"
        );

        // Track directory prefixes too. A.csxx and a.csxx/B.csxx conflict,
        // and Src/A.csxx plus src/B.csxx would give two different trees.
        // The cache stores the original archive alongside these sources.
        let mut seen = HashMap::from([("archive.csxxpkg".into(), ("archive.csxxpkg", true))]);
        for (path, _) in &self.sources {
            ensure!(
                path.len() <= 240 && path.ends_with(".csxx"),
                "invalid package source path '{path}'"
            );
            let mut end = 0;
            for part in path.split('/') {
                end += part.len();
                let file = end == path.len();
                ensure!(
                    portable_component(part)
                        && (file || !matches!(part.to_ascii_lowercase().as_str(), "bin" | "obj")),
                    "invalid package source path '{path}'"
                );
                let prefix = &path[..end];
                if let Some((old, was_file)) =
                    seen.insert(prefix.to_ascii_lowercase(), (prefix, file))
                {
                    ensure!(
                        !file && !was_file && old == prefix,
                        "conflicting package source paths '{old}' and '{path}'"
                    );
                }
                end += 1;
            }
        }
        Ok(())
    }

    pub fn from_project(project: &Project, version: &str) -> Result<Self> {
        ensure!(project.is_library, "only library projects can be packaged");
        ensure!(
            !project.has_references && project.native_sources.is_empty(),
            "packages cannot contain native sources or references"
        );
        ensure!(
            (1..=MAX_FILES).contains(&project.own_files.len()),
            "expected 1 to {MAX_FILES} package sources"
        );
        let mut sources = Vec::with_capacity(project.own_files.len());
        for file in &project.own_files {
            let relative = file
                .strip_prefix(&project.directory)
                .with_context(|| format!("source outside package directory: {}", file.display()))?;
            let path = relative
                .iter()
                .map(|p| p.to_str().context("package source path must be UTF-8"))
                .collect::<Result<Vec<_>>>()?
                .join("/");
            sources.push((path, String::new()));
        }
        let mut dependencies: Vec<ArchiveDependency> = project
            .packages
            .iter()
            .map(|dep| ArchiveDependency {
                name: dep.name.clone(),
                version: dep.version.clone(),
                source: dep.source.clone(),
                sha256: dep.sha256.clone(),
            })
            .collect();
        dependencies.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let mut archive = Self {
            name: project.name.clone(),
            version: version.into(),
            dependencies,
            sources,
        };
        archive.validate()?;
        let root = project.directory.canonicalize()?;
        let mut remaining = MAX_BYTES;
        // Format 1 carries source only. These are validated identifier tokens.
        // Put them ahead of user directives so a file can still #undef one.
        let mut prefix = String::new();
        for symbol in &project.defines {
            prefix.push_str("#define ");
            prefix.push_str(symbol);
            prefix.push('\n');
        }
        for ((_, source), file) in archive.sources.iter_mut().zip(&project.own_files) {
            ensure!(
                fs::symlink_metadata(file)?.is_file() && file.canonicalize()?.starts_with(&root),
                "expected a regular file inside the package: {}",
                file.display()
            );
            let size = File::open(file)?
                .take((remaining + 1) as u64)
                .read_to_string(source)
                .with_context(|| format!("reading UTF-8 package source {}", file.display()))?;
            remaining = remaining
                .checked_sub(size)
                .and_then(|n| n.checked_sub(prefix.len()))
                .context("package exceeds 8 MiB")?;
            if !prefix.is_empty() {
                let offset = if source.starts_with('\u{feff}') { 3 } else { 0 };
                source.insert_str(offset, &prefix);
            }
        }
        archive.sources.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // Include JSON quoting and metadata in the on-disk byte limit.
        archive.write_to(io::sink())?;
        Ok(archive)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "package exceeds 8 MiB");
        let fields = count_fields(bytes)?;
        let root: Value = serde_json::from_slice(bytes).context("invalid package JSON")?;
        ensure!(
            root["format"].as_u64() == Some(1),
            "unsupported package format"
        );
        let entries = root["sources"]
            .as_array()
            .context("expected package sources")?;
        ensure!(
            (1..=MAX_FILES).contains(&entries.len()),
            "expected 1 to {MAX_FILES} package sources"
        );
        let text = |value: &Value, key: &str| {
            value[key]
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("expected package string field '{key}'"))
        };
        let mut expected_fields = 4 + 2 * entries.len();
        let mut dependencies = Vec::new();
        if let Some(deps_val) = root.get("dependencies") {
            expected_fields += 1;
            let dep_entries = deps_val
                .as_array()
                .context("expected package dependencies array")?;
            ensure!(
                dep_entries.len() <= MAX_DEPS,
                "expected at most {MAX_DEPS} package dependencies"
            );
            dependencies.reserve(dep_entries.len());
            for entry in dep_entries {
                let obj = entry
                    .as_object()
                    .context("expected package dependency object")?;
                let name = text(entry, "name")?;
                let version = text(entry, "version")?;
                expected_fields += 2;
                let source = if obj.contains_key("source") {
                    expected_fields += 1;
                    Some(text(entry, "source")?)
                } else {
                    None
                };
                let sha256 = if obj.contains_key("sha256") {
                    expected_fields += 1;
                    Some(super::digest(&text(entry, "sha256")?)?)
                } else {
                    None
                };
                dependencies.push(ArchiveDependency {
                    name,
                    version,
                    source,
                    sha256,
                });
            }
        }
        ensure!(
            fields == expected_fields,
            "unexpected or duplicate package fields"
        );
        let mut sources = Vec::with_capacity(entries.len());
        for entry in entries {
            sources.push((text(entry, "path")?, text(entry, "source")?));
        }
        let mut archive = Self {
            name: text(&root, "name")?,
            version: text(&root, "version")?,
            dependencies,
            sources,
        };
        archive.validate()?;
        archive
            .dependencies
            .sort_unstable_by(|a, b| a.name.cmp(&b.name));
        archive.sources.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(archive)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = Vec::new();
        self.write_to(&mut bytes)?;
        Ok(bytes)
    }

    fn write_to(&self, writer: impl Write) -> Result<()> {
        let mut files: Vec<_> = self.sources.iter().collect();
        files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut out = LimitedWriter {
            writer,
            remaining: MAX_BYTES,
        };
        out.write_all(br#"{"format":1,"name":"#)?;
        serde_json::to_writer(&mut out, &self.name)?;
        out.write_all(br#","version":"#)?;
        serde_json::to_writer(&mut out, &self.version)?;
        if !self.dependencies.is_empty() {
            let mut deps: Vec<_> = self.dependencies.iter().collect();
            deps.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            out.write_all(br#","dependencies":["#)?;
            for (i, dep) in deps.into_iter().enumerate() {
                if i != 0 {
                    out.write_all(b",")?;
                }
                out.write_all(br#"{"name":"#)?;
                serde_json::to_writer(&mut out, &dep.name)?;
                out.write_all(br#","version":"#)?;
                serde_json::to_writer(&mut out, &dep.version)?;
                if let Some(source) = &dep.source {
                    out.write_all(br#","source":"#)?;
                    serde_json::to_writer(&mut out, source)?;
                }
                if let Some(sha256) = &dep.sha256 {
                    out.write_all(br#","sha256":"#)?;
                    serde_json::to_writer(&mut out, sha256)?;
                }
                out.write_all(b"}")?;
            }
            out.write_all(b"]")?;
        }
        out.write_all(br#","sources":["#)?;
        for (i, (path, source)) in files.into_iter().enumerate() {
            if i != 0 {
                out.write_all(b",")?;
            }
            out.write_all(br#"{"path":"#)?;
            serde_json::to_writer(&mut out, path)?;
            out.write_all(br#","source":"#)?;
            serde_json::to_writer(&mut out, source)?;
            out.write_all(b"}")?;
        }
        out.write_all(b"]}")?;
        Ok(())
    }
}

// Value keeps only the last duplicate JSON key. Counting separators outside
// strings preserves the original field count and bounds allocation before
// parsing.
fn count_fields(bytes: &[u8]) -> Result<usize> {
    let mut fields = 0;
    let mut commas = 0;
    let mut quoted = false;
    let mut input = bytes.iter().copied();
    while let Some(byte) = input.next() {
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                input.next();
            }
            b':' if !quoted => fields += 1,
            b',' if !quoted => commas += 1,
            _ => {}
        }
    }
    ensure!(
        commas <= 4 + 2 * MAX_FILES + 4 * MAX_DEPS,
        "too many package entries"
    );
    Ok(fields)
}

struct LimitedWriter<W> {
    writer: W,
    remaining: usize,
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::other("package exceeds 8 MiB"));
        }
        let count = self.writer.write(bytes)?;
        self.remaining -= count;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn sample() -> Archive {
        Archive {
            name: "Demo.Core".into(),
            version: "1.2.3-preview.1+debug.007".into(),
            dependencies: vec![],
            sources: vec![
                ("Z.csxx".into(), r#"// escaped \" , : \\ 🚀"#.into()),
                ("src/Example Class.csxx".into(), "class Example {}\n".into()),
            ],
        }
    }

    #[test]
    fn canonical_encoding_round_trips_text_and_ignores_discovery_order() -> Result<()> {
        let mut archive = sample();
        let bytes = archive.encode()?;
        assert_eq!(Archive::decode(&bytes)?, archive);
        archive.sources.reverse();
        assert_eq!(archive.encode()?, bytes);
        let pretty = serde_json::to_vec_pretty(&serde_json::from_slice::<Value>(&bytes)?)?;
        assert_eq!(Archive::decode(&pretty)?.encode()?, bytes);
        Ok(())
    }

    #[test]
    fn archive_with_dependencies_round_trips_deterministically() -> Result<()> {
        let mut archive = sample();
        archive.dependencies = vec![
            ArchiveDependency {
                name: "Zeta.Util".into(),
                version: "^1.0.0".into(),
                source: None,
                sha256: None,
            },
            ArchiveDependency {
                name: "Acme.Base".into(),
                version: "1.2.0".into(),
                source: Some("packages/Acme.Base.1.2.0.csxxpkg".into()),
                sha256: Some("a".repeat(64)),
            },
        ];
        let bytes = archive.encode()?;
        let decoded = Archive::decode(&bytes)?;
        assert_eq!(decoded.dependencies[0].name, "Acme.Base");
        assert_eq!(decoded.dependencies[1].name, "Zeta.Util");
        archive.dependencies.reverse();
        assert_eq!(archive.encode()?, bytes);
        Ok(())
    }

    #[test]
    fn project_requires_a_standalone_source_library() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/Measure/Geometry/Geometry.csxxproj");
        let mut p = Project::load_for_check(Some(&path))?;
        let archive = Archive::from_project(&p, "1.0.0")?;
        assert!(archive.sources.iter().any(|(path, _)| path == "Point.csxx"));
        p.is_library = false;
        assert!(Archive::from_project(&p, "1.0.0").is_err());
        p.is_library = true;
        p.has_references = true;
        assert!(Archive::from_project(&p, "1.0.0").is_err());
        p.has_references = false;
        p.own_files.push(p.directory.join("../Other.csxx"));
        assert!(Archive::from_project(&p, "1.0.0").is_err());
        Ok(())
    }

    #[test]
    fn portable_package_identity_and_semantic_versions() {
        for name in [
            "", ".", "Bad.", "a..b", "-bad", "a b", "a/b", "a:b", "NUL.foo", "com1", "PRN",
        ] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        for version in ["0.0.0", "1.0.2-alpha-1.0", "2.5.0+002", "2.1.0-beta.5+meta"] {
            assert!(validate_version(version).is_ok(), "{version}");
        }
        for version in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.3-01",
            "1.2.3-",
            "1.2.3+a..b",
            "1.2.3++",
            "1.2.3-alpha_1",
            "1.2.3/../file",
            " 1.2.3",
        ] {
            assert!(validate_version(version).is_err(), "{version}");
        }
    }

    #[test]
    fn decoder_rejects_duplicate_keys_unknown_fields_and_malformed_sources() {
        let valid = r#"{"format":1,"name":"Lib","version":"1.0.0","sources":[{"path":"A.csxx","source":"x"}]}"#;
        for bad in [
            valid.replace(r#""format":1"#, r#""format":2"#),
            valid.replace(r#""name":"Lib""#, r#""name":"Other","name":"Lib""#),
            valid.replace(r#""path":"A.csxx""#, r#""path":"B.csxx","path":"A.csxx""#),
            valid.replace(r#""source":"x""#, r#""source":"x","extra":true"#),
            valid.replace(r#""source":"x""#, r#""source":false"#),
            valid.replace("1.0.0", "1.00.0"),
            valid.replace("A.csxx", "../A.csxx"),
        ] {
            assert!(Archive::decode(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(Archive::decode(&[0xff]).is_err());
    }

    #[test]
    fn paths_must_have_one_unambiguous_portable_tree() {
        for paths in [
            vec!["a.csxx", "a.csxx"],
            vec!["a.csxx", "A.csxx"],
            vec!["src/A.csxx", "Src/B.csxx"],
            vec!["a.csxx", "A.csxx/b.csxx"],
            vec!["a.csxx/b.csxx", "a.csxx"],
            vec!["Archive.csxxpkg/evil.csxx"],
            vec!["../A.csxx"],
            vec!["/A.csxx"],
            vec!["C:/A.csxx"],
            vec![r"dir\A.csxx"],
            vec!["a//b.csxx"],
            vec!["./Test.csxx"],
            vec!["Aux.csxx"],
            vec!["dir/COM1.msg.csxx"],
            vec!["a./B.csxx"],
            vec!["a /B.csxx"],
            vec!["a.csxx:file.csxx"],
            vec!["a.c"],
            vec![".git/A.csxx"],
            vec!["obj/A.csxx"],
            vec!["bin/A.csxx"],
        ] {
            let sources = paths
                .iter()
                .map(|path| json!({"path":path,"source":""}))
                .collect::<Vec<_>>();
            let bytes = serde_json::to_vec(
                &json!({"format":1,"name":"Pkg","version":"1.0.0","sources":sources}),
            )
            .unwrap();
            assert!(Archive::decode(&bytes).is_err(), "{paths:?}");
        }
    }

    #[test]
    fn source_count_and_encoded_size_are_bounded() -> Result<()> {
        let mut archive = sample();
        archive.sources = (0..MAX_FILES)
            .map(|i| (format!("src/{i}.csxx"), String::new()))
            .collect();
        assert_eq!(
            Archive::decode(&archive.encode()?)?.sources.len(),
            MAX_FILES
        );
        archive.sources.push(("Extra.csxx".into(), String::new()));
        assert!(archive.encode().is_err());
        archive.sources = vec![("A.csxx".into(), String::new())];
        let available = MAX_BYTES - archive.encode()?.len();
        archive.sources[0].1 = "x".repeat(available);
        let mut bytes = archive.encode()?;
        assert_eq!(bytes.len(), MAX_BYTES);
        bytes.push(b' ');
        assert!(Archive::decode(&bytes).is_err());
        // A newline takes one byte in source but needs two in JSON.
        archive.sources[0].1.replace_range(0..1, "\n");
        assert!(archive.encode().is_err());
        Ok(())
    }
}
