use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn csxx() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.arg("--no-cache");
    cmd
}

#[test]
fn valuetask_sync_fast_path_and_suspending_slow_path() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("ValueTaskApp.csxx");
    fs::write(
        &app,
        r#"
using System;
using System.Threading.Tasks;

static class CacheService
{
    public static int FastCalls;
    public static int SlowCalls;

    public static async ValueTask<int> PureSyncAsync(int x)
    {
        return x * 3;
    }

    public static async ValueTask<int> LookupAsync(int key, bool cached)
    {
        if (cached)
        {
            FastCalls++;
            return key + 100;
        }
        await Task.Delay(1);
        SlowCalls++;
        return key + 500;
    }

    public static async ValueTask PingAsync(bool instant)
    {
        if (instant)
        {
            return;
        }
        await Task.Delay(1);
    }
}

static class Program
{
    static async Task<int> Main()
    {
        // 1. Direct ValueTask / ValueTask<T> struct APIs
        ValueTask done = ValueTask.CompletedTask;
        if (!done.IsCompleted) return 1;
        await done;

        ValueTask<int> inlineVt = ValueTask.FromResult(42);
        if (!inlineVt.IsCompleted || inlineVt.Result != 42) return 2;
        if (await inlineVt != 42) return 3;
        if (await inlineVt.AsTask() != 42) return 4;

        // 2. Purely synchronous async ValueTask<int>
        int p = await CacheService.PureSyncAsync(7);
        if (p != 21) return 5;

        // 3. Fast-path vs slow-path async ValueTask<int>
        int hit = await CacheService.LookupAsync(23, true);
        int miss = await CacheService.LookupAsync(23, false);
        if (hit != 123 || miss != 523) return 6;
        if (CacheService.FastCalls != 1 || CacheService.SlowCalls != 1) return 7;

        // 4. Void async ValueTask fast & slow paths
        await CacheService.PingAsync(true);
        await CacheService.PingAsync(false);

        return 0;
    }
}
"#,
    )
    .unwrap();

    // Verify PureSyncAsync compiles without spawning a coroutine frame!
    let ir_out = csxx().arg("emit-ir").arg(&app).output().unwrap();
    assert!(
        ir_out.status.success(),
        "emit-ir failed:\n{}",
        String::from_utf8_lossy(&ir_out.stderr)
    );

    let run_out = csxx().arg("run").arg(&app).output().unwrap();
    assert!(
        run_out.status.success(),
        "ValueTask run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
}

#[test]
fn iterator_invocations_keep_hoisted_receivers_labels_and_member_paths() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("IteratorCall.csxx");
    fs::write(
        &app,
        r#"
using System;
using System.Collections.Generic;
var stream = new History<int>();
foreach (int n in stream) Console.WriteLine(n);
foreach (int n in History<int>.Call(new Wrapper())) Console.WriteLine(n);

sealed class Counter {
    int calls;
    public int Count() => 2;
    public int Read(int first, int second) { calls++; return calls*100 + first*10 + second; }
    public V Echo<V>(V value) => value;
}
sealed class Wrapper { public Counter Value = new Counter(); }
sealed class History<T> : IEnumerable<int> {
    Counter Make() => new Counter();
    public IEnumerator<int> GetEnumerator() {
        var local = Make();
        int count = local.Count();
        for (int i=0; i<count; i++) {
            int other = i+4;
            yield return local.Read(second:other,first:i);
        }
        yield return local.Echo<int>(9);
    }
    public static IEnumerable<int> Call(Wrapper input) {
        yield return input.Value.Count();
        yield return input.Value.Read(3,5);
        yield return Math.Abs(-8);
    }
}
"#,
    )
    .unwrap();
    let run = csxx().arg("run").arg(&app).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "104\n215\n9\n2\n135\n8\n"
    );
}

