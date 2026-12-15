//! The compiler emits textual LLVM IR. Only the final native build needs Clang.
use crate::project::Project;
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::{NamedTempFile, tempdir, tempdir_in};

fn tool(variable: &str, default: &str) -> Command {
    Command::new(env::var_os(variable).unwrap_or_else(|| default.into()))
}

fn link(ir: &Path, output: &Path, release: bool) -> Result<()> {
    let status = tool("CSXX_CLANG", "clang")
        .args([
            "-x",
            "ir",
            "-Wno-override-module",
            if release { "-O2" } else { "-O0" },
        ])
        .arg(ir)
        .arg("-o")
        .arg(output)
        .status()
        .context("could not start clang (set CSXX_CLANG to its path)")?;
    ensure!(status.success(), "clang failed ({status})");
    Ok(())
}

pub fn build(project: &Project, ir: &str, release: bool) -> Result<PathBuf> {
    let profile = if release { "Release" } else { "Debug" };
    let obj = project.directory.join("obj").join(profile);
    let bin = project.directory.join("bin").join(profile);
    for dir in [&obj, &bin] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Keep concurrent builds separate and never replace a working binary on a link failure.
    let mut ll = NamedTempFile::new_in(&obj)?;
    ll.write_all(ir.as_bytes())?;
    let work = tempdir_in(&bin)?;
    let name = format!("{}{}", project.name, env::consts::EXE_SUFFIX);
    let executable = bin.join(&name);
    let staged = work.path().join(name);
    link(ll.path(), &staged, release)?;
    ll.persist(obj.join(format!("{}.ll", project.name)))?;
    fs::rename(staged, &executable)?;
    Ok(executable)
}

pub fn doctor() -> Result<()> {
    println!(
        "csxx {} ({}-{})",
        env!("CARGO_PKG_VERSION"),
        env::consts::OS,
        env::consts::ARCH
    );
    for (variable, name) in [
        ("CSXX_CLANG", "clang"),
        ("CSXX_CLANG_FORMAT", "clang-format"),
    ] {
        match tool(variable, name).arg("--version").output() {
            Ok(info) if info.status.success() => println!(
                "{}",
                String::from_utf8_lossy(&info.stdout)
                    .lines()
                    .next()
                    .unwrap_or(name)
            ),
            _ => println!("{name} unavailable (configure {variable})"),
        }
    }
    let work = tempdir()?;
    let ll = work.path().join("probe.ll");
    fs::write(
        &ll,
        "define i32 @main() {\n  %a = alloca i32\n  store i32 0, ptr %a\n  ret i32 0\n}\n",
    )?;
    link(&ll, &work.path().join("probe"), true)?;
    println!("LLVM IR compilation and native linking passed.");
    Ok(())
}

fn formatted(input: &[u8]) -> Result<Vec<u8>> {
    let mut child = tool("CSXX_CLANG_FORMAT", "clang-format")
        .args([
            "--assume-filename=Program.cs",
            "--style={BasedOnStyle: Microsoft, SortIncludes: Never}",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("could not start clang-format (set CSXX_CLANG_FORMAT to its path)")?;
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| -> Result<_> {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output()?;
        writer.join().unwrap()?;
        Ok(output)
    })?;
    ensure!(
        output.status.success(),
        "clang-format failed ({})",
        output.status
    );
    ensure!(
        !output.stdout.is_empty() || input.is_empty(),
        "clang-format returned empty output"
    );
    Ok(output.stdout)
}

pub fn format(project: &Project, check: bool) -> Result<()> {
    let mut changes = Vec::new();
    for path in &project.files {
        let input = fs::read(path)?;
        let result = formatted(&input)?;
        if input != result {
            changes.push((path, result));
        }
    }
    if check && !changes.is_empty() {
        for (path, _) in changes {
            eprintln!("Would format {}", path.display());
        }
        bail!("formatting differences found");
    }
    for (path, result) in changes {
        let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
        temp.write_all(&result)?;
        temp.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
        temp.persist(path)?;
        eprintln!("Formatted {}", path.display());
    }
    Ok(())
}
