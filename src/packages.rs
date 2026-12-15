//! Source packages are immutable. Only explicit add and restore commands can
//! fetch content. The manifest carries the exact version and digest.
mod archive;
use crate::project::{Project, escape_attribute, relative_include};
use anyhow::{Context, Result, bail, ensure};
use archive::{Archive, MAX_BYTES};
use roxmltree::Node;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{NamedTempFile, tempdir, tempdir_in};

#[derive(Debug)]
pub struct Dependency {
    pub name: String,
    pub sha256: String,
    source: String,
    version: String,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn digest(value: &str) -> Result<String> {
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

fn read(path: &Path) -> Result<Vec<u8>> {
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

fn validate_source(source: &str) -> Result<()> {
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

fn fetch(dir: &Path, source: &str) -> Result<Vec<u8>> {
    validate_source(source)?;
    if !source.starts_with("https://") {
        return read(&dir.join(source));
    }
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
        .arg(source)
        .status()
        .context("HTTPS package downloads require curl on PATH")?;
    ensure!(status.success(), "package download failed ({status})");
    read(&file)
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

impl Dependency {
    pub fn parse(node: Node) -> Result<Self> {
        let attr = |key: &str| {
            node.attribute(key)
                .with_context(|| format!("missing {key}"))
        };
        let name = attr("Include")?;
        let version = attr("Version")?;
        let source = attr("Source")?;
        archive::validate_name(name)?;
        archive::validate_version(version)?;
        validate_source(source)?;
        Ok(Self {
            name: name.into(),
            version: version.into(),
            source: source.into(),
            sha256: digest(attr("Sha256")?)?,
        })
    }

    pub fn item(&self) -> String {
        format!(
            r#"<PackageReference Include="{}" Version="{}" Source="{}" Sha256="{}" />"#,
            self.name,
            self.version,
            escape_attribute(&self.source),
            self.sha256
        )
    }

    pub fn install(dir: &Path, source: &str, expected: Option<&str>) -> Result<Self> {
        let expected = expected.map(digest).transpose()?;
        let source = if source.contains("://") {
            validate_source(source)?;
            ensure!(
                expected.is_some(),
                "HTTPS packages require --sha256 from a trusted source"
            );
            source.to_owned()
        } else {
            let path = Path::new(source);
            ensure!(
                fs::symlink_metadata(path)?.is_file(),
                "expected a .csxxpkg file"
            );
            relative_include(&dir.canonicalize()?, &path.canonicalize()?)?
        };
        let bytes = fetch(dir, &source)?;
        let sha256 = hash(&bytes);
        ensure!(
            expected.is_none_or(|pin| pin == sha256),
            "package SHA-256 mismatch"
        );
        let archive = Archive::decode(&bytes)?;
        let dep = Self {
            name: archive.name.clone(),
            version: archive.version.clone(),
            source,
            sha256,
        };
        dep.store(dir, &bytes, &archive)?;
        Ok(dep)
    }

    fn store(&self, dir: &Path, bytes: &[u8], archive: &Archive) -> Result<()> {
        let obj = child(dir, "obj", true)?;
        let base = child(&obj, "packages", true)?;
        let dest = base.join(&self.sha256);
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

    fn verify(&self, bytes: &[u8]) -> Result<Archive> {
        ensure!(
            hash(bytes) == self.sha256,
            "package SHA-256 mismatch for '{}'",
            self.name
        );
        let package = Archive::decode(bytes)?;
        ensure!(
            package.name == self.name && package.version == self.version,
            "package name or version does not match the manifest"
        );
        Ok(package)
    }

    pub fn sources(&self, dir: &Path, restore: bool) -> Result<Vec<PathBuf>> {
        let root = dir.join("obj/packages").join(&self.sha256);
        if !root.try_exists()? {
            if !restore {
                bail!("package '{}' is missing. Run 'csxx restore'.", self.name);
            }
            let bytes = fetch(dir, &self.source)?;
            self.store(dir, &bytes, &self.verify(&bytes)?)?;
        }
        let base = child(&child(dir, "obj", false)?, "packages", false)?;
        let folder = child(&base, &self.sha256, false)?;
        let package = self.verify(&read(&folder.join("archive.csxxpkg"))?)?;
        package
            .sources
            .into_iter()
            .map(|(name, text)| {
                let mut dir = folder.clone();
                let mut components = name.split('/').peekable();
                while let Some(part) = components.next() {
                    if components.peek().is_none() {
                        dir.push(part);
                    } else {
                        dir = child(&dir, part, false)?;
                    }
                }
                ensure!(
                    read(&dir)? == text.as_bytes(),
                    "modified package source at {}. Move {} aside and run 'csxx restore'.",
                    dir.display(),
                    folder.display()
                );
                Ok(dir)
            })
            .collect()
    }
}