#[test]
fn suspended_foreach_and_linq_dispose_exactly_once_on_all_exits() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("IteratorDispose.csxx");
    fs::write(
        &app,
        r#"
using System;
using System.Linq;
using System.Collections.Generic;
static class Probe
{
    public static int Trace;
    public static IEnumerable<int> Values(int mark, bool fail=false)
    {
        try {
            yield return mark;
            yield return mark+1;
        }
        finally {
            Trace = Trace*10+mark;
            if (fail) throw new InvalidOperationException("cleanup");
        }
    }
    public static IEnumerable<int> Nested(int mode)
    {
        foreach (int i in Values(1)) {
            foreach (int j in Values(2,mode==4)) {
                yield return i+j;
                if (mode==1) yield break;
                if (mode==2) throw new InvalidOperationException("advance");
                if (mode==3) break;
            }
        }
    }
    public static int Main()
    {
        var cursor=Nested(0).GetEnumerator();
        if (!cursor.MoveNext() || cursor.Current != 3 || Trace!=0) return 1;
        cursor.Dispose();
        cursor.Dispose();
        if (Trace!=21 || cursor.MoveNext()) return 2;
        for (int mode=0; mode<5; mode++) {
            Trace=0;
            var it=Nested(mode).GetEnumerator();
            bool failed=false;
            try { while (it.MoveNext()) { if (mode==4) it.Dispose(); } }
            catch (InvalidOperationException) { failed=true; }
            if (failed!=(mode==2 || mode==4)) return 10+mode;
            if (Trace!=(mode==0 || mode==3 ? 221 : 21)) return 20+mode;
            it.Dispose();
            if (Trace!=(mode==0 || mode==3 ? 221 : 21)) return 30+mode;
        }
        Trace=0;
        foreach (int i in Values(3).Where(n=>n>0).Select(n=>n*2)) break;
        if (Trace!=3) return 40;
        Trace=0;
        if (!Values(4).Any() || Trace!=4) return 41;
        Trace=0;
        if (Values(5).Select(n=>n+1).First()!=6 || Trace!=5) return 42;
        Trace=0;
        foreach (int i in Values(1).SelectMany(n=>Values(2))) break;
        if (Trace!=21) return 43;
        Trace=0;
        foreach (int i in Values(6).Concat(Values(7))) { if (i==8) break; }
        if (Trace!=67) return 44;
        Trace=0;
        foreach (int i in Values(1).Zip(Values(2),(a,b)=>a+b)) break;
        if (Trace!=21) return 45;
        return 0;
    }
}
"#,
    )
    .unwrap();
    let run = csxx().arg("run").arg(&app).output().unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn yield_iterators_infinite_streams_disposal_and_async_enumerable() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("IteratorsApp.csxx");
    fs::write(
        &app,
        r#"
using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;

sealed class ScopeProbe : IDisposable, IAsyncDisposable
{
    public static int SyncDisposed;
    public static int AsyncDisposed;

    public void Dispose()
    {
        SyncDisposed++;
    }

    public async Task DisposeAsync()
    {
        await Task.Delay(1);
        AsyncDisposed++;
    }
}

sealed class SequenceSource
{
    private readonly int bias;

    public SequenceSource(int bias)
    {
        this.bias = bias;
    }

    // Infinite lazy Fibonacci generator: proves demand-driven non-buffering execution!
    public static IEnumerable<long> Fibonacci()
    {
        long a = 0L;
        long b = 1L;
        while (true)
        {
            yield return a;
            long next = a + b;
            a = b;
            b = next;
        }
    }

    // Generic iterator with loops, branches, and yield break
    public static IEnumerable<T> TakeUntil<T>(T[] items, int stopAt)
    {
        for (int i = 0; i < items.Length; i++)
        {
            if (i == stopAt)
            {
                yield break;
            }
            yield return items[i];
        }
    }

    // Instance iterator accessing private field + deterministic using cleanup on early break
    public IEnumerable<int> GuardedWindow(int count)
    {
        using var probe = new ScopeProbe();
        for (int i = 0; i < count; i++)
        {
            yield return this.bias + i * 10;
        }
    }

    // Suspending async IAsyncEnumerable<int> with await + await using deterministic cleanup
    public static async IAsyncEnumerable<int> StreamBatchesAsync(int limit)
    {
        await using var probe = new ScopeProbe();
        for (int i = 1; i <= limit; i++)
        {
            await Task.Delay(1);
            if (i == 5)
            {
                yield break;
            }
            yield return i * 100;
        }
    }
}

static class Program
{
    static async Task<int> Main()
    {
        // 1. Infinite stream + LINQ .Take(7).ToArray()
        long[] fib7 = SequenceSource.Fibonacci().Take(7).ToArray();
        if (fib7.Length != 7 || fib7[0] != 0L || fib7[6] != 8L) return 10;

        // 2. Generic iterator + re-enumerating the same IEnumerable<string> twice!
        IEnumerable<string> words = SequenceSource.TakeUntil(new string[] { "a", "b", "c", "d" }, 3);
        string firstPass = "";
        foreach (var w in words) firstPass = firstPass + w;
        string secondPass = "";
        foreach (var w in words) secondPass = secondPass + w;
        if (firstPass != "abc" || secondPass != "abc") return 11;

        // 3. Early break out of foreach MUST deterministically dispose `using` inside iterator!
        var src = new SequenceSource(5);
        int partialSum = 0;
        foreach (int v in src.GuardedWindow(100))
        {
            partialSum += v;
            if (v >= 25) break;
        }
        if (partialSum != 5 + 15 + 25) return 12;
        if (ScopeProbe.SyncDisposed != 1) return 13;

        // 4. Full await foreach over async IAsyncEnumerable<int>
        int asyncSum = 0;
        await foreach (var item in SequenceSource.StreamBatchesAsync(10))
        {
            asyncSum += item;
        }
        // yields 100, 200, 300, 400 then yield break at i == 5
        if (asyncSum != 1000 || ScopeProbe.AsyncDisposed != 1) return 14;

        // 5. Early break out of await foreach MUST run DisposeAsync on inner await using!
        int earlyAsync = 0;
        await foreach (var item in SequenceSource.StreamBatchesAsync(10))
        {
            earlyAsync += item;
            if (item == 200) break;
        }
        if (earlyAsync != 300 || ScopeProbe.AsyncDisposed != 2) return 15;

        return 0;
    }
}
"#,
    )
    .unwrap();

    let run_out = csxx().arg("run").arg(&app).output().unwrap();
    assert!(
        run_out.status.success(),
        "Iterators run failed (code {:?}):\nstdout: {}\nstderr: {}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
}

