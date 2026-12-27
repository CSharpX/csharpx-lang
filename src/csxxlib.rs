//! Precompiled `.csxxlib` library archives bundling checked CSharpX source
//! metadata and pre-lowered LLVM bitcode (`.bc`).
use crate::{frontend::Snapshot, llvm, project::Project, sema, target::TargetSpec, tools};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const MAGIC: &[u8; 8] = b"CSXXLIB1";

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct CsxxLibSource {
    pub rel_path: String,
    pub content: String,
    pub implicit_usings: bool,
    // Version 1 treated the entire archive as one compilation unit.
    #[serde(default)]
    pub owner: usize,
    #[serde(default)]
    pub defines: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct CsxxLibMetadata {
    pub schema: u32,
    pub name: String,
    pub sdk_version: String,
    pub target: String,
    pub memory_profile: String,
    pub defines: Vec<String>,
    pub sources: Vec<CsxxLibSource>,
    pub bitcode_sha256: String,
}

pub fn is_valid_llvm_bitcode(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && (&bytes[..4] == b"BC\xc0\xde" || bytes[..4] == [0xde, 0xc0, 0x17, 0x0b])
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sanitize_rel_path(project_dir: &Path, file_path: &Path, index: usize) -> String {
    if let Ok(rel) = file_path.strip_prefix(project_dir) {
        let mut clean = Vec::new();
        for comp in rel.components() {
            if let std::path::Component::Normal(os) = comp
                && let Some(s) = os.to_str()
                && !s.is_empty()
                && s != "."
                && s != ".."
            {
                clean.push(s);
            }
        }
        if !clean.is_empty() {
            return clean.join("/");
        }
    }
    let fallback = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unit.csxx");
    format!("dep_{index}_{fallback}")
}

pub fn emit(
    project: &Project,
    snapshot: &Snapshot<'_>,
    release: bool,
    target: Option<TargetSpec>,
    output_dir: Option<&Path>,
    reserve_stdout: bool,
) -> Result<PathBuf> {
    ensure!(
        project.is_library,
        "error CSXX2012: --emit-csxxlib requires a Library project (<OutputType>Library</OutputType>)"
    );
    let program = snapshot.analyze(sema::Mode::Library)?;
    let ir = llvm::emit_library_for_target(&program, !release, target);
    let bitcode = tools::compile_ir_to_bitcode(
        &ir,
        release,
        target,
        project.memory_profile,
        project.target_cpu.as_deref(),
        reserve_stdout,
    )?;
    ensure!(
        is_valid_llvm_bitcode(&bitcode),
        "clang did not produce valid LLVM bitcode (.bc)"
    );
    let effective_target = target.unwrap_or_else(TargetSpec::host);
    let mut sources = Vec::with_capacity(snapshot.sources.len());
    for (idx, src) in snapshot.sources.iter().enumerate() {
        sources.push(CsxxLibSource {
            rel_path: sanitize_rel_path(&project.directory, src.path, idx),
            content: src.text.clone(),
            implicit_usings: project.implicit_usings_files.contains(src.path),
            owner: src.owner_id,
            defines: Some(src.defines.to_vec()),
        });
    }
    let meta = CsxxLibMetadata {
        schema: 2,
        name: project.name.clone(),
        sdk_version: env!("CARGO_PKG_VERSION").to_owned(),
        target: effective_target.triple.to_owned(),
        memory_profile: project.memory_profile.as_str().to_owned(),
        defines: snapshot.defines.clone(),
        sources,
        bitcode_sha256: sha256_hex(&bitcode),
    };
    let meta_json = serde_json::to_vec(&meta).context("serializing .csxxlib metadata")?;
    let meta_len = u32::try_from(meta_json.len()).context(".csxxlib metadata too large")?;
    let bc_len = bitcode.len() as u64;

    let mut archive = Vec::with_capacity(8 + 4 + meta_json.len() + 8 + bitcode.len());
    archive.extend_from_slice(MAGIC);
    archive.extend_from_slice(&meta_len.to_le_bytes());
    archive.extend_from_slice(&meta_json);
    archive.extend_from_slice(&bc_len.to_le_bytes());
    archive.extend_from_slice(&bitcode);

    let profile = tools::profile(release);
    let default_dir = if let Some(spec) = target {
        project
            .directory
            .join("bin")
            .join(spec.triple)
            .join(profile)
    } else {
        project.directory.join("bin").join(profile)
    };
    let dest_dir = output_dir.unwrap_or(&default_dir);
    fs::create_dir_all(dest_dir).with_context(|| format!("creating {}", dest_dir.display()))?;
    let out_path = dest_dir.join(format!("{}.csxxlib", project.name));
    fs::write(&out_path, &archive).with_context(|| format!("writing {}", out_path.display()))?;
    Ok(out_path)
}

pub fn inspect(path: &Path) -> Result<(CsxxLibMetadata, Vec<u8>, String)> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        bytes.len() >= 20 && &bytes[..8] == MAGIC,
        "{}: invalid .csxxlib archive header (expected CSXXLIB1)",
        path.display()
    );
    let bundle_hash = sha256_hex(&bytes);
    let meta_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    ensure!(
        meta_len <= bytes.len() - 20,
        "{}: truncated .csxxlib metadata",
        path.display()
    );
    let meta: CsxxLibMetadata = serde_json::from_slice(&bytes[12..12 + meta_len])
        .with_context(|| format!("{}: malformed .csxxlib metadata JSON", path.display()))?;
    ensure!(
        matches!(meta.schema, 1 | 2),
        "{}: unsupported .csxxlib schema {}",
        path.display(),
        meta.schema
    );
    let bc_off = 12 + meta_len;
    let bc_len = u64::from_le_bytes(bytes[bc_off..bc_off + 8].try_into().unwrap());
    ensure!(
        bc_len == (bytes.len() - bc_off - 8) as u64,
        "{}: corrupted .csxxlib bitcode payload length",
        path.display()
    );
    let bitcode = bytes[bc_off + 8..].to_vec();
    ensure!(
        is_valid_llvm_bitcode(&bitcode),
        "{}: embedded payload is not valid LLVM bitcode",
        path.display()
    );
    ensure!(
        sha256_hex(&bitcode) == meta.bitcode_sha256,
        "{}: .csxxlib bitcode SHA-256 mismatch",
        path.display()
    );
    Ok((meta, bitcode, bundle_hash))
}

