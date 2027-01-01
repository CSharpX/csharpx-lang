//! Local, disposable build data. Never consume entries from a checkout by
//! default. The directory, like the selected toolchain, must be trusted.
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Instant, SystemTime},
};
use tempfile::NamedTempFile;

static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
static HOUSEKEEPING: OnceLock<()> = OnceLock::new();
static WRITTEN_SINCE_PRUNE: AtomicU64 = AtomicU64::new(0);

/// Default shared build cache cap (512 MiB) when `CSXX_CACHE_MAX_MB` is unset.
const DEFAULT_MAX_BYTES: u64 = 512 * 1024 * 1024;
const ABI_MARKER: &str = ".abi";
const STAGES: &[&str] = &[
    "bodies",
    "checked",
    "frontend",
    "gpu-device",
    "link",
    "object",
    "runtime",
    "symbols",
    "syntax",
    "trees",
];

#[derive(Clone, Debug, Default)]
pub struct CleanStats {
    pub path: Option<PathBuf>,
    pub removed_files: u64,
    pub removed_bytes: u64,
}

pub fn disable() {
    let _ = ROOT.set(None);
}

pub fn default_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CSXX_CACHE_DIR") {
        return (!path.is_empty()).then(|| PathBuf::from(path));
    }
    let absolute = |var| {
        env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        absolute("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        absolute("HOME")?.join("Library/Caches")
    } else {
        absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|p| p.join(".cache")))?
    };
    Some(base.join("csharpx/build"))
}

fn root() -> Option<&'static PathBuf> {
    ROOT.get_or_init(|| {
        if cfg!(test) || env::var_os("CSXX_NO_CACHE").is_some_and(|v| v == "1") {
            return None;
        }
        default_dir()
    })
    .as_ref()
}

pub fn enabled() -> bool {
    root().is_some()
}

fn max_bytes() -> Option<u64> {
    if let Some(raw) = env::var_os("CSXX_CACHE_MAX_BYTES")
        && let Some(val) = raw.to_str().and_then(|s| s.parse::<u64>().ok())
    {
        return (val > 0).then_some(val);
    }
    if let Some(raw) = env::var_os("CSXX_CACHE_MAX_MB")
        && let Some(mb) = raw.to_str().and_then(|s| s.parse::<u64>().ok())
    {
        return (mb > 0).then(|| mb.saturating_mul(1024 * 1024));
    }
    Some(DEFAULT_MAX_BYTES)
}

fn is_valid_current_entry(stage: &str, key: &str, path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let Some(n) = bytes.len().checked_sub(32) else {
        return false;
    };
    digest(&[stage.as_bytes(), key.as_bytes(), &bytes[..n]]) == bytes[n..]
}

fn maintain(base: &Path) {
    if fs::symlink_metadata(base).is_ok_and(|m| !m.is_dir()) {
        return;
    }
    if fs::create_dir_all(base).is_err() {
        return;
    }
    let current_abi = env!("CSXX_CACHE_ABI");
    let marker = base.join(ABI_MARKER);
    let recorded_abi = fs::read_to_string(&marker).ok();
    if recorded_abi.as_deref().map(str::trim) != Some(current_abi) {
        // Sweep orphaned entries from previous compiler ABIs while preserving
        // any valid entries written concurrently by the current compiler ABI.
        for stage in STAGES {
            let dir = base.join(stage);
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_file() {
                    continue;
                }
                let name = entry.file_name();
                let Some(key) = name.to_str() else {
                    let _ = fs::remove_file(&path);
                    continue;
                };
                if !is_valid_current_entry(stage, key, &path) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        if let Ok(mut tmp) = NamedTempFile::new_in(base)
            && tmp.write_all(current_abi.as_bytes()).is_ok()
        {
            let _ = tmp.persist(&marker);
        }
    }
    enforce_budget(base);
}

fn enforce_budget(base: &Path) {
    let Some(limit) = max_bytes() else {
        return;
    };
    let mut records: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    for stage in STAGES {
        let dir = base.join(stage);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let len = meta.len();
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total = total.saturating_add(len);
            records.push((modified, len, entry.path()));
        }
    }
    if total <= limit {
        return;
    }
    let target = (limit / 4).saturating_mul(3).max(1);
    records.sort_unstable_by_key(|a| a.0);
    for (_, len, path) in records {
        if total <= target {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// Remove known build-cache namespaces under the active or default cache directory.
pub fn clean() -> std::io::Result<CleanStats> {
    let Some(base) = default_dir() else {
        return Ok(CleanStats::default());
    };
    let mut stats = CleanStats {
        path: Some(base.clone()),
        removed_files: 0,
        removed_bytes: 0,
    };
    let Ok(meta) = fs::symlink_metadata(&base) else {
        return Ok(stats);
    };
    if !meta.is_dir() {
        return Ok(stats);
    }
    for stage in STAGES {
        let dir = base.join(stage);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(m) = entry.metadata()
                && m.is_file()
            {
                let len = m.len();
                if fs::remove_file(&path).is_ok() {
                    stats.removed_files += 1;
                    stats.removed_bytes = stats.removed_bytes.saturating_add(len);
                }
            }
        }
        let _ = fs::remove_dir(&dir);
    }
    let marker = base.join(ABI_MARKER);
    if let Ok(m) = fs::symlink_metadata(&marker)
        && m.is_file()
    {
        let len = m.len();
        if fs::remove_file(&marker).is_ok() {
            stats.removed_files += 1;
            stats.removed_bytes = stats.removed_bytes.saturating_add(len);
        }
    }
    let _ = fs::remove_dir(&base);
    Ok(stats)
}

// Host libraries can be very large. Include replacement identity, status
// change time and nanosecond precision, including negative search probes.
#[cfg(unix)]
pub(crate) fn file_signature(paths: &[PathBuf]) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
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
    Some(key(&[&postcard::to_allocvec(&snapshot).ok()?]))
}

#[cfg(not(unix))]
pub(crate) fn file_signature(_: &[PathBuf]) -> Option<String> {
    None
}

pub fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut state = Sha256::new();
    state.update(env!("CSXX_CACHE_ABI"));
    for part in parts {
        state.update((part.len() as u64).to_le_bytes());
        state.update(part);
    }
    state.finalize().into()
}

