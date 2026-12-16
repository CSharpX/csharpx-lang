//! Local, disposable build data. Never consume entries from a checkout by
//! default. The directory, like the selected toolchain, must be trusted.
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{env, fs, io::Write, path::PathBuf, sync::OnceLock, time::Instant};
use tempfile::NamedTempFile;

static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();

pub fn disable() {
    let _ = ROOT.set(None);
}

fn root() -> Option<&'static PathBuf> {
    ROOT.get_or_init(|| {
        if cfg!(test) || env::var_os("CSXX_NO_CACHE").is_some_and(|v| v == "1") {
            return None;
        }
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
    })
    .as_ref()
}

pub fn enabled() -> bool {
    root().is_some()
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
