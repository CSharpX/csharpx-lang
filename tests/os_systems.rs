//! End-to-end integration tests for CSharpX native OS & systems programming:
//! 1. Target/profile-aware `#if` preprocessor, `OperatingSystem`, `RuntimeInformation`, and `[DllImport(..., SetLastError = true)]`
//! 2. Raw `System.Net.Sockets` (TCP, UDP, Unix Domain Socket, zero-copy `Span<byte>`) and cross-platform `System.IO.Pipes`
//! 3. Interactive streaming `Process.Start` (`stdin`/`stdout`/`stderr` pipes, `WaitForExit(ms)`, `WaitForExitAsync`, `Kill`)
//! 4. Zero-copy `MemoryMappedFile`, `FileInfo`, symlinks, hardlinks, `UnixFileMode`, `FileStream.Lock`, and `Microsoft.Win32.Registry`

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn csxx() -> Command {
    Command::new(env!("CARGO_BIN_EXE_csxx"))
}

fn run_ok(cmd: &mut Command) -> Output {
    let out = cmd.output().expect("failed to execute command");
    assert!(
        out.status.success(),
        "command {:?} failed:\nstdout:\n{}\nstderr:\n{}",
        cmd,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn compile_c_shared_lib(dir: &Path, name: &str, c_src: &str) -> std::path::PathBuf {
    let c_file = dir.join(format!("{name}.c"));
    fs::write(&c_file, c_src).unwrap();
    let dylib = if cfg!(target_os = "macos") {
        dir.join(format!("lib{name}.dylib"))
    } else if cfg!(windows) {
        dir.join(format!("{name}.dll"))
    } else {
        dir.join(format!("lib{name}.so"))
    };
    let clang = std::env::var("CSXX_CLANG").unwrap_or_else(|_| "clang".into());
    let mut cmd = Command::new(clang);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.arg("-shared");
        if !cfg!(windows) {
            cmd.arg("-fPIC");
        }
    }
    cmd.arg("-O2").arg(&c_file).arg("-o").arg(&dylib);
    run_ok(&mut cmd);
    dylib
}

#[test]
fn preprocessor_platform_detection_and_pinvoke_set_last_error() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // 1. Cross-target `#if` conditional compilation & target-aware OperatingSystem/RuntimeInformation IR.
    let cross_file = root.join("CrossPreproc.csxx");
    fs::write(
        &cross_file,
        r#"
using System;
using System.Runtime.InteropServices;

#define LOCAL_FLAG
#define TEMP_DROP
#undef TEMP_DROP

#if !CSHARPX
#error CSHARPX must always be defined
#endif

#if TEMP_DROP
#error TEMP_DROP was undefined
#endif

Console.WriteLine(Banner.Pick());

#region PlatformBanner
class Banner
{
    public static string Pick()
    {
#if WINDOWS && X64
        return "PREP_WIN_X64:" + RuntimeInformation.RuntimeIdentifier;
#elif LINUX && ARM64 && UNIX
        return "PREP_LINUX_ARM64:" + RuntimeInformation.RuntimeIdentifier;
#elif MACOS && ARM64 && POSIX
        return "PREP_MAC_ARM64:" + RuntimeInformation.RuntimeIdentifier;
#elif WASM && WASM32 && !UNIX
        return "PREP_WASM32:" + RuntimeInformation.RuntimeIdentifier;
#else
        return "PREP_OTHER:" + RuntimeInformation.RuntimeIdentifier;
#endif
    }
}
#endregion
"#,
    )
    .unwrap();

    for (target, expected_ir_literal) in [
        ("x86_64-pc-windows-msvc", "PREP_WIN_X64"),
        ("aarch64-unknown-linux-gnu", "PREP_LINUX_ARM64"),
        ("aarch64-apple-darwin", "PREP_MAC_ARM64"),
    ] {
        let ir = String::from_utf8(
            run_ok(
                csxx()
                    .arg("--no-cache")
                    .arg("emit-ir")
                    .arg(&cross_file)
                    .arg("--target")
                    .arg(target),
            )
            .stdout,
        )
        .unwrap();
        assert!(
            ir.contains(expected_ir_literal),
            "target {target} missing {expected_ir_literal} in IR"
        );
    }

    // Also verify `csxx check --target windows-x64` type-checks the Windows branch without LLVM.
    run_ok(
        csxx()
            .arg("--no-cache")
            .arg("check")
            .arg(&cross_file)
            .arg("--target")
            .arg("windows-x64"),
    );

    // Verify active `#error` fails at exact file:line:column.
    let err_file = root.join("ActiveError.csxx");
    fs::write(
        &err_file,
        "using System;\n#if CSHARPX\n#error deliberate failure here\n#endif\nConsole.WriteLine(1);\n",
    )
    .unwrap();
    let bad = csxx()
        .arg("--no-cache")
        .arg("check")
        .arg(&err_file)
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        stderr.contains(":3:1: error CSXX1002: #error: deliberate failure here"),
        "unexpected stderr: {stderr}"
    );

    // 2. Build a shared C library that sets OS LastError / errno and verify SetLastError = true
    //    both under CSXX_GC_STRESS=1 (Managed) and under --no-gc (Freestanding), plus <DefineConstants>.
    let dylib = compile_c_shared_lib(
        root,
        "lasterr_probe",
        r#"
#include <stdint.h>
#ifdef _WIN32
#include <windows.h>
#define EXPORT __declspec(dllexport)
#else
#include <errno.h>
#define EXPORT __attribute__((visibility("default")))
#endif

EXPORT int32_t fail_with_code(int32_t code) {
#ifdef _WIN32
    SetLastError((DWORD)code);
#else
    errno = (int)code;
#endif
    return -1;
}

EXPORT int32_t clobber_without_capture(int32_t code) {
#ifdef _WIN32
    SetLastError((DWORD)code);
#else
    errno = (int)code;
#endif
    return 77;
}
"#,
    );
    let dylib_escaped = dylib.to_string_lossy().replace('\\', "\\\\");

    let proj_dir = root.join("SysProbeApp");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(
        proj_dir.join("SysProbeApp.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <DefineConstants>FEATURE_ALPHA;FEATURE_BETA</DefineConstants>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();
    fs::write(
        proj_dir.join("Program.csxx"),
        format!(
            r##"
using System;
using System.Runtime.InteropServices;

static class NativeErr
{{
    [DllImport("{dylib_escaped}", EntryPoint = "fail_with_code", SetLastError = true, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    public static extern int FailCaptured(int code);

    [DllImport("{dylib_escaped}", EntryPoint = "clobber_without_capture", SetLastError = false)]
    public static extern int FailUncaptured(int code);
}}

class Program
{{
    static void Main()
    {{
        string rawHashInString = @"line1
#error this is inside a verbatim string, not a directive!
line3";
        if (!rawHashInString.Contains("#error")) throw new Exception("bad string");

        int flags = 0;
#if FEATURE_ALPHA && (FEATURE_BETA == true) && !FEATURE_GAMMA && MANAGED
        flags = 99;
#endif
        Console.WriteLine("FLAGS=" + flags);

        bool hostMatch = false;
#if WINDOWS
        hostMatch = OperatingSystem.IsWindows() && RuntimeInformation.IsOSPlatform(OSPlatform.Windows) && OperatingSystem.IsOSPlatform("windows");
#elif MACOS
        hostMatch = OperatingSystem.IsMacOS() && RuntimeInformation.IsOSPlatform(OSPlatform.OSX) && OperatingSystem.IsOSPlatform("osx");
#elif LINUX
        hostMatch = OperatingSystem.IsLinux() && RuntimeInformation.IsOSPlatform(OSPlatform.Linux) && OperatingSystem.IsOSPlatform("linux");
#endif
        Console.WriteLine("HOST=" + hostMatch);
        Console.WriteLine("BITS64=" + (Environment.Is64BitProcess && Environment.Is64BitOperatingSystem));
        Console.WriteLine("PAGE=" + (Environment.SystemPageSize >= 4096));
        Console.WriteLine("USER=" + (Environment.UserName.Length > 0));
        Console.WriteLine("PATH=" + ((Environment.ProcessPath ?? "").Length > 0));
        Console.WriteLine("ARCH=" + (RuntimeInformation.ProcessArchitecture == Architecture.X64 || RuntimeInformation.ProcessArchitecture == Architecture.Arm64));
        Console.WriteLine("FW=" + RuntimeInformation.FrameworkDescription);

        Marshal.SetLastPInvokeError(0);
        int r1 = NativeErr.FailCaptured(42);
        // Trigger heap allocations to verify captured P/Invoke error is preserved across GC!
        string noise = "";
        for (int i = 0; i < 64; i++) noise = "alloc_" + i;
        int captured = Marshal.GetLastPInvokeError();
        int winAlias = Marshal.GetLastWin32Error();
        int r2 = NativeErr.FailUncaptured(99);
        int still42 = Marshal.GetLastPInvokeError();

        Marshal.SetLastSystemError(17);
        int sysErr = Marshal.GetLastSystemError();
        Console.WriteLine($"ERR={{r1}}:{{captured}}:{{winAlias}}:{{r2}}:{{still42}}:{{sysErr}}:{{noise.Length > 0}}");
    }}
}}
"##
        ),
    )
    .unwrap();

    let out = run_ok(
        csxx()
            .arg("--no-cache")
            .arg("run")
            .arg(&proj_dir)
            .env("CSXX_GC_STRESS", "1"),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("FLAGS=99"), "{stdout}");
    assert!(stdout.contains("HOST=True"), "{stdout}");
    assert!(stdout.contains("BITS64=True"), "{stdout}");
    assert!(stdout.contains("PAGE=True"), "{stdout}");
    assert!(stdout.contains("USER=True"), "{stdout}");
    assert!(stdout.contains("PATH=True"), "{stdout}");
    assert!(stdout.contains("ARCH=True"), "{stdout}");
    assert!(stdout.contains("FW=CSharpX Native AOT"), "{stdout}");
    assert!(stdout.contains("ERR=-1:42:42:77:42:17:True"), "{stdout}");

    // 3. Freestanding (--no-gc) verification of `#if FREESTANDING`, `OperatingSystem`, and `SetLastError = true`.
    let nogc_file = root.join("NoGcErr.csxx");
    fs::write(
        &nogc_file,
        format!(
            r#"
using System;
using System.Runtime.InteropServices;

#if !FREESTANDING || !NO_GC || MANAGED
#error expected FREESTANDING and NO_GC symbols
#endif

Marshal.SetLastPInvokeError(0);
int rc = NativeNoGc.FailCaptured(37);
bool osKnown = OperatingSystem.IsWindows() || OperatingSystem.IsLinux() || OperatingSystem.IsMacOS();
if (rc == -1 && Marshal.GetLastPInvokeError() == 37 && osKnown && Environment.SystemPageSize >= 4096)
{{
    Console.WriteLine("NOGC_OK");
}}

static class NativeNoGc
{{
    [DllImport("{dylib_escaped}", EntryPoint = "fail_with_code", SetLastError = true)]
    public static extern int FailCaptured(int code);
}}
"#
        ),
    )
    .unwrap();
    let nogc_out = run_ok(
        csxx()
            .arg("--no-cache")
            .arg("run")
            .arg(&nogc_file)
            .arg("--no-gc"),
    );
    assert_eq!(String::from_utf8_lossy(&nogc_out.stdout).trim(), "NOGC_OK");
}

#[test]
fn raw_sockets_tcp_udp_unix_domain_and_named_pipes_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let uds_path = root.join("csxx_uds.sock");
    let uds_escaped = uds_path.to_string_lossy().replace('\\', "\\\\");
    let pipe_name = format!("csxx_test_pipe_{}", std::process::id());

    let app = root.join("NetIpc.csxx");
    fs::write(
        &app,
        format!(
            r#"
using System;
using System.IO;
using System.IO.Pipes;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading.Tasks;

class Program
{{
    static int SendSpanProbe(Socket sock)
    {{
        Span<byte> frame = stackalloc byte[4];
        frame[0] = (byte)'Z';
        frame[1] = (byte)'E';
        frame[2] = (byte)'R';
        frame[3] = (byte)'O';
        return sock.Send((ReadOnlySpan<byte>)frame);
    }}

    static string RecvSpanProbe(Socket sock)
    {{
        Span<byte> frame = stackalloc byte[4];
        int got = sock.Receive(frame);
        if (got != 4) return "BAD:" + got;
        var arr = new byte[4];
        for (int i = 0; i < 4; i++) arr[i] = frame[i];
        return Encoding.UTF8.GetString(arr);
    }}

    static async Task Main()
    {{
        // 1. TCP loopback (TcpListener + TcpClient + NetworkStream + zero-copy Span<byte> + async)
        using var listener = new TcpListener("127.0.0.1", 0);
        listener.Start();
        int tcpPort = listener.LocalPort;
        if (tcpPort <= 0) throw new Exception("invalid ephemeral TCP port");

        Task<TcpClient> acceptTask = listener.AcceptTcpClientAsync();
        using var client = new TcpClient();
        await client.ConnectAsync("127.0.0.1", tcpPort);
        client.NoDelay = true;
        using TcpClient accepted = await acceptTask;

        if (SendSpanProbe(client.Client) != 4) throw new Exception("SendSpan failed");
        string zeroTag = RecvSpanProbe(accepted.Client);

        NetworkStream cStream = client.GetStream();
        NetworkStream sStream = accepted.GetStream();
        byte[] ping = Encoding.UTF8.GetBytes("PING_TCP");
        await client.Client.SendAsync(ping, 0, ping.Length);
        byte[] gotTcp = await accepted.Client.ReceiveBytesAsync(64);
        string tcpMsg = Encoding.UTF8.GetString(gotTcp);

        using var mem = new MemoryStream(Encoding.UTF8.GetBytes("PONG_STREAM"));
        mem.CopyTo(sStream);
        var replyBuf = new byte[11];
        int replyLen = cStream.Read(replyBuf, 0, replyBuf.Length);
        string replyMsg = Encoding.UTF8.GetString(replyBuf, 0, replyLen);
        Console.WriteLine($"TCP={{zeroTag}}:{{tcpMsg}}:{{replyMsg}}");

        // 2. UDP loopback
        using var udpServer = new UdpClient("127.0.0.1", 0);
        using var udpClient = new UdpClient("127.0.0.1", 0);
        byte[] dgram = Encoding.UTF8.GetBytes("HELLO_UDP");
        udpClient.Send(dgram, dgram.Length, "127.0.0.1", udpServer.LocalPort);
        IPEndPoint senderEp;
        byte[] rxUdp = udpServer.Receive(out senderEp);
        Console.WriteLine($"UDP={{Encoding.UTF8.GetString(rxUdp)}}:{{senderEp.Port == udpClient.LocalPort}}");

        // 3. Unix Domain Socket (AF_UNIX) loopback
        string sockPath = "{uds_escaped}";
        if (File.Exists(sockPath)) File.Delete(sockPath);
        using (var udsServer = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified))
        using (var udsClient = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified))
        {{
            var ep = new UnixDomainSocketEndPoint(sockPath);
            udsServer.Bind(ep);
            udsServer.Listen(8);
            Task<Socket> udsAccept = udsServer.AcceptAsync();
            await udsClient.ConnectAsync(ep);
            using Socket udsPeer = await udsAccept;
            udsClient.Send(Encoding.UTF8.GetBytes("UDS_OK"));
            var ubuf = new byte[16];
            int un = udsPeer.Receive(ubuf, 0, ubuf.Length);
            Console.WriteLine("UDS=" + Encoding.UTF8.GetString(ubuf, 0, un));
        }}
        if (File.Exists(sockPath)) File.Delete(sockPath);

        // 4. Cross-platform Named Pipes (NamedPipeServerStream + NamedPipeClientStream + timeout)
        string pName = "{pipe_name}";
        using (var pipeSrv = new NamedPipeServerStream(pName, PipeDirection.InOut, 1))
        using (var pipeCli = new NamedPipeClientStream(".", pName, PipeDirection.InOut))
        {{
            Task waitConn = pipeSrv.WaitForConnectionAsync();
            await pipeCli.ConnectAsync(3000);
            await waitConn;
            if (!pipeSrv.IsConnected || !pipeCli.IsConnected) throw new Exception("pipe not connected");

            byte[] pReq = Encoding.UTF8.GetBytes("PIPE_PING");
            pipeCli.Write(pReq, 0, pReq.Length);
            pipeCli.Flush();

            var pBuf = new byte[32];
            int pn = pipeSrv.Read(pBuf, 0, pBuf.Length);
            string pGot = Encoding.UTF8.GetString(pBuf, 0, pn);

            byte[] pAck = Encoding.UTF8.GetBytes("PIPE_PONG");
            pipeSrv.Write(pAck, 0, pAck.Length);
            int an = pipeCli.Read(pBuf, 0, pBuf.Length);
            string aGot = Encoding.UTF8.GetString(pBuf, 0, an);
            Console.WriteLine($"PIPE={{pGot}}:{{aGot}}");
        }}

        bool timedOut = false;
        using (var missingCli = new NamedPipeClientStream(".", pName + "_nonexistent", PipeDirection.InOut))
        {{
            try
            {{
                missingCli.Connect(25);
            }}
            catch (TimeoutException)
            {{
                timedOut = true;
            }}
        }}
        Console.WriteLine("PIPE_TIMEOUT=" + timedOut);
    }}
}}
"#
        ),
    )
    .unwrap();

    let out = run_ok(csxx().arg("--no-cache").arg("run").arg(&app));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("TCP=ZERO:PING_TCP:PONG_STREAM"), "{stdout}");
    assert!(stdout.contains("UDP=HELLO_UDP:True"), "{stdout}");
    assert!(stdout.contains("UDS=UDS_OK"), "{stdout}");
    assert!(stdout.contains("PIPE=PIPE_PING:PIPE_PONG"), "{stdout}");
    assert!(stdout.contains("PIPE_TIMEOUT=True"), "{stdout}");
}

