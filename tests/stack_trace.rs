use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::process::Command;

#[test]
fn captures_sync_fault_and_async_stack_traces_and_dwarf_locals() {
    let dir = tempfile::tempdir().unwrap();
    let csxx = env!("CARGO_BIN_EXE_csxx");
    let source = r#"using System;
using System.Threading.Tasks;

try
{
    Pipeline.RunStep(-5);
}
catch (OrderException ex)
{
    Console.WriteLine("SYNC_TRACE_OK=" + (ex.StackTrace.IndexOf("Pipeline.ParseAmount") >= 0 && ex.StackTrace.IndexOf("Pipeline.RunStep") >= 0));
    Console.WriteLine("TOSTRING_OK=" + (ex.ToString().StartsWith("OrderException: negative divisor") && ex.ToString().IndexOf(":line ") >= 0));
}

try
{
    Pipeline.RunStep(0);
}
catch (DivideByZeroException ex)
{
    Console.WriteLine("FAULT_TRACE_OK=" + (ex.StackTrace.IndexOf("Pipeline.ParseAmount") >= 0 && ex.StackTrace.IndexOf("Pipeline.RunStep") >= 0));
}

try
{
    await Pipeline.RunWorkerAsync(-1);
}
catch (OrderException ex)
{
    Console.WriteLine("ASYNC_TRACE_OK=" + (ex.StackTrace.IndexOf("Pipeline.ParseAmount") >= 0 && ex.StackTrace.IndexOf("Pipeline.RunWorkerAsync") >= 0));
}

if (args.Length > 0 && args[0] == "crash")
{
    Pipeline.RunStep(-9);
}

class OrderException : Exception
{
    public OrderException(string message) : base(message) {}
}

static class Pipeline
{
    public static int ParseAmount(int divisor)
    {
        if (divisor < 0)
        {
            throw new OrderException("negative divisor");
        }
        return 100 / divisor;
    }

    public static int RunStep(int divisor)
    {
        return ParseAmount(divisor) + 1;
    }

    public static async Task<int> RunWorkerAsync(int divisor)
    {
        int value = await Task.Run(() => RunStep(divisor));
        return value;
    }
}
"#;
    fs::write(dir.path().join("TraceDemo.csxx"), source).unwrap();

    for profile in [None, Some("--release")] {
        let mut cmd = Command::new(csxx);
        cmd.current_dir(dir.path()).args(["run", "TraceDemo.csxx"]);
        if let Some(flag) = profile {
            cmd.arg(flag);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "profile={profile:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(
            stdout,
            "SYNC_TRACE_OK=True\nTOSTRING_OK=True\nFAULT_TRACE_OK=True\nASYNC_TRACE_OK=True\n",
            "profile={profile:?}"
        );
    }

    // Verify Debug build emits full DWARF local variable declarations and compiles cleanly.
    let ll = fs::read_to_string(dir.path().join("obj/Debug/TraceDemo.ll")).unwrap();
    assert!(ll.contains("emissionKind: FullDebug"), "{ll}");
    assert!(ll.contains("!DILocalVariable(name: \"divisor\""), "{ll}");
    assert!(ll.contains("@llvm.dbg.declare"), "{ll}");

    // Verify unhandled exception prints stack frames on stderr.
    let exe = dir
        .path()
        .join(format!("bin/Release/TraceDemo{EXE_SUFFIX}"));
    let crash = Command::new(exe).arg("crash").output().unwrap();
    assert_eq!(crash.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&crash.stderr);
    assert!(
        stderr.contains("Unhandled exception: negative divisor"),
        "{stderr}"
    );
    assert!(stderr.contains("at Pipeline.ParseAmount()"), "{stderr}");
    assert!(stderr.contains("at Pipeline.RunStep()"), "{stderr}");
}
