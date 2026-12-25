//! Deterministic compile-time source generators (`<SourceGenerator Include="..." />`).
//!
//! Supports `.csxx` CSharpX source generators (compiled natively and cached by SHA-256)
//! as well as `.wasm` WASI source generators (executed via `wasmtime` when present).
//! Generated `.g.csxx` files are emitted into `<project>/obj/generated/<gen_name>/`
//! and cached across builds whenever generator code and project source files are unchanged.

use crate::cache;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Serialize, Deserialize)]
struct CachedGeneratorOutput {
    files: Vec<(String, Vec<u8>)>,
}

pub fn run_project_generators(
    project_dir: &Path,
    generators: &[PathBuf],
    input_sources: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    if generators.is_empty() {
        return Ok(vec![]);
    }
    let mut sorted_inputs = input_sources.to_vec();
    sorted_inputs.sort_unstable();

    // Hash all project source paths and contents once for deterministic caching.
    let mut inputs_hasher = Sha256::new();
    for src in &sorted_inputs {
        let rel = src.strip_prefix(project_dir).unwrap_or(src);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        inputs_hasher.update((rel_str.len() as u64).to_le_bytes());
        inputs_hasher.update(rel_str.as_bytes());
        let bytes =
            fs::read(src).with_context(|| format!("cannot read source {}", src.display()))?;
        inputs_hasher.update((bytes.len() as u64).to_le_bytes());
        inputs_hasher.update(&bytes);
    }
    let inputs_digest = inputs_hasher.finalize();

    let generated_root = project_dir.join("obj").join("generated");
    let mut all_generated = Vec::new();

    for (idx, gen_rel) in generators.iter().enumerate() {
        let gen_path = project_dir.join(gen_rel);
        ensure!(
            gen_path.is_file(),
            "error CSXX4011: source generator '{}' does not exist",
            gen_path.display()
        );
        let gen_bytes = fs::read(&gen_path)
            .with_context(|| format!("cannot read generator {}", gen_path.display()))?;
        let stem = gen_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("generator");
        let safe_stem: String = stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let out_dir = generated_root.join(format!("{idx}_{safe_stem}"));

        let key = cache::key(&[
            b"source-gen-v1",
            gen_rel.to_string_lossy().as_bytes(),
            &gen_bytes,
            &inputs_digest,
        ]);

        if let Some(cached) = cache::read::<CachedGeneratorOutput>("generators", &key) {
            all_generated.extend(materialize_outputs(&out_dir, &cached.files)?);
            continue;
        }

        if out_dir.exists() {
            fs::remove_dir_all(&out_dir).with_context(|| {
                format!("cannot clean generator output dir {}", out_dir.display())
            })?;
        }
        fs::create_dir_all(&out_dir)
            .with_context(|| format!("cannot create {}", out_dir.display()))?;

        let ext = gen_path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let stdout = match ext {
            "csxx" => run_csxx_generator(project_dir, &gen_path, &out_dir, &sorted_inputs)?,
            "wasm" => run_wasi_generator(project_dir, &gen_path, &out_dir, &sorted_inputs)?,
            _ => bail!(
                "error CSXX4011: unsupported source generator extension '{}' (expected .csxx or .wasm)",
                gen_path.display()
            ),
        };

        let mut collected = collect_generated_files(&out_dir)?;
        // Also support stdout-based generators that print generated C# directly.
        if collected.is_empty() && !stdout.iter().all(|b| b.is_ascii_whitespace()) {
            let default_name = format!("{safe_stem}.g.csxx");
            collected.push((default_name, stdout));
        }
        let paths = materialize_outputs(&out_dir, &collected)?;
        cache::write(
            "generators",
            &key,
            &CachedGeneratorOutput { files: collected },
        );
        all_generated.extend(paths);
    }

    all_generated.sort_unstable();
    Ok(all_generated)
}

fn run_csxx_generator(
    project_dir: &Path,
    gen_path: &Path,
    out_dir: &Path,
    inputs: &[PathBuf],
) -> Result<Vec<u8>> {
    let exe = std::env::current_exe().context("cannot locate running csxx compiler binary")?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(project_dir)
        .env("CSXX_GENERATOR_PROJECT_DIR", project_dir)
        .env("CSXX_GENERATOR_OUTPUT_DIR", out_dir)
        .arg("run")
        .arg(gen_path)
        .arg("--")
        .arg(out_dir);
    for src in inputs {
        cmd.arg(src);
    }
    let output = cmd
        .output()
        .with_context(|| format!("failed to launch source generator {}", gen_path.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        bail!(
            "error CSXX4011: source generator '{}' failed:\n{}{}",
            gen_path.display(),
            stderr,
            stdout
        );
    }
    Ok(output.stdout)
}

fn run_wasi_generator(
    project_dir: &Path,
    gen_path: &Path,
    out_dir: &Path,
    inputs: &[PathBuf],
) -> Result<Vec<u8>> {
    let runtime = std::env::var("CSXX_WASI_RUNTIME").unwrap_or_else(|_| "wasmtime".into());
    let mut cmd = Command::new(&runtime);
    cmd.current_dir(project_dir)
        .arg("run")
        .arg(format!("--dir={}", project_dir.display()))
        .arg(format!("--dir={}", out_dir.display()))
        .arg(gen_path)
        .arg(out_dir);
    for src in inputs {
        cmd.arg(src);
    }
    let output = cmd.output().with_context(|| {
        format!(
            "error CSXX4011: could not start WASI runtime '{}' for generator '{}' (install wasmtime or use a .csxx generator)",
            runtime,
            gen_path.display()
        )
    })?;
    if !output.status.success() {
        bail!(
            "error CSXX4011: WASI source generator '{}' failed:\n{}",
            gen_path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}

fn collect_generated_files(out_dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    if !out_dir.is_dir() {
        return Ok(out);
    }
    let mut stack = vec![out_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "csxx") {
                let rel = path
                    .strip_prefix(out_dir)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = fs::read(&path)?;
                out.push((rel, bytes));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn materialize_outputs(out_dir: &Path, files: &[(String, Vec<u8>)]) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::with_capacity(files.len());
    for (rel, bytes) in files {
        let dst = out_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        let unchanged = fs::read(&dst)
            .ok()
            .is_some_and(|existing| existing == *bytes);
        if !unchanged {
            fs::write(&dst, bytes)?;
        }
        paths.push(dst);
    }
    paths.sort_unstable();
    Ok(paths)
}
