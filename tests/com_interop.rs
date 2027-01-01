//! End-to-end integration tests for Native AOT Windows COM Interop (`[ComImport]`,
//! `[Guid]`, `[InterfaceType]`, `[CoClass]`, `new IComInterface()`, `QueryInterface`
//! via explicit casts and `as`, `[PreserveSig]`, `LPWStr` / `BStr` / `VariantBool`
//! marshaling, `HRESULT -> COMException`, deterministic `using` `IUnknown::Release()`,
//! `Freestanding (--no-gc)` COM support, and general C# reference downcasts / `as`).

use std::{fs, process::Command};

#[test]
fn aot_com_interop_new_interface_queryinterface_marshaling_hresult_and_release() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("ComApp.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Runtime.InteropServices;

NativeMockComServer.Install();

// 1. Direct C# `new IMyComInterface()` activation via [CoClass(typeof(MockShellLink))]!
{
    using var link = new IMockShellLink();
    bool isCom = Marshal.IsComObject(link);
    link.SetPath("C:\\Program Files\\CSharpX\\csxx.exe");
    link.GetPath(out string gotPath);

    // BSTR roundtrip with non-ASCII symbols and a UTF-16 surrogate pair
    string descIn = "★☀◇◆-🚀-CSharpX";
    string descOut = link.EchoBstr(descIn);

    // VariantBool (-1 / 0) + [PreserveSig]
    bool wasDirty0 = link.IsDirty();
    int rawHr = link.SetWorkingStep(42);
    int curStep = link.GetWorkingStep();

    // Returning a secondary [ComImport] interface via [out, retval]
    using IMockChildItem child = link.GetChild(7);
    int childId = child.GetId();

    // 2. QueryInterface via `as` and explicit cast onto a Dual interface (vtable offset 7!)
    IMockPersistFile? persist = link as IMockPersistFile;
    bool hasPersist = persist != null;
    persist!.Save("C:\\Temp\\app.lnk", true);
    bool wasDirtyAfterSave = link.IsDirty();

    // Negative HRESULT -> COMException with exact HResult!
    int caughtHr = 0;
    try
    {
        persist.Save("FAIL", false);
    }
    catch (COMException ex)
    {
        caughtHr = ex.HResult;
    }

    // Unsupported interface: `as` returns null, explicit cast throws InvalidCastException
    IMockUnsupported? nope = link as IMockUnsupported;
    bool invalidCastCaught = false;
    try
    {
        var _ = (IMockUnsupported)link;
    }
    catch (InvalidCastException)
    {
        invalidCastCaught = true;
    }

    // Raw IUnknown roundtrip: GetIUnknownForObject -> GetObjectForIUnknown<T> -> Release
    IntPtr rawUnk = Marshal.GetIUnknownForObject(link);
    using (var wrapped = Marshal.GetObjectForIUnknown<IMockPersistFile>(rawUnk))
    {
        wrapped.GetCurFile(out string savedFile);
        if (savedFile != "C:\\Temp\\app.lnk") throw new Exception("bad savedFile");
    }
    Marshal.Release(rawUnk);

    // Release `persist` RCW explicitly
    Marshal.ReleaseComObject(persist);

    Console.WriteLine($"com1:{isCom},{gotPath == "C:\\Program Files\\CSharpX\\csxx.exe"},{descOut == descIn},{wasDirty0},{rawHr},{curStep},{childId},{hasPersist},{wasDirtyAfterSave},{caughtHr == unchecked((int)0x80070005)},{nope == null},{invalidCastCaught}");
}

// After exiting all `using` scopes, live COM refcount across all objects must be 0!
int liveAfterUsing = NativeMockComServer.TotalRefCount;

// 3. `new CoClass()` + explicit cast + use-after-ReleaseComObject protection (0x80131527)
var rawCo = new MockShellLink();
var castedLink = (IMockShellLink)rawCo;
Marshal.ReleaseComObject(rawCo);
castedLink.SetWorkingStep(99);
int step99 = castedLink.GetWorkingStep();
int afterFinal = Marshal.FinalReleaseComObject(castedLink);
int disposedHr = 0;
try
{
    castedLink.GetWorkingStep();
}
catch (COMException ex)
{
    disposedHr = ex.HResult;
}
int liveFinal = NativeMockComServer.TotalRefCount;
Console.WriteLine($"com2:{liveAfterUsing},{step99},{afterFinal},{disposedHr == unchecked((int)0x80131527)},{liveFinal}");

// 4. Managed C# reference `as` and explicit downcasts `(Derived)baseExpr`
Animal dogAsAnimal = new Dog("Rex");
Animal catAsAnimal = new Cat();
Animal? nullAnimal = null;
Dog? okDog = dogAsAnimal as Dog;
Cat? wrongCat = dogAsAnimal as Cat;
Dog? nullCastDog = (Dog?)nullAnimal;
bool managedInvalidCast = false;
try
{
    var _ = (Cat)dogAsAnimal;
}
catch (InvalidCastException)
{
    managedInvalidCast = true;
}
Console.WriteLine($"casts:{okDog != null && okDog.Bark() == "Rex"},{wrongCat == null},{nullCastDog == null},{catAsAnimal as Cat != null},{managedInvalidCast}");

abstract class Animal { }
sealed class Dog : Animal
{
    private readonly string name;
    public Dog(string name) { this.name = name; }
    public string Bark() => name;
}
class Cat : Animal { }

[ComImport]
[Guid("11111111-2222-3333-4444-555555555501")]
class MockShellLink
{
    public extern MockShellLink();
}

[ComImport]
[Guid("11111111-2222-3333-4444-555555555502")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
[CoClass(typeof(MockShellLink))]
interface IMockShellLink
{
    void SetPath([MarshalAs(UnmanagedType.LPWStr)] string path);
    void GetPath([MarshalAs(UnmanagedType.LPWStr)] out string path);
    [return: MarshalAs(UnmanagedType.BStr)]
    string EchoBstr([MarshalAs(UnmanagedType.BStr)] string input);
    [return: MarshalAs(UnmanagedType.VariantBool)]
    bool IsDirty();
    [PreserveSig]
    int SetWorkingStep(int step);
    int GetWorkingStep();
    IMockChildItem GetChild(int id);
}

[ComImport]
[Guid("11111111-2222-3333-4444-555555555503")]
[InterfaceType(ComInterfaceType.InterfaceIsDual)]
interface IMockPersistFile
{
    void Save([MarshalAs(UnmanagedType.LPWStr)] string fileName, [MarshalAs(UnmanagedType.VariantBool)] bool remember);
    void GetCurFile([MarshalAs(UnmanagedType.LPWStr)] out string fileName);
}

[ComImport]
[Guid("11111111-2222-3333-4444-555555555504")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMockChildItem
{
    int GetId();
}

[ComImport]
[Guid("11111111-2222-3333-4444-555555555599")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMockUnsupported
{
    void Never();
}

// In-process native C-ABI COM server with genuine dual-interface tear-off vtables.
static class NativeMockComServer
{
    public static int TotalRefCount = 0;

    private static Guid ClsidShellLink;
    private static Guid IidIUnknown;
    private static Guid IidShellLink;
    private static Guid IidPersistFile;
    private static Guid IidChildItem;

    private static IntPtr ShellVtbl;
    private static IntPtr PersistVtbl;
    private static IntPtr ChildVtbl;

    // Native object layout (64 bytes):
    // [0]:  void* shellVtbl      (this == &obj[0] for IMockShellLink / IUnknown)
    // [8]:  void* persistVtbl    (tear-off subobject at &obj[8] for IMockPersistFile)
    // [16]: int refCount
    // [20]: int step
    // [24]: int dirty
    // [32]: IntPtr pathUni
    // [40]: IntPtr savedUni
    public static void Install()
    {
        ClsidShellLink = Guid.Parse("11111111-2222-3333-4444-555555555501");
        IidIUnknown    = Guid.Parse("00000000-0000-0000-C000-000000000046");
        IidShellLink   = Guid.Parse("11111111-2222-3333-4444-555555555502");
        IidPersistFile = Guid.Parse("11111111-2222-3333-4444-555555555503");
        IidChildItem   = Guid.Parse("11111111-2222-3333-4444-555555555504");

        int pSize = IntPtr.Size;
        // IMockShellLink: 3 IUnknown + 7 methods = 10 slots
        ShellVtbl = Marshal.AllocHGlobal(pSize * 10);
        Marshal.WriteIntPtr(ShellVtbl, pSize * 0, Marshal.GetFunctionPointer(Shell_QI));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 1, Marshal.GetFunctionPointer(Shell_AddRef));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 2, Marshal.GetFunctionPointer(Shell_Release));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 3, Marshal.GetFunctionPointer(Shell_SetPath));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 4, Marshal.GetFunctionPointer(Shell_GetPath));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 5, Marshal.GetFunctionPointer(Shell_EchoBstr));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 6, Marshal.GetFunctionPointer(Shell_IsDirty));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 7, Marshal.GetFunctionPointer(Shell_SetWorkingStep));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 8, Marshal.GetFunctionPointer(Shell_GetWorkingStep));
        Marshal.WriteIntPtr(ShellVtbl, pSize * 9, Marshal.GetFunctionPointer(Shell_GetChild));

        // IMockPersistFile (InterfaceIsDual): 3 IUnknown + 4 IDispatch + 2 methods = 9 slots
        PersistVtbl = Marshal.AllocHGlobal(pSize * 9);
        Marshal.WriteIntPtr(PersistVtbl, pSize * 0, Marshal.GetFunctionPointer(Persist_QI));
        Marshal.WriteIntPtr(PersistVtbl, pSize * 1, Marshal.GetFunctionPointer(Persist_AddRef));
        Marshal.WriteIntPtr(PersistVtbl, pSize * 2, Marshal.GetFunctionPointer(Persist_Release));
        Marshal.WriteIntPtr(PersistVtbl, pSize * 7, Marshal.GetFunctionPointer(Persist_Save));
        Marshal.WriteIntPtr(PersistVtbl, pSize * 8, Marshal.GetFunctionPointer(Persist_GetCurFile));

        // IMockChildItem: 3 IUnknown + 1 method = 4 slots
        ChildVtbl = Marshal.AllocHGlobal(pSize * 4);
        Marshal.WriteIntPtr(ChildVtbl, pSize * 0, Marshal.GetFunctionPointer(Child_QI));
        Marshal.WriteIntPtr(ChildVtbl, pSize * 1, Marshal.GetFunctionPointer(Child_AddRef));
        Marshal.WriteIntPtr(ChildVtbl, pSize * 2, Marshal.GetFunctionPointer(Child_Release));
        Marshal.WriteIntPtr(ChildVtbl, pSize * 3, Marshal.GetFunctionPointer(Child_GetId));

        Marshal.RegisterComFactory(ClsidShellLink, Marshal.GetFunctionPointer(CreateShellLink));
    }

    [UnmanagedCallersOnly]
    public static unsafe int CreateShellLink(Guid* riid, IntPtr* ppv)
    {
        IntPtr mem = Marshal.AllocHGlobal(64);
        Marshal.WriteIntPtr(mem, 0, ShellVtbl);
        Marshal.WriteIntPtr(mem, 8, PersistVtbl);
        Marshal.WriteInt32(mem, 16, 1); // refCount = 1
        Marshal.WriteInt32(mem, 20, 0);
        Marshal.WriteInt32(mem, 24, -1); // dirty = VARIANT_TRUE
        Marshal.WriteIntPtr(mem, 32, IntPtr.Zero);
        Marshal.WriteIntPtr(mem, 40, IntPtr.Zero);
        TotalRefCount += 1;

        int hr = Shell_QI((void*)mem.ToInt64(), riid, ppv);
        Shell_Release((void*)mem.ToInt64());
        return hr;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_QI(void* self, Guid* riid, IntPtr* ppv)
    {
        Guid g = *riid;
        long baseAddr = (long)self;
        if (g == IidIUnknown || g == IidShellLink)
        {
            *ppv = new IntPtr(baseAddr);
            Shell_AddRef(self);
            return 0;
        }
        if (g == IidPersistFile)
        {
            *ppv = new IntPtr(baseAddr + 8L);
            Shell_AddRef(self);
            return 0;
        }
        *ppv = IntPtr.Zero;
        return unchecked((int)0x80004002); // E_NOINTERFACE
    }

    [UnmanagedCallersOnly]
    public static unsafe uint Shell_AddRef(void* self)
    {
        IntPtr p = new IntPtr((long)self);
        int rc = Marshal.ReadInt32(p, 16) + 1;
        Marshal.WriteInt32(p, 16, rc);
        TotalRefCount += 1;
        return (uint)rc;
    }

    [UnmanagedCallersOnly]
    public static unsafe uint Shell_Release(void* self)
    {
        IntPtr p = new IntPtr((long)self);
        int rc = Marshal.ReadInt32(p, 16) - 1;
        Marshal.WriteInt32(p, 16, rc);
        TotalRefCount -= 1;
        if (rc == 0)
        {
            IntPtr p1 = Marshal.ReadIntPtr(p, 32);
            IntPtr p2 = Marshal.ReadIntPtr(p, 40);
            if (p1.ToInt64() != 0L) Marshal.FreeCoTaskMem(p1);
            if (p2.ToInt64() != 0L) Marshal.FreeCoTaskMem(p2);
            Marshal.FreeHGlobal(p);
        }
        return (uint)rc;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Persist_QI(void* self, Guid* riid, IntPtr* ppv)
        => Shell_QI((void*)((long)self - 8L), riid, ppv);

    [UnmanagedCallersOnly]
    public static unsafe uint Persist_AddRef(void* self)
        => Shell_AddRef((void*)((long)self - 8L));

    [UnmanagedCallersOnly]
    public static unsafe uint Persist_Release(void* self)
        => Shell_Release((void*)((long)self - 8L));

    [UnmanagedCallersOnly]
    public static unsafe int Shell_SetPath(void* self, void* pszPath)
    {
        IntPtr obj = new IntPtr((long)self);
        string? incoming = Marshal.PtrToStringUni(new IntPtr((long)pszPath));
        IntPtr old = Marshal.ReadIntPtr(obj, 32);
        if (old.ToInt64() != 0L) Marshal.FreeCoTaskMem(old);
        Marshal.WriteIntPtr(obj, 32, Marshal.StringToCoTaskMemUni(incoming));
        Marshal.WriteInt32(obj, 24, -1);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_GetPath(void* self, IntPtr* ppszOut)
    {
        IntPtr obj = new IntPtr((long)self);
        string? cur = Marshal.PtrToStringUni(Marshal.ReadIntPtr(obj, 32));
        *ppszOut = Marshal.StringToCoTaskMemUni(cur);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_EchoBstr(void* self, void* inBstr, IntPtr* outBstr)
    {
        // Trigger managed allocations under CSXX_GC_STRESS=1 inside a COM vtable call!
        string decoded = Marshal.PtrToStringBSTR(new IntPtr((long)inBstr));
        string copy = string.Concat(decoded, "");
        *outBstr = Marshal.StringToBSTR(copy);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_IsDirty(void* self, short* outBool)
    {
        IntPtr obj = new IntPtr((long)self);
        *outBool = (short)Marshal.ReadInt32(obj, 24);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_SetWorkingStep(void* self, int step)
    {
        IntPtr obj = new IntPtr((long)self);
        Marshal.WriteInt32(obj, 20, step);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_GetWorkingStep(void* self, int* outStep)
    {
        IntPtr obj = new IntPtr((long)self);
        *outStep = Marshal.ReadInt32(obj, 20);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Shell_GetChild(void* self, int id, IntPtr* ppChild)
    {
        IntPtr child = Marshal.AllocHGlobal(24);
        Marshal.WriteIntPtr(child, 0, ChildVtbl);
        Marshal.WriteInt32(child, 8, 1); // refCount = 1
        Marshal.WriteInt32(child, 12, id * 10);
        TotalRefCount += 1;
        *ppChild = child;
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Persist_Save(void* self, void* pszFile, short remember)
    {
        IntPtr obj = new IntPtr((long)self - 8L);
        string? name = Marshal.PtrToStringUni(new IntPtr((long)pszFile));
        if (name == "FAIL")
        {
            return unchecked((int)0x80070005); // E_ACCESSDENIED
        }
        if (remember != 0)
        {
            IntPtr old = Marshal.ReadIntPtr(obj, 40);
            if (old.ToInt64() != 0L) Marshal.FreeCoTaskMem(old);
            Marshal.WriteIntPtr(obj, 40, Marshal.StringToCoTaskMemUni(name));
            Marshal.WriteInt32(obj, 24, 0); // clean!
        }
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Persist_GetCurFile(void* self, IntPtr* ppszOut)
    {
        IntPtr obj = new IntPtr((long)self - 8L);
        string? cur = Marshal.PtrToStringUni(Marshal.ReadIntPtr(obj, 40));
        *ppszOut = Marshal.StringToCoTaskMemUni(cur);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Child_QI(void* self, Guid* riid, IntPtr* ppv)
    {
        Guid g = *riid;
        if (g == IidIUnknown || g == IidChildItem)
        {
            *ppv = new IntPtr((long)self);
            Child_AddRef(self);
            return 0;
        }
        *ppv = IntPtr.Zero;
        return unchecked((int)0x80004002);
    }

    [UnmanagedCallersOnly]
    public static unsafe uint Child_AddRef(void* self)
    {
        IntPtr p = new IntPtr((long)self);
        int rc = Marshal.ReadInt32(p, 8) + 1;
        Marshal.WriteInt32(p, 8, rc);
        TotalRefCount += 1;
        return (uint)rc;
    }

    [UnmanagedCallersOnly]
    public static unsafe uint Child_Release(void* self)
    {
        IntPtr p = new IntPtr((long)self);
        int rc = Marshal.ReadInt32(p, 8) - 1;
        Marshal.WriteInt32(p, 8, rc);
        TotalRefCount -= 1;
        if (rc == 0) Marshal.FreeHGlobal(p);
        return (uint)rc;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Child_GetId(void* self, int* outId)
    {
        IntPtr p = new IntPtr((long)self);
        *outId = Marshal.ReadInt32(p, 12);
        return 0;
    }
}
"#,
    )
    .unwrap();

    for release in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .arg("run");
        if release {
            cmd.arg("--release");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "release={release} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(
            stdout,
            concat!(
                "com1:True,True,True,True,0,42,70,True,False,True,True,True\n",
                "com2:0,99,0,True,0\n",
                "casts:True,True,True,True,True\n",
            ),
            "release={release}"
        );
    }
}

#[test]
fn freestanding_no_gc_supports_com_import_vtable_calls_and_using_release() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("NoGcCom.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <MemoryProfile>Freestanding</MemoryProfile>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Runtime.InteropServices;

NoGcComServer.Setup();

int result = 0;
{
    using var calc = new INativeCalc();
    calc.Add(15);
    int hr = calc.Multiply(3);
    result = hr == 0 ? calc.GetTotal() : -1;
}

bool releasedCleanly = NoGcComServer.LiveRefs == 0 && result == 45;
Console.WriteLine(releasedCleanly ? 100 : -1);

[ComImport]
[Guid("AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEE0001")]
class NativeCalc { }

[ComImport]
[Guid("AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEE0002")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
[CoClass(typeof(NativeCalc))]
interface INativeCalc
{
    void Add(int delta);
    [PreserveSig]
    int Multiply(int factor);
    int GetTotal();
}

static class NoGcComServer
{
    public static int LiveRefs = 0;
    private static IntPtr Vtbl;

    public static void Setup()
    {
        int p = IntPtr.Size;
        Vtbl = Marshal.AllocHGlobal(p * 6);
        Marshal.WriteIntPtr(Vtbl, p * 0, Marshal.GetFunctionPointer(QI));
        Marshal.WriteIntPtr(Vtbl, p * 1, Marshal.GetFunctionPointer(AddRef));
        Marshal.WriteIntPtr(Vtbl, p * 2, Marshal.GetFunctionPointer(Release));
        Marshal.WriteIntPtr(Vtbl, p * 3, Marshal.GetFunctionPointer(Add));
        Marshal.WriteIntPtr(Vtbl, p * 4, Marshal.GetFunctionPointer(Multiply));
        Marshal.WriteIntPtr(Vtbl, p * 5, Marshal.GetFunctionPointer(GetTotal));

        Guid clsid = new Guid(0xDDEE_CCCC_BBBB_AAAAUL, 0x0100_EEEE_EEEE_DDDDUL);
        // Use exact Guid.Parse-free constructor or matching bytes:
        // Let's construct from exact mixed-endian ulongs via StructureToPtr/PtrToStructure!
        Marshal.RegisterComFactory(MakeGuid(), Marshal.GetFunctionPointer(Create));
    }

    private static Guid MakeGuid()
    {
        // "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEE0001"
        // bytes: AA AA AA AA BB BB CC CC DD DD EE EE EE EE 00 01
        IntPtr buf = Marshal.AllocHGlobal(16);
        for (int i = 0; i < 4; i++) Marshal.WriteByte(buf, i, 0xAA);
        Marshal.WriteByte(buf, 4, 0xBB);
        Marshal.WriteByte(buf, 5, 0xBB);
        Marshal.WriteByte(buf, 6, 0xCC);
        Marshal.WriteByte(buf, 7, 0xCC);
        Marshal.WriteByte(buf, 8, 0xDD);
        Marshal.WriteByte(buf, 9, 0xDD);
        for (int i = 10; i < 14; i++) Marshal.WriteByte(buf, i, 0xEE);
        Marshal.WriteByte(buf, 14, 0x00);
        Marshal.WriteByte(buf, 15, 0x01);
        Guid g = Marshal.PtrToStructure<Guid>(buf);
        Marshal.FreeHGlobal(buf);
        return g;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Create(Guid* riid, IntPtr* ppv)
    {
        IntPtr mem = Marshal.AllocHGlobal(24);
        Marshal.WriteIntPtr(mem, 0, Vtbl);
        Marshal.WriteInt32(mem, 8, 1);
        Marshal.WriteInt32(mem, 12, 0);
        LiveRefs += 1;
        *ppv = mem;
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int QI(void* self, Guid* riid, IntPtr* ppv)
    {
        *ppv = new IntPtr((long)self);
        AddRef(self);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe uint AddRef(void* self)
    {
        IntPtr p = new IntPtr((long)self);
        int rc = Marshal.ReadInt32(p, 8) + 1;
        Marshal.WriteInt32(p, 8, rc);
        LiveRefs += 1;
        return (uint)rc;
    }

    [UnmanagedCallersOnly]
    public static unsafe uint Release(void* self)
    {
        IntPtr p = new IntPtr((long)self);
        int rc = Marshal.ReadInt32(p, 8) - 1;
        Marshal.WriteInt32(p, 8, rc);
        LiveRefs -= 1;
        if (rc == 0) Marshal.FreeHGlobal(p);
        return (uint)rc;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Add(void* self, int delta)
    {
        IntPtr p = new IntPtr((long)self);
        Marshal.WriteInt32(p, 12, Marshal.ReadInt32(p, 12) + delta);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int Multiply(void* self, int factor)
    {
        IntPtr p = new IntPtr((long)self);
        Marshal.WriteInt32(p, 12, Marshal.ReadInt32(p, 12) * factor);
        return 0;
    }

    [UnmanagedCallersOnly]
    public static unsafe int GetTotal(void* self, int* outTotal)
    {
        IntPtr p = new IntPtr((long)self);
        *outTotal = Marshal.ReadInt32(p, 12);
        return 0;
    }
}
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["run", "--no-gc"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "freestanding COM failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "100");
}

#[test]
fn com_interop_and_as_cast_compile_time_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&str, &str)] = &[
        // [ComImport] without [Guid]
        (
            r#"using System;
using System.Runtime.InteropServices;
Console.WriteLine(1);
[ComImport]
interface IMissingGuid { void Run(); }"#,
            "CSXX2032",
        ),
        // Pure dispinterface InterfaceIsIDispatch rejected in AOT mode
        (
            r#"using System;
using System.Runtime.InteropServices;
Console.WriteLine(1);
[ComImport]
[Guid("11111111-2222-3333-4444-555555555500")]
[InterfaceType(ComInterfaceType.InterfaceIsIDispatch)]
interface IDispOnly { void Run(); }"#,
            "CSXX2032",
        ),
        // `new IComInterface()` without [CoClass]
        (
            r#"using System.Runtime.InteropServices;
var x = new INoCoClass();
[ComImport]
[Guid("11111111-2222-3333-4444-555555555500")]
interface INoCoClass { void Run(); }"#,
            "CSXX2032",
        ),
        // Managed class implementing a [ComImport] interface
        (
            r#"using System;
using System.Runtime.InteropServices;
Console.WriteLine(1);
[ComImport]
[Guid("11111111-2222-3333-4444-555555555500")]
interface IComBase { void Run(); }
class ManagedImpl : IComBase { public void Run() { } }"#,
            "CSXX2032",
        ),
        // [PreserveSig] returning managed string directly
        (
            r#"using System;
using System.Runtime.InteropServices;
Console.WriteLine(1);
[ComImport]
[Guid("11111111-2222-3333-4444-555555555500")]
interface IBadSig { [PreserveSig] string GetName(); }"#,
            "CSXX2032",
        ),
        // Unrelated managed classes in `as` expression
        (
            r#"var a = new Alpha();
var b = a as Beta;
class Alpha { }
class Beta { }"#,
            "CSXX2003",
        ),
    ];

    for (i, (src, expected_code)) in cases.iter().enumerate() {
        let case_dir = dir.path().join(format!("case_{i}"));
        fs::create_dir_all(&case_dir).unwrap();
        fs::write(
            case_dir.join("Case.csxxproj"),
            "<Project Sdk=\"CSharpX.Sdk\"><PropertyGroup><OutputType>Exe</OutputType></PropertyGroup></Project>",
        )
        .unwrap();
        fs::write(case_dir.join("Program.csxx"), src).unwrap();

        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(&case_dir)
            .arg("check")
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "case {i} unexpectedly succeeded:\n{src}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_code),
            "case {i} expected '{expected_code}' in stderr, got:\n{stderr}"
        );
    }
}