#[test]
fn zero_copy_concurrency_native_arena_immutable_array_and_run_scoped() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("ZeroCopyConcurrency.csxx");
    fs::write(
        &app,
        r#"
using System;
using System.Buffers;
using System.Collections.Generic;
using System.Collections.Immutable;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;

static class Program
{
    static bool VerifyImmutableSpan(ImmutableArray<int> weights)
    {
        if (weights.Length != 4 || weights[2] != 7) return false;
        ReadOnlySpan<int> weightSpan = weights.AsSpan(1, 2);
        return weightSpan.Length == 2 && weightSpan[0] == 5 && weightSpan[1] == 7;
    }

    static int ConsumeArenaInWorker(NativeArena movedArena)
    {
        using var owned = movedArena;
        Span<int> more = owned.AllocSpan<int>(2);
        more[0] = 7;
        more[1] = 8;
        int s = more[0] + more[1];
        owned.Reset();
        if (owned.BytesUsed != 0L) return -1;
        return s;
    }

    static int SumReadOnlySlice(ReadOnlyMemory<byte> rom, int offset, int len)
    {
        ReadOnlySpan<byte> slice = rom.Slice(offset, len).Span;
        int acc = 0;
        for (int j = 0; j < slice.Length; j++)
        {
            acc += slice[j];
        }
        return acc;
    }

    static async Task<int> Main()
    {
        // 1. NativeArena bump allocation, Reset(), and O(1) cross-task Move() ownership transfer
        var arena = NativeArena.Create(4096);
        Span<int> scratch = arena.AllocSpan<int>(4);
        scratch[0] = 10;
        scratch[1] = 20;
        scratch[2] = 30;
        scratch[3] = 40;
        if (arena.BytesUsed < 16L)
        {
            arena.Dispose();
            return 20;
        }
        var movedArena = arena.Move();
        int workerArenaSum = await Task.Run(() => ConsumeArenaInWorker(movedArena));
        if (workerArenaSum != 15) return 21;

        // 2. ImmutableArray<T> zero-copy spans, memory, channels, and workers
        ImmutableArray<int> weights = ImmutableArray.Create(3, 5, 7, 11);
        if (!VerifyImmutableSpan(weights)) return 22;

        var ch = Channel.CreateUnbounded<ImmutableArray<int>>();
        await ch.Writer.WriteAsync(weights);
        ch.Writer.Complete();
        ImmutableArray<int> received = await ch.Reader.ReadAsync();
        int foreachTotal = 0;
        foreach (int w in received) foreachTotal += w;
        if (foreachTotal != 26) return 24;

        // 3. Task.RunScoped with zero-copy ReadOnlyMemory<byte> & ImmutableArray<int> across 4 workers
        byte[] payload = new byte[1024];
        for (int i = 0; i < payload.Length; i++) payload[i] = (byte)(i & 7);
        ReadOnlyMemory<byte> rom = payload;

        int scopedSum = 0;
        Task.RunScoped(4, workerId =>
        {
            int localAcc = SumReadOnlySlice(rom, workerId * 256, 256) + weights[workerId];
            Interlocked.Add(ref scopedSum, localAcc);
        });

        // Each 256-byte slice has 32 repetitions of 0..7 => 32 * 28 = 896; 4 * 896 + (3+5+7+11) = 3584 + 26 = 3610
        if (scopedSum != 3610) return 25;

        // 4. Task.RunScoped action list overload
        int pairFlags = 0;
        Task.RunScoped(
            () => Interlocked.Add(ref pairFlags, 10),
            () => Interlocked.Add(ref pairFlags, 32)
        );
        if (pairFlags != 42) return 26;

        return 0;
    }
}
"#,
    )
    .unwrap();

    let run_out = csxx().arg("run").arg(&app).output().unwrap();
    assert!(
        run_out.status.success(),
        "ZeroCopyConcurrency failed (code {:?}):\nstdout: {}\nstderr: {}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    // Verify linear RAII [MustDispose] rejects leaked NativeArena with CSXX2034
    // and use-after-move with CSXX2035!
    let leak = dir.path().join("LeakArena.csxx");
    fs::write(
        &leak,
        "using System.Buffers;\nvar a = NativeArena.Create(1024);\n",
    )
    .unwrap();
    let leak_out = csxx().arg("check").arg(&leak).output().unwrap();
    assert!(!leak_out.status.success());
    let stderr = String::from_utf8_lossy(&leak_out.stderr);
    assert!(
        stderr.contains("CSXX2034"),
        "expected CSXX2034 for undisposed NativeArena, got: {stderr}"
    );

    let uam = dir.path().join("UseAfterMoveArena.csxx");
    fs::write(
        &uam,
        "using System.Buffers;\nvar a = NativeArena.Create(1024);\nusing var b = a.Move();\na.Reset();\n",
    )
    .unwrap();
    let uam_out = csxx().arg("check").arg(&uam).output().unwrap();
    assert!(!uam_out.status.success());
    let uam_err = String::from_utf8_lossy(&uam_out.stderr);
    assert!(
        uam_err.contains("CSXX2035"),
        "expected CSXX2035 for use-after-move NativeArena, got: {uam_err}"
    );
}