pub fn key(parts: &[&[u8]]) -> String {
    use std::fmt::Write;
    let mut name = String::with_capacity(64);
    for byte in digest(parts) {
        write!(&mut name, "{byte:02x}").unwrap();
    }
    name
}

fn tracing() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| env::var_os("CSXX_BUILD_TRACE").is_some_and(|v| v == "1"))
}

pub fn trace(stage: &str, status: &str, start: Instant) {
    if tracing() {
        eprintln!(
            "csxx-trace {}",
            serde_json::json!({
                "stage":stage, "status":status, "us":start.elapsed().as_micros()
            })
        );
    }
}

pub fn trace_discovery(checked: usize, total: usize, requests: usize, start: Instant) {
    if tracing() {
        eprintln!(
            "csxx-trace {}",
            serde_json::json!({
                "stage":"specialization", "status":"probe", "checked":checked,
                "total":total, "requests":requests, "us":start.elapsed().as_micros()
            })
        );
    }
}

pub fn trace_bodies(reused: usize, total: usize, start: Instant) {
    if tracing() {
        let status = if reused == 0 {
            "miss"
        } else if reused == total {
            "hit"
        } else {
            "partial"
        };
        eprintln!(
            "csxx-trace {}",
            serde_json::json!({
                "stage":"bodies", "status":status, "reused":reused, "total":total,
                "us":start.elapsed().as_micros()
            })
        );
    }
}

pub fn trace_file(status: &str, path: &std::path::Path, start: Instant) {
    if tracing() {
        eprintln!(
            "csxx-trace {}",
            serde_json::json!({
                "stage":"parse", "status":status, "file":path.to_string_lossy(),
                "us":start.elapsed().as_micros()
            })
        );
    }
}

pub fn measured<T>(stage: &str, op: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = op();
    trace(stage, "measured", start);
    result
}

pub fn get(namespace: &str, key: &str) -> Option<Vec<u8>> {
    let path = root()?.join(namespace).join(key);
    let start = Instant::now();
    let mut bytes = fs::read(path).ok()?;
    if let Some(n) = bytes.len().checked_sub(32)
        && digest(&[namespace.as_bytes(), key.as_bytes(), &bytes[..n]]) == bytes[n..]
    {
        bytes.truncate(n);
        return Some(bytes);
    }
    trace(namespace, "corrupt", start);
    None
}

pub fn put(namespace: &str, key: &str, bytes: &[u8]) {
    let Some(base) = root() else { return };
    HOUSEKEEPING.get_or_init(|| maintain(base));
    let start = Instant::now();
    let write = || -> std::io::Result<()> {
        let dir = base.join(namespace);
        fs::create_dir_all(&dir)?;
        let mut tmp = NamedTempFile::new_in(&dir)?;
        tmp.write_all(bytes)?;
        tmp.write_all(&digest(&[namespace.as_bytes(), key.as_bytes(), bytes]))?;
        tmp.persist(dir.join(key))?;
        Ok(())
    };
    if write().is_err() {
        trace(namespace, "write_failed", start);
        return;
    }
    let added = (bytes.len() as u64).saturating_add(32);
    let prev = WRITTEN_SINCE_PRUNE.fetch_add(added, Ordering::Relaxed);
    let custom_cap =
        env::var_os("CSXX_CACHE_MAX_BYTES").is_some() || env::var_os("CSXX_CACHE_MAX_MB").is_some();
    if custom_cap || prev.saturating_add(added) >= 8 * 1024 * 1024 {
        WRITTEN_SINCE_PRUNE.store(0, Ordering::Relaxed);
        enforce_budget(base);
    }
}

pub fn read<T: DeserializeOwned>(namespace: &str, key: &str) -> Option<T> {
    postcard::from_bytes(&get(namespace, key)?).ok()
}

pub fn write(namespace: &str, key: &str, value: &impl Serialize) {
    if enabled()
        && let Ok(bytes) = postcard::to_allocvec(value)
    {
        put(namespace, key, &bytes);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hash_includes_boundaries() {
        assert_ne!(super::key(&[b"ab", b"c"]), super::key(&[b"a", b"bc"]));
    }
}
