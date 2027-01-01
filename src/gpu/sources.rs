//! A partial Kernels.csxx can spread a device module across sibling
//! Kernels.<name>.csxx files. Host-only files do not enter device parsing.
use super::{Path, PathBuf, Project, cache, fs};
use crate::{ast::File, parser};
use anyhow::{Context, Result, ensure};

pub(super) struct Sources {
    pub units: Vec<File>,
    pub device_only: Vec<PathBuf>,
    pub shared: Vec<PathBuf>,
    pub stamp: String,
}

pub(super) fn parse(path: &Path, source: &str, simt: bool) -> Result<File> {
    let mut defines = vec!["CSXX_GPU".to_owned()];
    if simt {
        defines.push("CSXX_SIMT".into());
    }
    let mut files = parser::parse_uncached_with_defines(path, source, &defines)?;
    ensure!(
        files.len() == 1
            && files[0].namespace.is_empty()
            && files[0].top_level.is_empty()
            && files[0].enums.is_empty()
            && files[0].classes.len() == 1,
        "{}: expected a single static class Kernels in the global namespace and optional plain GPU value structs",
        path.display()
    );
    Ok(files.remove(0))
}

fn companions(entry: &Path, project: Option<&Project>) -> Result<Vec<PathBuf>> {
    let folder = entry.parent().context("missing device source directory")?;
    let matches = |path: &Path| {
        path.file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("Kernels."))
            .and_then(|s| s.strip_suffix(".csxx"))
            .is_some_and(|stem| !stem.is_empty())
    };
    let mut parts = Vec::new();
    if let Some(p) = project.filter(|p| p.files.iter().any(|file| file == entry)) {
        // A project reference owns its own device sources. Do not consume
        // excluded files, or inject a similarly named file from a caller.
        let owner = p.file_owners.get(entry);
        for file in &p.files {
            if file.parent() == Some(folder) && matches(file) && p.file_owners.get(file) == owner {
                parts.push(file.clone());
            }
        }
    } else {
        for item in fs::read_dir(folder)? {
            let item = item?;
            if item.file_type()?.is_file() && matches(&item.path()) {
                parts.push(item.path());
            }
        }
    }
    parts.sort();
    parts.dedup();
    Ok(parts)
}

impl Sources {
    pub fn read(path: &Path, project: Option<&Project>, simt: bool) -> Result<Self> {
        let mut parts = Self {
            units: Vec::new(),
            device_only: Vec::new(),
            shared: Vec::new(),
            stamp: String::new(),
        };
        parts.push(path, simt)?;
        if path.file_name().is_some_and(|n| n == "Kernels.csxx")
            && parts.units[0].classes[0].is_partial
        {
            for file in companions(path, project)? {
                parts.push(&file, simt)?;
            }
        }
        Ok(parts)
    }

    fn push(&mut self, path: &Path, simt: bool) -> Result<()> {
        let source =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        self.units.push(parse(path, &source, simt)?);
        let name = path.file_name().context("missing kernel filename")?;
        // Shared companions present a common algorithm to both compilers.
        // The host sees the #else branch of #if CSXX_GPU. The entry and
        // ordinary companions are still strictly device-only.
        let shared = self.units.len() > 1
            && name
                .to_str()
                .is_some_and(|name| name.ends_with(".Shared.csxx"));
        if shared {
            self.shared.push(path.to_owned());
        } else {
            self.device_only.push(path.to_owned());
        }
        self.stamp = cache::key(&[
            self.stamp.as_bytes(),
            name.as_encoded_bytes(),
            source.as_bytes(),
        ]);
        Ok(())
    }
}