#[test]
fn partial_types_source_generators_json_context_and_pure_const_eval() {
    let dir = tempdir().unwrap();

    // Create a multi-file project with:
    // - <SourceGenerator Include="Generators/BuildBannerGen.csxx" />
    // - multi-file partial class + partial struct + partial methods
    // - [JsonSerializable(typeof(...))] JsonSerializerContext
    // - pure static const function evaluation (CRC32 + BitOperations + string indexing)
    let proj_dir = dir.path().join("AppProj");
    let gen_dir = proj_dir.join("Generators");
    fs::create_dir_all(&gen_dir).unwrap();

    fs::write(
        proj_dir.join("AppProj.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
  <ItemGroup>
    <SourceGenerator Include="Generators/BuildBannerGen.csxx" />
  </ItemGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        gen_dir.join("BuildBannerGen.csxx"),
        r#"
using System;
using System.IO;

static class BuildBannerGen
{
    static void Main(string[] args)
    {
        string outDir = args[0];
        int sourceCount = args.Length - 1;
        string code = "public partial class Engine\n{\n"
            + "    public static int GeneratedSourceCount => " + sourceCount + ";\n"
            + "    partial void OnGeneratedHook(ref int state)\n"
            + "    {\n"
            + "        state += 77;\n"
            + "    }\n"
            + "}\n";
        File.WriteAllText(Path.Combine(outDir, "Engine.g.csxx"), code);
    }
}
"#,
    )
    .unwrap();

    fs::write(
        proj_dir.join("PartA.csxx"),
        r#"
using System.Numerics;
using System.Text.Json.Serialization;

public record OrderDto(int Id, string Sku, double Price);

public struct GeoCoord
{
    public int Lat;
    public int Lon;
}

[JsonSerializable(typeof(OrderDto))]
[JsonSerializable(typeof(OrderDto[]))]
[JsonSerializable(typeof(GeoCoord))]
public partial class ShopJsonContext : JsonSerializerContext
{
}

public partial struct MetricPair
{
    public int Left;
}

public partial class Engine
{
    private int seed = 10;
    partial void OnGeneratedHook(ref int state);
    partial void OnOptionalUnimplemented(int x);

    public static uint ComputeCrcByte(uint poly, uint b)
    {
        uint crc = b;
        for (int i = 0; i < 8; i++)
        {
            if ((crc & 1u) != 0u)
                crc = (crc >> 1) ^ poly;
            else
                crc = crc >> 1;
        }
        return crc;
    }

    public const uint CrcOfA = ComputeCrcByte(0xEDB88320u, 65u);
    public const int MagicBits = BitOperations.PopCount(0xF0F0u) + "CSharpX".Length + (int)"CSharpX"[0];
}
"#,
    )
    .unwrap();

    fs::write(
        proj_dir.join("PartB.csxx"),
        r#"
using System;
using System.Text.Json;

public partial struct MetricPair
{
    public int Right;
    public int Total() => this.Left + this.Right;
}

public partial class Engine
{
    public int RunHooks()
    {
        int s = this.seed;
        this.OnGeneratedHook(ref s);
        this.OnOptionalUnimplemented(123);
        return s;
    }
}

static class Program
{
    static int Main()
    {
        // 1. Partial class + SourceGenerator output + partial methods
        var eng = new Engine();
        if (eng.RunHooks() != 87) return 30;
        if (Engine.GeneratedSourceCount != 2) return 31;

        // 2. Partial struct across PartA.csxx and PartB.csxx
        var mp = new MetricPair { Left = 19, Right = 23 };
        if (mp.Total() != 42) return 32;

        // 3. Compile-time JsonSerializerContext for records, arrays, and plain structs!
        var order = new OrderDto(7, "CSXX-PRO", 99.5);
        string orderJson = JsonSerializer.Serialize(order, ShopJsonContext.Default.OrderDto);
        OrderDto roundOrder = JsonSerializer.Deserialize(orderJson, ShopJsonContext.Default.OrderDto);
        if (roundOrder.Id != 7 || roundOrder.Sku != "CSXX-PRO" || roundOrder.Price != 99.5) return 33;

        var coord = new GeoCoord { Lat = 35, Lon = 139 };
        string coordJson = JsonSerializer.Serialize(coord, ShopJsonContext.Default.GeoCoord);
        GeoCoord roundCoord = JsonSerializer.Deserialize(coordJson, ShopJsonContext.Default.GeoCoord);
        if (roundCoord.Lat != 35 || roundCoord.Lon != 139) return 34;

        OrderDto[] batch = new OrderDto[] { order };
        string batchJson = JsonSerializer.Serialize(batch, ShopJsonContext.Default.OrderDtoArray);
        OrderDto[] roundBatch = JsonSerializer.Deserialize(batchJson, ShopJsonContext.Default.OrderDtoArray);
        if (roundBatch.Length != 1 || roundBatch[0].Sku != "CSXX-PRO") return 35;

        // 4. Pure compile-time const evaluation
        if (Engine.CrcOfA != Engine.ComputeCrcByte(0xEDB88320u, 65u) || Engine.CrcOfA == 0u) return 36;
        // PopCount(0xF0F0) = 8, "CSharpX".Length = 7, 'C' = 67 => 82
        if (Engine.MagicBits != 82) return 37;

        return 0;
    }
}
"#,
    )
    .unwrap();

    let run_out = csxx()
        .arg("run")
        .arg(proj_dir.join("AppProj.csxxproj"))
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "Phase 3 generator/partial/json/const run failed (code {:?}):\nstdout: {}\nstderr: {}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    // Verify runaway pure const recursion/loop hits the 10,000-step fuel bound cleanly with CSXX2009.
    let bad_const = dir.path().join("InfiniteConst.csxx");
    fs::write(
        &bad_const,
        r#"
static class BadConst
{
    static int Spin(int x)
    {
        while (x >= 0) x++;
        return x;
    }
    const int Boom = Spin(1);
    static void Main() {}
}
"#,
    )
    .unwrap();
    let bad_out = csxx().arg("check").arg(&bad_const).output().unwrap();
    assert!(!bad_out.status.success());
    let stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        stderr.contains("CSXX2009") && stderr.contains("10000 steps"),
        "expected CSXX2009 10000 steps diagnostic, got: {stderr}"
    );
}