#[test]
fn interactive_streaming_process_start_pipes_timeout_and_kill() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Build a portable native child executable so this test works identically on Linux, macOS, and Windows.
    let child_src = root.join("ChildWorker.csxx");
    fs::write(
        &child_src,
        r#"
using System;
using System.Threading;

if (args.Length > 0 && args[0] == "--hang")
{
    Console.WriteLine("READY");
    Thread.Sleep(30000);
    return 0;
}

string tag = Environment.GetEnvironmentVariable("CSXX_CHILD_TAG") ?? "none";
while (true)
{
    string? line = Console.ReadLine();
    if (line == null) break;
    if (line == "ERR")
    {
        Console.Error.WriteLine("STDERR:" + tag);
    }
    else
    {
        Console.WriteLine("ECHO:" + tag + ":" + line);
    }
}
Environment.Exit(42);
return 42;
"#,
    )
    .unwrap();
    let child_exe = String::from_utf8(
        run_ok(
            csxx()
                .arg("--no-cache")
                .arg("build")
                .arg(&child_src)
                .arg("--print-path"),
        )
        .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let child_escaped = child_exe.replace('\\', "\\\\");

    let parent_src = root.join("ParentSupervisor.csxx");
    fs::write(
        &parent_src,
        format!(
            r#"
using System;
using System.Diagnostics;
using System.Threading.Tasks;

class Program
{{
    static async Task Main()
    {{
        var psi = new ProcessStartInfo("{child_escaped}");
        psi.RedirectStandardInput = true;
        psi.RedirectStandardOutput = true;
        psi.RedirectStandardError = true;
        psi.Environment["CSXX_CHILD_TAG"] = "stream7";

        using (Process proc = Process.Start(psi))
        {{
            if (proc.Id <= 0) throw new Exception("invalid child PID");
            proc.WriteInputLine("first");
            string? r1 = proc.ReadOutputLine();
            proc.WriteInputLine("second");
            string? r2 = proc.ReadOutputLine();
            proc.WriteInputLine("ERR");
            proc.CloseInput();
            string? r3 = proc.ReadOutputLine();
            string errText = proc.ReadErrorToEnd().Trim();
            await proc.WaitForExitAsync();
            Console.WriteLine($"STREAM={{r1}}|{{r2}}|{{r3 == null}}|{{errText}}|{{proc.HasExited}}|{{proc.ExitCode}}");
        }}

        // Hanging process timeout + Kill() verification
        var hangInfo = new ProcessStartInfo("{child_escaped}", new string[] {{ "--hang" }});
        hangInfo.RedirectStandardOutput = true;
        using (Process hung = Process.Start(hangInfo))
        {{
            string? ready = hung.ReadOutputLine();
            bool exitedEarly = hung.WaitForExit(30);
            hung.Kill();
            bool exitedAfterKill = hung.WaitForExit(5000);
            Console.WriteLine($"KILL={{ready}}:{{exitedEarly}}:{{exitedAfterKill}}:{{hung.HasExited}}");
        }}
    }}
}}
"#
        ),
    )
    .unwrap();

    let out = run_ok(csxx().arg("--no-cache").arg("run").arg(&parent_src));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout
            .contains("STREAM=ECHO:stream7:first|ECHO:stream7:second|True|STDERR:stream7|True|42"),
        "{stdout}"
    );
    assert!(stdout.contains("KILL=READY:False:True:True"), "{stdout}");
}

