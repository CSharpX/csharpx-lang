//! Observe the public CLI, file bytes and program exit status across the ABI.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn invoke(dir: &Path, args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn console_files_and_arguments_preserve_text() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("Echo.csxx"),
        r#"using System;
using System.IO;
class Program {
    static int Main(string[] argv) {
        if (argv.Length != 2 || argv[1] != "--flag") return 1;
        string file = argv[0];
        if (File.Exists(file)) return 2;
        string line = Console.ReadLine();
        if (line == null || Console.ReadLine() != "" || Console.ReadLine() != null) return 3;
        Console.Write(line.Length);
        Console.WriteLine(" units");
        File.WriteAllText(file, "data\0" + line);
        File.AppendAllText(file, "\n");
        if (!File.Exists(file)) return 4;
        Console.Write(File.ReadAllText(file));
        Console.Error.Write("Done");
        Console.Error.WriteLine("!");
        return 17;
    }
}"#,
    )
    .unwrap();
    let name = "data 🦀.txt";
    let result = invoke(
        dir,
        &["run", "Echo.csxx", "--", name, "--flag"],
        "A🚀\r\n\n".as_bytes(),
    );
    assert_eq!(result.status.code(), Some(17), "{result:?}");
    assert_eq!(result.stdout, "3 units\ndata\0A🚀\n".as_bytes());
    assert!(result.stderr.ends_with(b"Done!\n"), "{result:?}");
    assert_eq!(fs::read(dir.join(name)).unwrap(), "data\0A🚀\n".as_bytes());
}

#[test]
fn invalid_inputs_fail_in_native_code() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("Read.csxx"),
        r#"using System;
using System.IO;
if (args.Length == 0) Console.WriteLine(File.ReadAllText("missing.txt"));
else if (args.Length == 1) Console.WriteLine(int.Parse(args[0]));
else Console.WriteLine(double.Parse(args[1]));"#,
    )
    .unwrap();
    let build = invoke(dir, &["build", "--release", "Read.csxx"], b"");
    assert!(build.status.success(), "{build:?}");
    for (args, message) in [
        (&[][..], "cannot open"),
        (&["1!"], "invalid integer"),
        (&["0", "1e"], "invalid floating-point number"),
    ] {
        let result = Command::new(dir.join(format!("bin/Release/Read{EXE_SUFFIX}")))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{result:?}"
        );
    }
}

#[test]
fn native_test_harness_skips_main_and_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::create_dir(dir.join("Lib")).unwrap();
    fs::write(
        dir.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
      <ItemGroup><ProjectReference Include="Lib/Lib.csxxproj"/></ItemGroup>
    </Project>"#,
    )
    .unwrap();
    fs::write(
        dir.join("Lib/Lib.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
      <PropertyGroup><OutputType>Library</OutputType></PropertyGroup>
    </Project>"#,
    )
    .unwrap();
    fs::write(
        dir.join("Lib/Lib.csxx"),
        r#"public class Lib {
        public static bool TestDependency() => true;
    }"#,
    )
    .unwrap();
    fs::write(
        dir.join("App.csxx"),
        r#"class App {
        static void Main() { System.Console.WriteLine("unexpected"); }
        public static bool TestFail() => false;
        public static bool TestPass() => Lib.TestDependency();
        private static bool TestHidden() => false;
    }"#,
    )
    .unwrap();
    let result = invoke(dir, &["test"], b"");
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stdout, b"FAIL App.TestFail\nPASS App.TestPass\n");
    assert!(
        dir.join(format!("bin/Debug/App.tests{EXE_SUFFIX}"))
            .is_file()
    );
    assert!(!dir.join(format!("bin/Debug/App{EXE_SUFFIX}")).exists());

    let result = invoke(dir, &["test", "Lib", "--release"], b"");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"PASS Lib.TestDependency\n");
    fs::write(dir.join("App.csxx"), "return 1;").unwrap();
    let result = invoke(dir, &["test"], b"");
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("no tests found"),
        "{result:?}"
    );
}