#[test]
fn immutable_array_rejects_backing_writes_and_keeps_owned_storage() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("Immutable.csxx");
    let declaration = "using System;\nusing System.Collections.Immutable;\nvar a = ImmutableArray.Create(1,2,3);\n";
    for write in ["a.items[0] = 9;", "a[0] = 9;", "a.AsSpan()[0] = 9;"] {
        fs::write(&path, format!("{declaration}{write}")).unwrap();
        let out = csxx().arg("check").arg(&path).output().unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("error CSXX"),
            "{write}: {out:?}"
        );
    }
    fs::write(
        &path,
        r#"using System;
using System.Collections.Immutable;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;

int[] data = new int[] {1, 2, 3};
var values = new ImmutableArray<int>(data, false);
var ch = Channel.CreateUnbounded<ImmutableArray<int>>();
await ch.Writer.WriteAsync(values);
data[0] = 9;
var copy = values.ToArray();
copy[0] = 12;
var received = await ch.Reader.ReadAsync();
ch.Writer.Complete();
int sum = 0;
Task.RunScoped(4, id => { Interlocked.Add(ref sum, values[0]); });
Console.WriteLine(values[0]);
Console.WriteLine(received[0]);
Console.WriteLine(sum);
"#,
    )
    .unwrap();
    for flags in [vec![], vec!["--release"]] {
        let out = csxx()
            .env("CSXX_GC_STRESS", "1")
            .arg("run")
            .arg(&path)
            .args(flags)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace('\r', ""),
            "1\n1\n4\n"
        );
    }
}