#[test]
fn memory_mapped_files_symlinks_hardlinks_unix_modes_locks_and_registry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Helper child process that tries to acquire a conflicting byte-range lock on an already-locked file.
    let locker_src = root.join("LockProbe.csxx");
    fs::write(
        &locker_src,
        r#"
using System;
using System.IO;

using var fs = File.Open(args[0], FileMode.Open);
try
{
    fs.Lock(0, 64);
    fs.Unlock(0, 64);
    Console.WriteLine("LOCK_ACQUIRED");
}
catch (IOException)
{
    Console.WriteLine("LOCK_BLOCKED");
}
"#,
    )
    .unwrap();
    let locker_exe = String::from_utf8(
        run_ok(
            csxx()
                .arg("--no-cache")
                .arg("build")
                .arg(&locker_src)
                .arg("--print-path"),
        )
        .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let locker_escaped = locker_exe.replace('\\', "\\\\");
    let work_escaped = root.to_string_lossy().replace('\\', "\\\\");

    let app = root.join("MmfFsReg.csxx");
    fs::write(
        &app,
        format!(
            r#"
using System;
using System.Buffers.Binary;
using System.Diagnostics;
using System.IO;
using System.IO.MemoryMappedFiles;
using Microsoft.Win32;

class Program
{{
    static unsafe void WriteViaPointer(MemoryMappedViewAccessor view)
    {{
        byte* p = view.AsPointer();
        p[16] = 0xCA;
        p[17] = 0xFE;
    }}

    static void Main()
    {{
        string dir = "{work_escaped}";
        string mmfPath = Path.Combine(dir, "mapped.bin");

        // 1. File-backed MemoryMappedFile with zero-copy Span<byte>, unsafe byte*, and scalar accessors
        using (var mmf = MemoryMappedFile.CreateFromFile(mmfPath, 4096L, MemoryMappedFileAccess.ReadWrite))
        using (var view = mmf.CreateViewAccessor(0L, 256L))
        {{
            Span<byte> span = view.AsSpan();
            BinaryPrimitives.WriteInt64LittleEndian(span, 0x0102030405060708L);
            WriteViaPointer(view);
            view.Write(32L, 3.5);
            view.Flush();
        }}

        using (var mmfRo = MemoryMappedFile.CreateFromFile(mmfPath, 0L, MemoryMappedFileAccess.Read))
        using (var roView = mmfRo.CreateViewAccessor(0L, 256L, MemoryMappedFileAccess.Read))
        {{
            ReadOnlySpan<byte> ro = roView.AsReadOnlySpan();
            long magic = BinaryPrimitives.ReadInt64LittleEndian(ro);
            int cafe = ((int)roView.ReadByte(16L) << 8) | (int)roView.ReadByte(17L);
            double dbl = roView.ReadDouble(32L);
            bool blockedWrite = false;
            try
            {{
                var _ = roView.AsSpan();
            }}
            catch (NotSupportedException)
            {{
                blockedWrite = true;
            }}
            Console.WriteLine($"MMF_FILE={{magic == 0x0102030405060708L}}:{{cafe == 0xCAFE}}:{{dbl == 3.5}}:{{blockedWrite}}");
        }}

        // 2. Named shared memory across two independent MemoryMappedFile instances
        string mapName = "csxx_shm_" + Environment.ProcessId;
        using (var shmA = MemoryMappedFile.CreateOrOpen(mapName, 1024L))
        using (var shmB = MemoryMappedFile.CreateOrOpen(mapName, 1024L))
        using (var viewA = shmA.CreateViewAccessor())
        using (var viewB = shmB.CreateViewAccessor())
        {{
            viewA.Write(0L, 987654321);
            int seen = viewB.ReadInt32(0L);
            Console.WriteLine("MMF_SHM=" + (seen == 987654321));
        }}

        // 3. FileInfo, hard links, symbolic links, and UnixFileMode
        string origPath = Path.Combine(dir, "orig.txt");
        File.WriteAllText(origPath, "hello_os_files");
        var fi = new FileInfo(origPath);
        bool fiOk = fi.Exists && fi.Length == 14L && fi.Name == "orig.txt" && fi.Extension == ".txt" && fi.LastWriteTimeUtc.Year >= 2024;

        string hardPath = Path.Combine(dir, "hard.txt");
        File.CreateHardLink(hardPath, origPath);
        File.WriteAllText(hardPath, "updated_via_hardlink");
        bool hardOk = File.ReadAllText(origPath) == "updated_via_hardlink";

        bool symOk = false;
        string symPath = Path.Combine(dir, "sym.txt");
        try
        {{
            FileInfo symInfo = File.CreateSymbolicLink(symPath, origPath);
            string? target = File.ResolveLinkTarget(symPath);
            symOk = symInfo.LinkTarget != null && target != null && File.ReadAllText(symPath) == "updated_via_hardlink";
        }}
        catch (UnauthorizedAccessException)
        {{
            // Unprivileged Windows hosts without Developer Mode disallow symlink creation.
            symOk = OperatingSystem.IsWindows();
        }}

        bool modeOk = false;
        if (OperatingSystem.IsWindows())
        {{
            try
            {{
                var _ = File.GetUnixFileMode(origPath);
            }}
            catch (PlatformNotSupportedException)
            {{
                modeOk = true;
            }}
        }}
        else
        {{
            UnixFileMode desired = UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute | UnixFileMode.GroupRead;
            File.SetUnixFileMode(origPath, desired);
            UnixFileMode actual = File.GetUnixFileMode(origPath);
            string folder = Path.Combine(dir, "private-mapping");
            Directory.CreateDirectory(folder);
            File.SetUnixFileMode(folder, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
            var directoryAsFile = new FileInfo(folder);
            bool refused = false;
            try {{ var _ = directoryAsFile.Length; }}
            catch (FileNotFoundException) {{ refused = true; }}
            modeOk = actual == desired && (int)File.GetUnixFileMode(folder) == 448 &&
                refused && !directoryAsFile.Exists && !File.Exists(folder);
            Directory.Delete(folder);
        }}
        Console.WriteLine($"FS={{fiOk}}:{{hardOk}}:{{symOk}}:{{modeOk}}");

        // 4. Cross-process FileStream.Lock / Unlock verification
        string lockFile = Path.Combine(dir, "lock.dat");
        File.WriteAllText(lockFile, "0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz");
        using (var fs = File.Open(lockFile, FileMode.Open))
        {{
            fs.Lock(0L, 64L);
            ProcessResult whileLocked = Process.Run("{locker_escaped}", new string[] {{ lockFile }});
            fs.Unlock(0L, 64L);
            ProcessResult afterUnlocked = Process.Run("{locker_escaped}", new string[] {{ lockFile }});
            Console.WriteLine($"LOCK={{whileLocked.StandardOutput.Trim()}}:{{afterUnlocked.StandardOutput.Trim()}}");
        }}

        // 5. Microsoft.Win32.Registry platform behavior
        bool regOk = false;
        if (OperatingSystem.IsWindows())
        {{
            string testSubKey = @"Software\CSharpX_Test_" + Guid.NewGuid().ToString("N");
            using (RegistryKey hkcu = Registry.CurrentUser)
            {{
                using (RegistryKey sub = hkcu.CreateSubKey(testSubKey, true))
                {{
                    sub.SetValue("Greeting", "HelloWin32");
                    sub.SetValue("Port", 8080);
                    sub.SetValue("Counter64", 9000000000L);
                    sub.SetBytes("Blob", new byte[] {{ 1, 2, 3, 4 }});
                    byte[]? blob = sub.GetBytes("Blob");
                    regOk = sub.GetString("Greeting") == "HelloWin32"
                        && sub.GetInt32("Port", 0) == 8080
                        && sub.GetInt64("Counter64", 0L) == 9000000000L
                        && blob != null && blob.Length == 4 && blob[3] == 4
                        && sub.GetValueNames().Length == 4
                        && sub.DeleteValue("Port");
                }}
                hkcu.DeleteSubKeyTree(testSubKey);
            }}
        }}
        else
        {{
            try
            {{
                using var _ = Registry.CurrentUser;
            }}
            catch (PlatformNotSupportedException)
            {{
                regOk = true;
            }}
        }}
        Console.WriteLine("REG=" + regOk);
    }}
}}
"#
        ),
    )
    .unwrap();

    let out = run_ok(csxx().arg("--no-cache").arg("run").arg(&app));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("MMF_FILE=True:True:True:True"), "{stdout}");
    assert!(stdout.contains("MMF_SHM=True"), "{stdout}");
    assert!(stdout.contains("FS=True:True:True:True"), "{stdout}");
    assert!(
        stdout.contains("LOCK=LOCK_BLOCKED:LOCK_ACQUIRED"),
        "{stdout}"
    );
    assert!(stdout.contains("REG=True"), "{stdout}");
}
