//! Cache only the inputs and a digest of an already installed device library.
//! Never restore executable code from a cached build record.
use super::Backend;
use crate::{cache, tools};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const STAGE: &str = "gpu-device";

#[derive(Serialize, Deserialize)]
pub(super) struct Record {
    paths: Vec<PathBuf>,
    signature: String,
    output: String,
}

pub(super) struct Manifest {
    key: String,
    depfile: PathBuf,
    driver: PathBuf,
}

impl Manifest {
    pub(super) fn probe(
        backend: Backend,
        cmd: &Command,
        device_key: &str,
        source: &Path,
        output: &Path,
    ) -> Option<Self> {
        if !cache::enabled() {
            return None;
        }
        let driver = tools::selected_path(cmd);
        if !driver.is_absolute() || !driver.is_file() {
            return None;
        }
        let version = Command::new(&driver).arg("--version").output().ok()?;
        if !version.status.success() {
            return None;
        }
        let banner = format!(
            "{}{}",
            String::from_utf8_lossy(&version.stdout),
            String::from_utf8_lossy(&version.stderr)
        );
        // Unsupported wrappers must still be able to compile normally.
        match backend {
            Backend::Cpu if !["clang", "g++", "GCC"].iter().any(|s| banner.contains(s)) => {
                return None;
            }
            Backend::Nvidia if !banner.contains("nvcc") => return None,
            Backend::Ascend | Backend::AscendA2 => {
                let help = Command::new(&driver).arg("--help").output().ok()?;
                let text = String::from_utf8_lossy(&help.stdout);
                if !help.status.success() || !text.contains("-MD ") || !text.contains("-MF ") {
                    return None;
                }
            }
            _ => {}
        }
        let mut key = vec![
            device_key.as_bytes().to_vec(),
            backend.name().as_bytes().to_vec(),
            driver.as_os_str().as_encoded_bytes().to_vec(),
            std::path::absolute(output)
                .ok()?
                .as_os_str()
                .as_encoded_bytes()
                .to_vec(),
            env::current_dir()
                .ok()?
                .as_os_str()
                .as_encoded_bytes()
                .to_vec(),
            version.stdout,
            version.stderr,
        ];
        for arg in cmd.get_args() {
            key.push(arg.as_encoded_bytes().to_vec());
        }
        for name in [
            "PATH",
            "CPATH",
            "CPLUS_INCLUDE_PATH",
            "C_INCLUDE_PATH",
            "LIBRARY_PATH",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DEVELOPER_DIR",
            "SDKROOT",
            "MACOSX_DEPLOYMENT_TARGET",
            "SOURCE_DATE_EPOCH",
            "CUDA_HOME",
            "CUDA_PATH",
            "NVCC_PREPEND_FLAGS",
            "NVCC_APPEND_FLAGS",
            "NVCC_CCBIN",
            "ASCEND_HOME_PATH",
            "ASCEND_TOOLKIT_HOME",
            "ASCEND_OPP_PATH",
            "ASCEND_AICPU_PATH",
        ] {
            if let Some(value) = env::var_os(name) {
                key.push(name.as_bytes().to_vec());
                key.push(value.as_encoded_bytes().to_vec());
            }
        }
        Some(Self {
            key: cache::key(&key.iter().map(Vec::as_slice).collect::<Vec<_>>()),
            depfile: source.with_extension("d"),
            driver,
        })
    }

    pub(super) fn matches(&self, output: &Path) -> bool {
        cache::read::<Record>(STAGE, &self.key).is_some_and(|r| {
            cache::file_signature(&r.paths).as_ref() == Some(&r.signature)
                && output_digest(output).as_ref() == Some(&r.output)
        })
    }

    pub(super) fn record_dependencies(&self, cmd: &mut Command) {
        cmd.args(["-MD", "-MF"]).arg(&self.depfile);
    }

    pub(super) fn capture(&self, source: &Path, library: &Path) -> Option<Record> {
        let contents = fs::read_to_string(&self.depfile).ok()?;
        let mut paths = dependencies(&contents, source)?;
        paths.push(self.driver.clone());
        // Include important SDK components outside the header search graph.
        if let Some(prefix) = self.driver.canonicalize().ok()?.parent()?.parent() {
            for name in [
                "bin/ptxas",
                "bin/nvlink",
                "nvvm/bin/cicc",
                "nvvm/libdevice/libdevice.10.bc",
                "version.cfg",
                "version.json",
            ] {
                paths.push(prefix.join(name));
            }
        }
        Some(Record {
            signature: cache::file_signature(&paths)?,
            output: output_digest(library)?,
            paths,
        })
    }

    pub(super) fn publish(&self, record: &Record) {
        cache::write(STAGE, &self.key, record);
    }
}

fn output_digest(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }
    Some(cache::key(&[&fs::read(path).ok()?]))
}

// Clang and nvcc write Make rules. Ignore the random staging filenames,
// handle escaped spaces and continuations, and fail closed for multiple
// targets/rules, shell expansions or filenames we cannot identify.
fn dependencies(rule: &str, source: &Path) -> Option<Vec<PathBuf>> {
    let lines = rule.replace("\\\r\n", " ").replace("\\\n", " ");
    let (_, deps) = lines.trim().split_once(':')?;
    if deps.contains([':', '$', '\n', '\r']) {
        return None;
    }
    let mut paths = Vec::new();
    let mut name = String::new();
    let mut escaped = false;
    for c in deps.chars().chain([' ']) {
        if escaped {
            name.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c.is_whitespace() {
            if !name.is_empty() {
                paths.push(PathBuf::from(std::mem::take(&mut name)));
            }
        } else {
            name.push(c);
        }
    }
    if !name.is_empty() || paths.len() < 2 {
        return None;
    }
    // Apple's driver lists SDKSettings.json before the translation unit.
    let index = paths.iter().position(|p| p == source).or_else(|| {
        let source = source.canonicalize().ok()?;
        paths
            .iter()
            .position(|p| p.canonicalize().ok().as_ref() == Some(&source))
    })?;
    paths.remove(index);
    if !paths.iter().all(|p| p.is_file()) {
        return None;
    }
    Some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_syntax_and_missing_inputs_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().join("x.cpp");
        let h = temp.path().join("header with spaces.h");
        fs::write(&p, "").unwrap();
        fs::write(&h, "").unwrap();
        let escape = |p: &Path| p.to_string_lossy().replace(' ', "\\ ");
        let rule = format!("out: {} \\\n {}\n", escape(&p), escape(&h));
        assert_eq!(dependencies(&rule, &p), Some(vec![h.clone()]));
        assert_eq!(
            dependencies(&format!("out: {} {}", escape(&h), escape(&p)), &p),
            Some(vec![h.clone()])
        );
        assert!(dependencies(&rule, &temp.path().join("other.cpp")).is_none());
        assert!(dependencies(&(rule.clone() + "more: dep"), &p).is_none());
        assert!(dependencies(&rule.replace("header", "$VAR"), &p).is_none());
        fs::remove_file(h).unwrap();
        assert!(dependencies(&rule, &p).is_none());
    }
}
