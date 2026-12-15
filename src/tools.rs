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

const MINGW_CLANG: &str = "x86_64-w64-mingw32-clang.exe";

// The Windows installer can place a private LLVM-MinGW next to the SDK's
// bin directory. Only look relative to the installed compiler, never the project.
fn sdk_tool(exe: &Path, name: &str) -> Option<PathBuf> {
    let bin = exe.parent()?;
    if bin.file_name()? != "bin" {
        return None;
    }
    let path = bin.parent()?.join("toolchain/bin").join(match name {
        "clang" => MINGW_CLANG,
        "clang-format" => "clang-format.exe",
        _ => return None,
    });
    path.is_file().then_some(path)
}

fn tool(variable: &str, default: &str) -> Command {
    if let Some(path) = env::var_os(variable) {
        return Command::new(path);
    }
    if cfg!(all(windows, target_arch = "x86_64"))
        && let Some(path) = env::current_exe()
            .ok()
            .and_then(|exe| sdk_tool(&exe, default))
    {
        return Command::new(path);
    }
    Command::new(default)
}

#[derive(Clone, Copy, Default)]
pub struct Runtime {
    pub sqlite: bool,
    pub streams: bool,
    pub listener: bool,
    pub http: bool,
    pub json: bool,
    pub tasks: bool,
    pub queue: bool,
    pub channels: bool,
}

fn link(
    ir: &Path,
    output: &Path,
    release: bool,
    sources: &[PathBuf],
    features: Runtime,
) -> Result<()> {
    // Embed the runtime so a copied csxx executable remains self-contained.
    let mut runtime = NamedTempFile::new_in(output.parent().unwrap())?;
    if !sources.is_empty() {
        // Linked C code may interleave its own stdio reads with Console.
        runtime.write_all(b"#define CSXX_NATIVE_INPUT 1\n")?;
    }
    if features.tasks {
        runtime.write_all(b"#define CSXX_TASKS 1\n#define CSXX_FILES 1\n")?;
    }
    if features.listener {
        runtime.write_all(b"#define CSXX_LISTENER 1\n")?;
    }
    if features.channels {
        runtime.write_all(b"#define CSXX_CHANNELS 1\n")?;
    }
    if features.queue {
        runtime.write_all(b"#define CSXX_QUEUE 1\n")?;
    }
    if features.streams {
        runtime.write_all(b"#define CSXX_STREAMS 1\n")?;
    }
    if features.sqlite {
        runtime.write_all(b"#define CSXX_SQLITE 1\n")?;
    }
    runtime.write_all(include_bytes!("../runtime/csxx.c"))?;
    if features.sqlite {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/sqlite.c"))?;
    }
    if features.streams {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/streams.c"))?;
    }
    if features.listener {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/listener.c"))?;
    }
    if features.tasks {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/tasks.c"))?;
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/groups.c"))?;
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/files.c"))?;
        if features.listener {
            runtime.write_all(b"\n")?;
            runtime.write_all(include_bytes!("../runtime/listener_async.c"))?;
        }
        if features.streams {
            runtime.write_all(b"\n")?;
            runtime.write_all(include_bytes!("../runtime/stream_async.c"))?;
        }
    }
    if features.queue {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/queue.c"))?;
    }
    if features.channels {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/channels.c"))?;
    }
    if features.json {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/json.c"))?;
    }
    if features.http {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/http.c"))?;
    }
    let mut clang = tool("CSXX_CLANG", "clang");
    // csxx can be built with MSVC while the generated program targets MinGW.
    let mingw = cfg!(windows)
        && (cfg!(target_env = "gnu")
            || Path::new(clang.get_program())
                .file_name()
                .is_some_and(|n| n == MINGW_CLANG));
    if (features.tasks || features.queue) && cfg!(unix) {
        clang.arg("-pthread");
    }
    if !release && !cfg!(windows) {
        clang.arg("-gline-tables-only");
    }
    clang
        .args([
            "-x",
            "ir",
            "-Wno-override-module",
            if release { "-O2" } else { "-O0" },
        ])
        .arg(ir)
        .args(["-x", "c"])
        .arg(runtime.path())
        .args(sources);
    if features.listener && cfg!(windows) {
        if !mingw {
            clang.args(["-Xlinker", "ws2_32.lib"]);
        } else {
            clang.arg("-lws2_32");
        }
    }
    if features.http {
        if cfg!(windows) && !mingw {
            clang.args(["-Xlinker", "winhttp.lib"]);
        } else if cfg!(windows) {
            clang.arg("-lwinhttp");
        } else {
            clang.arg("-lcurl");
        }
    }
    if cfg!(target_os = "linux") {
        clang.arg("-lm");
    }
    if features.sqlite && cfg!(unix) {
        clang.arg("-lsqlite3");
    }
    if mingw {
        clang.arg("-lshell32");
    }
    let status = clang
        .arg("-o")
        .arg(output)
        .status()
        .context("could not start clang (set CSXX_CLANG to its path)")?;
    ensure!(status.success(), "clang failed ({status})");
    Ok(())
}

pub fn build(project: &Project, ir: &str, release: bool, features: Runtime) -> Result<PathBuf> {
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
    link(
        ll.path(),
        &staged,
        release,
        &project.native_sources,
        features,
    )?;
    if cfg!(target_os = "macos") && !release {
        // Clang runs dsymutil before discarding its temporary object files.
        // Keep the line tables next to the final binary. Only replace files
        // emitted by dsymutil, even if the destination already exists.
        let bundle = format!("{}.dSYM", project.name);
        let symbols = work.path().join(&bundle);
        if symbols.is_dir() {
            install_symbols(&symbols, &bin.join(bundle))?;
        }
    }
    ll.persist(obj.join(format!("{}.ll", project.name)))?;
    fs::rename(staged, &executable)?;
    Ok(executable)
}

fn install_symbols(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            install_symbols(&entry.path(), &target)?;
        } else {
            fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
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
        let mut command = tool(variable, name);
        println!(
            "{name} path: {}",
            Path::new(command.get_program()).display()
        );
        match command.arg("--version").output() {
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
    link(
        &ll,
        &work
            .path()
            .join(format!("probe{}", env::consts::EXE_SUFFIX)),
        true,
        &[],
        Runtime::default(),
    )?;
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
    for path in &project.own_files {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_toolchain_requires_the_sdk_layout_and_exact_tools() -> Result<()> {
        let root = tempdir()?;
        let exe = root.path().join("bin/csxx.exe");
        let tools = root.path().join("toolchain/bin");
        fs::create_dir_all(&tools)?;
        assert_eq!(sdk_tool(&exe, "clang"), None);
        for (name, file) in [("clang", MINGW_CLANG), ("clang-format", "clang-format.exe")] {
            let expected = tools.join(file);
            fs::write(&expected, b"")?;
            assert_eq!(sdk_tool(&exe, name), Some(expected));
            assert_eq!(sdk_tool(&root.path().join("other/csxx.exe"), name), None);
        }
        assert_eq!(sdk_tool(&exe, "unrelated"), None);
        Ok(())
    }
}
