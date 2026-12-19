//! Cross-compile a closed scalar entry with Clang. The only code in the
//! executable is the actual optimized .csxx section. The certificate checks
//! the *entire file*, independently of this ELF reader and writer.
use crate::{hir::Program, llvm, project::Project, tools};
use anyhow::{Context, Result, bail, ensure};
use std::{fs, io::Write, path::PathBuf};
use tempfile::{NamedTempFile, tempdir};

fn read<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(offset..)
        .and_then(|s| s.get(..N))
        .context("truncated ELF field")?
        .try_into()
        .context("invalid ELF field")
}
fn word(data: &[u8], offset: usize) -> Result<usize> {
    usize::try_from(u64::from_le_bytes(read(data, offset)?)).context("ELF offset too large")
}
fn section<'a>(obj: &'a [u8], row: &[u8]) -> Result<&'a [u8]> {
    let start = word(row, 24)?;
    let len = word(row, 32)?;
    obj.get(start..)
        .and_then(|s| s.get(..len))
        .context("invalid object section range")
}

fn code(obj: &[u8]) -> Result<&[u8]> {
    ensure!(
        obj.starts_with(b"\x7fELF\x02\x01\x01") && read::<4>(obj, 16)? == [1, 0, 62, 0],
        "expected x86-64 ELF object"
    );
    let shoff = word(obj, 40)?;
    let size = u16::from_le_bytes(read(obj, 58)?) as usize;
    let count = u16::from_le_bytes(read(obj, 60)?) as usize;
    let strtab = u16::from_le_bytes(read(obj, 62)?) as usize;
    ensure!(
        size == 64 && count > 0 && strtab < count,
        "unsupported section table"
    );
    let rows = obj
        .get(shoff..)
        .and_then(|s| s.get(..size * count))
        .context("truncated section table")?;
    let names = section(obj, &rows[strtab * size..])?;
    let mut found = None;
    for (i, row) in rows.chunks_exact(size).enumerate() {
        let offset = u32::from_le_bytes(read(row, 0)?) as usize;
        if names
            .get(offset..)
            .is_some_and(|s| s.starts_with(b".csxx\0"))
        {
            ensure!(
                found.is_none() && u32::from_le_bytes(read(row, 4)?) == 1 && word(row, 8)? == 6,
                "expected one read-only executable .csxx section"
            );
            found = Some((i, section(obj, row)?));
        }
    }
    let (id, bytes) = found.context("no .csxx section in Clang output")?;
    for row in rows.chunks_exact(size) {
        if matches!(u32::from_le_bytes(read(row, 4)?), 4 | 9)
            && u32::from_le_bytes(read(row, 44)?) as usize == id
        {
            bail!("entry contains relocations, expected a self-contained exit sequence");
        }
    }
    ensure!(
        (2..=64).contains(&bytes.len()),
        "unsupported LLVM entry length"
    );
    Ok(bytes)
}

// One RX load segment and one non-executable stack descriptor.
// formal/Elf.lean validates the header, file length and all entry bytes.
fn package(code: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    file.extend_from_slice(b"\x7fELF\x02\x01\x01");
    file.resize(16, 0);
    let base = 0x400000u64;
    let len = 176 + code.len() as u64;
    file.extend_from_slice(&[2, 0, 62, 0, 1, 0, 0, 0]);
    for n in [base + 176, 64, 0] {
        file.extend(n.to_le_bytes());
    }
    file.extend_from_slice(&[0, 0, 0, 0, 64, 0, 56, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
    for n in [
        1 | (5u64 << 32),
        0,
        base,
        base,
        len,
        len,
        4096,
        0x6474e551 | (6u64 << 32),
        0,
        0,
        0,
        0,
        0,
        16,
    ] {
        file.extend(n.to_le_bytes());
    }
    file.extend_from_slice(code);
    file
}

pub(super) fn compile(ir: &str) -> Result<Vec<u8>> {
    let dir = tempdir()?;
    let input = dir.path().join("input.ll");
    let obj = dir.path().join("program.o");
    fs::write(&input, ir)?;
    let result = tools::tool("CSXX_CLANG", "clang")
        .args([
            "--target=x86_64-unknown-linux-gnu",
            "-Wno-override-module",
            "-O2",
            "-c",
            "-x",
            "ir",
        ])
        .arg(&input)
        .arg("-o")
        .arg(&obj)
        .output()
        .context("could not start Clang for the x86-64 target")?;
    ensure!(
        result.status.success(),
        "LLVM compilation failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(package(code(&fs::read(obj)?)?))
}

pub(super) fn ir(program: &Program) -> Result<String> {
    let entry = program.entry.context("expected a closed Main")?;
    Ok(llvm::emit_exit(program, entry))
}

pub(super) fn install(project: &Project, bytes: &[u8]) -> Result<PathBuf> {
    let bin = project.directory.join("bin/Release/linux-x64");
    fs::create_dir_all(&bin)?;
    let path = bin.join(&project.name);
    let mut staged = NamedTempFile::new_in(&bin)?;
    staged.write_all(bytes)?;
    staged.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    staged.persist(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_objects_are_not_images() {
        for n in 0..80 {
            let mut input = vec![0u8; n];
            if n >= 20 {
                input[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
                input[16..20].copy_from_slice(&[1, 0, 62, 0]);
            }
            assert!(code(&input).is_err());
        }
    }
    #[test]
    fn packaging_preserves_every_byte() {
        let b = [0xb8, 231, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05];
        let file = package(&b);
        assert_eq!(word(&file, 24).unwrap(), 0x400000 + 176);
        assert_eq!(word(&file, 96).unwrap(), file.len());
        assert_eq!(&file[176..], b);
    }
}
