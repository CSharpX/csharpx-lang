//! A local link hit requires a matching installed executable, its symbols
//! and an unchanged set of linker inputs. Never run bytes from the cache.
use super::Build;
use crate::cache;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(target_os = "macos")]
pub(super) const DEP_FLAG: &str = "-dependency_info";
#[cfg(target_os = "linux")]
pub(super) const DEP_FLAG: &str = "--dependency-file";

#[derive(Serialize, Deserialize)]
struct Record {
    paths: Vec<PathBuf>,
    signature: String,
    output: String,
}

pub(super) struct Manifest {
    key: String,
    depfile: PathBuf,
    symbols: bool,
    search: Vec<PathBuf>,
}

impl Manifest {
    pub fn new(
        build: &Build<'_>,
        driver: &str,
        objects: &[PathBuf],
        installed: &Path,
        release: bool,
    ) -> Option<Self> {
        // Ask the driver for the linker and library search order without
        // incorporating the invocation's randomized staging paths.
        let plan = build.link_plan.as_ref()?;
        let line = std::str::from_utf8(plan).ok()?.lines().last()?.trim();
        let mut options = line.strip_prefix('"')?.strip_suffix('"')?.split("\" \"");
        let linker = PathBuf::from(options.next()?);
        if !linker.is_absolute() || !linker.is_file() {
            return None;
        }
        let mut search = vec![linker];
        for flag in options {
            if let Some(dir) = flag.strip_prefix("-L") {
                let path = PathBuf::from(dir);
                if !path.is_absolute() {
                    return None;
                }
                search.push(path);
            }
        }
        let key = cache::key(&[
            driver.as_bytes(),
            plan,
            installed.as_os_str().as_encoded_bytes(),
            &fs::read(&objects[0]).ok()?,
            &fs::read(&objects[1]).ok()?,
        ]);
        Some(Self {
            key,
            depfile: build.work.join("link.deps"),
            symbols: cfg!(target_os = "macos") && !release,
            search,
        })
    }

    pub fn current(&self, installed: &Path) -> bool {
        cache::read::<Record>("link", &self.key).is_some_and(|r| {
            signature(&r.paths).as_ref() == Some(&r.signature)
                && output(installed, self.symbols).as_ref() == Some(&r.output)
        })
    }

    pub fn add_flags(&self, command: &mut Command) {
        command
            .args(["-Xlinker", DEP_FLAG, "-Xlinker"])
            .arg(&self.depfile);
    }

    pub fn record(self, staged: &Path, objects: &[PathBuf]) -> bool {
        let Some(record) = self.scan(staged, objects) else {
            return false;
        };
        cache::write("link", &self.key, &record);
        true
    }

    fn scan(&self, staged: &Path, objects: &[PathBuf]) -> Option<Record> {
        let mut paths = dependencies(&fs::read(&self.depfile).ok()?)?;
        // Remove only the objects covered by the content key. An incomplete
        // or unfamiliar linker report must cause a fresh link next time.
        for object in objects {
            let path = fs::canonicalize(object).ok()?;
            let n = paths.len();
            paths.retain(|item| *item != path && item != object);
            if n == paths.len() {
                return None;
            }
        }
        if paths.is_empty() || paths.iter().any(|p| !p.is_absolute()) {
            return None;
        }
        paths.extend(self.search.iter().cloned());
        paths.sort();
        paths.dedup();
        Some(Record {
            signature: signature(&paths)?,
            paths,
            output: output(staged, self.symbols)?,
        })
    }
}

// Host libraries can be very large. Include replacement identity, status
// change time and nanosecond precision, including negative search probes.
fn signature(paths: &[PathBuf]) -> Option<String> {
    let mut snapshot = Vec::new();
    for path in paths {
        match fs::metadata(path) {
            Ok(m) => snapshot.push(Some((
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            ))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => snapshot.push(None),
            Err(_) => return None,
        }
    }
    Some(cache::key(&[&postcard::to_allocvec(&snapshot).ok()?]))
}

fn output(path: &Path, symbols: bool) -> Option<String> {
    let file = fs::symlink_metadata(path).ok()?;
    if !file.is_file() || file.mode() & 0o100 == 0 {
        return None;
    }
    let mut hashes = cache::key(&[&fs::read(path).ok()?]);
    if symbols {
        let bundle = path.with_added_extension("dSYM");
        let resources = bundle.join("Contents/Resources");
        let name = path.file_name()?;
        let mut files = vec![
            resources.join("DWARF").join(name),
            bundle.join("Contents/Info.plist"),
        ];
        let relocations = resources.join("Relocations");
        if relocations.try_exists().ok()? {
            for entry in fs::read_dir(relocations).ok()? {
                let arch = entry.ok()?;
                if arch.file_type().ok()?.is_dir() {
                    files.push(arch.path().join(name).with_added_extension("yml"));
                }
            }
            files.sort();
        }
        for item in files {
            hashes.push_str(&cache::key(&[&fs::read(item).ok()?]));
        }
    }
    Some(hashes)
}

#[cfg(target_os = "macos")]
fn dependencies(data: &[u8]) -> Option<Vec<PathBuf>> {
    // ld64's dependency_info stream stores one opcode and a C string per
    // record. Track both opened inputs and unsuccessful library probes.
    let mut paths = Vec::new();
    let mut rest = data;
    while let Some((&opcode, bytes)) = rest.split_first() {
        let end = bytes.iter().position(|c| *c == 0)?;
        match opcode {
            0x00 | 0x40 => {} // Linker version and output.
            0x10 | 0x11 => paths.push(PathBuf::from(std::str::from_utf8(&bytes[..end]).ok()?)),
            _ => return None,
        }
        rest = &bytes[end + 1..];
    }
    Some(paths)
}

#[cfg(target_os = "linux")]
fn dependencies(data: &[u8]) -> Option<Vec<PathBuf>> {
    // Only the prerequisites of the first make rule are inputs. Decline
    // ambiguous quoting or escaping rather than interpreting shell syntax.
    let rules = std::str::from_utf8(data).ok()?.replace("\\\n", " ");
    let (_, deps) = rules.lines().next()?.split_once(':')?;
    if deps.contains(['\\', '$', '#']) {
        return None;
    }
    let paths: Vec<_> = deps.split_ascii_whitespace().map(PathBuf::from).collect();
    paths.iter().all(|path| path.is_file()).then_some(paths)
}
