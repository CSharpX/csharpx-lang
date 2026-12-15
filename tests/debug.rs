//! Line tables must survive native linking and stay out of release builds.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::{fs, process::Command};

fn check_line(ir: &str, instruction: &str, expected: usize) {
    let op = ir.lines().find(|line| line.contains(instruction)).unwrap();
    let (_, id) = op.rsplit_once(", !dbg ").unwrap();
    assert!(
        ir.contains(&format!("{id} = !DILocation(line: {expected},")),
        "missing source line {expected} for {op}"
    );
}

#[test]
fn source_locations_across_files_and_nested_statements() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(
        root.join("Lines.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )?;
    fs::write(
        root.join("Program.csxx"),
        "using System;\nint n = Helper.Twice(4);\nConsole.WriteLine(n);\n",
    )?;
    fs::write(
        root.join(r#"Helper "★"\.csxx"#),
        r#"static class Helper {
    public static int Twice(int n) {
        if (n > 0) {
            n += n;
        }
        return n;
    }
}"#,
    )?;
    for args in [&["run"][..], &["run", "--release"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(args)
            .output()?;
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, b"8\n");
        assert!(!String::from_utf8_lossy(&result.stderr).contains("ignoring invalid debug info"));
    }
    let ir = fs::read_to_string(root.join("obj/Debug/Lines.ll"))?;
    assert_eq!(ir.matches("!DICompileUnit(").count(), 2);
    assert!(ir.contains(r#"filename: "Helper \22\E2\98\85\22\5C.csxx""#));
    assert!(ir.contains(r#"!DISubprogram(name: "Helper.Twice""#));
    check_line(&ir, " = call i32 @csxx.", 2);
    check_line(&ir, "call void @csxx_print(", 3);
    check_line(&ir, "br i1 ", 3);
    check_line(&ir, " = add i32 ", 4);
    check_line(&ir, "ret i32 %v", 6);

    let symbols = if cfg!(target_os = "macos") {
        "bin/Debug/Lines.dSYM/Contents/Resources/DWARF/Lines"
    } else {
        "bin/Debug/Lines"
    };
    let bytes = fs::read(root.join(symbols))?;
    let filename = b"Program.csxx";
    assert!(bytes.windows(filename.len()).any(|s| s == filename));
    let release = fs::read_to_string(root.join("obj/Release/Lines.ll"))?;
    assert!(!release.contains("!dbg") && !release.contains("Program.csxx"));
    Ok(())
}