pub struct Unpacked {
    pub target: String,
    pub memory_profile: String,
    pub sources: Vec<UnpackedSource>,
}

pub struct UnpackedSource {
    pub path: PathBuf,
    pub implicit_usings: bool,
    pub owner: usize,
    pub defines: Vec<String>,
}

pub fn unpack_sources(path: &Path, cache_root: &Path) -> Result<Unpacked> {
    let (meta, bitcode, bundle_hash) = inspect(path)?;
    let dir = cache_root.join(bundle_hash);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let bc_path = dir.join("module.bc");
    if fs::read(&bc_path).ok().as_deref() != Some(bitcode.as_slice()) {
        fs::write(&bc_path, &bitcode).with_context(|| format!("writing {}", bc_path.display()))?;
    }
    ensure!(
        !meta.sources.is_empty(),
        "{}: no library sources",
        path.display()
    );
    let mut sources = Vec::with_capacity(meta.sources.len());
    for (idx, src) in meta.sources.into_iter().enumerate() {
        let (owner, defines) = if meta.schema == 1 {
            (0, meta.defines.clone())
        } else {
            (
                src.owner,
                src.defines
                    .with_context(|| format!("{}: missing source configuration", path.display()))?,
            )
        };
        ensure!(
            defines.iter().all(|d| !d.is_empty() && !d.contains(';')),
            "{}: invalid conditional symbol",
            path.display()
        );
        let rel = Path::new(&src.rel_path);
        if rel.has_root()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || rel.extension().and_then(|e| e.to_str()) != Some("csxx")
        {
            bail!(
                "{}: unsafe relative path '{}' inside .csxxlib",
                path.display(),
                src.rel_path
            );
        }
        let dst = dir.join(format!("{idx:03}")).join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::read_to_string(&dst).ok().as_deref() != Some(src.content.as_str()) {
            fs::write(&dst, src.content.as_bytes())
                .with_context(|| format!("extracting {}", dst.display()))?;
        }
        sources.push(UnpackedSource {
            path: dst.canonicalize()?,
            implicit_usings: src.implicit_usings,
            owner,
            defines,
        });
    }
    Ok(Unpacked {
        target: meta.target,
        memory_profile: meta.memory_profile,
        sources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_bundle_uses_archive_defines_and_rejects_invalid_sizes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("legacy.csxxlib");
        let payload = b"BC\xc0\xde";
        let json = serde_json::json!({
            "schema":1, "name":"legacy", "sdk_version":"0.37.0-beta.1",
            "target":TargetSpec::host().triple, "memory_profile":"Managed",
            "defines":["LEGACY"], "bitcode_sha256":sha256_hex(payload),
            "sources":[{"rel_path":"Legacy.csxx","implicit_usings":true,"content":"// legacy"}]
        })
        .to_string();
        let archive = |size: u64| {
            fs::write(
                &path,
                [
                    MAGIC.as_slice(),
                    &(json.len() as u32).to_le_bytes(),
                    json.as_bytes(),
                    &size.to_le_bytes(),
                    payload,
                ]
                .concat(),
            )
            .unwrap();
        };
        archive(payload.len() as u64);
        let data = unpack_sources(&path, &temp.path().join("cache")).unwrap();
        assert_eq!(data.sources[0].defines, ["LEGACY"]);
        assert_eq!(data.sources[0].owner, 0);
        assert!(data.sources[0].implicit_usings);
        archive(u64::MAX);
        assert!(
            inspect(&path)
                .unwrap_err()
                .to_string()
                .contains("payload length")
        );
    }
}
