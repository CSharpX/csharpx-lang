//! Profile actual native programs. Attribute work to task heaps across
//! suspension and check conservation independently for every published graph.
use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command};

fn build(source: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Probe.csxx"), source).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "Probe.csxx", "--release"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let path = dir
        .path()
        .join("bin/Release/Probe")
        .with_extension(env::consts::EXE_EXTENSION);
    (dir, path)
}

fn n(v: &Value, key: &str) -> u64 {
    v[key]
        .as_u64()
        .unwrap_or_else(|| panic!("missing integer {key} in {v}"))
}

fn verify(json: &Value) -> Vec<&Value> {
    assert_eq!(json["schema"], 1);
    let events = json["events"].as_array().unwrap();
    let mut heaps: Vec<_> = events.iter().filter(|e| e["type"] == "heap").collect();
    heaps.sort_by_key(|h| n(h, "heap_id"));
    assert_eq!(n(json, "heap_count"), heaps.len() as u64);
    let totals = &json["totals"];
    let header = n(json, "object_header_bytes");
    assert_eq!(header, 32);
    for (i, heap) in heaps.iter().enumerate() {
        assert_eq!(n(heap, "heap_id"), i as u64);
        let allocated = n(heap, "allocated_bytes");
        assert_eq!(
            allocated,
            n(heap, "payload_bytes") + n(heap, "alloc_count") * header
        );
        assert_eq!(allocated, n(heap, "fresh_bytes") + n(heap, "reused_bytes"));
        assert_eq!(
            allocated + n(heap, "transferred_in"),
            n(heap, "transferred_out") + n(heap, "disposed_bytes") + n(heap, "reclaimed_bytes"),
            "{heap}"
        );
        let collections: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "collection" && e["heap_id"] == heap["heap_id"])
            .collect();
        assert_eq!(n(heap, "collections"), collections.len() as u64);
        for event in &collections {
            assert!(n(event, "live_after_gc") <= n(heap, "peak_bytes"));
        }
        for key in [
            "roots_scanned",
            "pause_ns",
            "safepoint_wait_ns",
            "reclaimed_bytes",
        ] {
            assert_eq!(
                n(heap, key),
                collections.iter().map(|c| n(c, key)).sum::<u64>()
            );
        }
    }
    assert_eq!(
        events.len() as u64,
        n(totals, "collections") + n(json, "heap_count")
    );
    for key in totals.as_object().unwrap().keys() {
        assert_eq!(
            n(totals, key),
            heaps.iter().map(|h| n(h, key)).sum::<u64>(),
            "{key}"
        );
    }
    assert_eq!(n(totals, "transferred_in"), n(totals, "transferred_out"));
    heaps
}

fn run(source: &str, stdout: &str, scenarios: &[(u8, bool)], check: impl Fn(&[&Value], bool)) {
    let (dir, exe) = build(source);
    for &(workers, stress) in scenarios {
        let path = dir.path().join(format!("gc ★ {workers} {stress}.json"));
        let mut cmd = Command::new(&exe);
        cmd.current_dir(dir.path())
            .env("CSXX_WORKERS", workers.to_string())
            .env("CSXX_GC_STRESS", if stress { "1" } else { "0" })
            .env("CSXX_GC_STATS", "1")
            .env("CSXX_GC_PROFILE", &path);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), stdout, "{out:?}");
        let report: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let heaps = verify(&report);
        let main = heaps[0];
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!(
                "CSharpX GC: collections={} reclaimed_bytes={} peak_bytes={} heap_bytes={}\n",
                main["collections"],
                main["reclaimed_bytes"],
                main["peak_bytes"],
                main["disposed_bytes"]
            )
        );
        if stress {
            assert_eq!(report["totals"]["reused_bytes"], 0);
            assert_eq!(report["totals"]["retained_bytes"], 0);
        }
        check(&heaps, stress);
    }
}

#[test]
fn straight_line_pressure_then_deep_temporary_roots() {
    let source = r#"using System;
int[] a = null;
int count = 0;
PRESSURE
Console.WriteLine(count);
Console.WriteLine(Stack.Recurse(96));
static class Stack {
    public static int Recurse(int depth) {
        if (depth > 0)
            return Check("root" + depth, Recurse(depth - 1), depth);
        string last = "";
        for (int i = 0; i < 32; i++) {
            var junk = new int[32768];
            last = "small" + (i % 5);
        }
        return last == "small1" ? 0 : -1;
    }
    public static int Check(string saved, int result, int depth) {
        if (saved != "root" + depth) throw new Exception("temporary lost");
        return result + 1;
    }
}"#
    .replace(
        "PRESSURE",
        &"a = new int[16384]; count += a.Length;\n".repeat(32),
    );
    run(
        &source,
        "524288\n96\n",
        &[(1, false), (1, true)],
        |heaps, stress| {
            assert_eq!(heaps.len(), 1);
            let heap = heaps[0];
            assert!(n(heap, "peak_bytes") >= 2 * 1024 * 1024);
            assert!(n(heap, "roots_scanned") >= 96);
            assert!(n(heap, "collections") >= 2);
            if !stress {
                assert!(n(heap, "reused_bytes") > 0);
            }
        },
    );
}

#[test]
fn sequential_overlapping_and_suspended_heaps_transfer_results_and_exceptions_once() {
    let source = r#"using System;
using System.Threading.Tasks;
string first = await Jobs.Heavy("first");
string second = await Jobs.Heavy("second");
Console.WriteLine(first + second);
Task<string>[] pending = new Task<string>[8];
for (int i = 0; i < pending.Length; i++) pending[i] = Jobs.Wrap("item" + i);
string[] result = await Task.WhenAll(pending);
for (int i = 0; i < result.Length; i++) {
    if (result[i] != "item" + i + "!") throw new Exception("bad result");
    if (await pending[i] != result[i]) throw new Exception("bad cache");
}
var failed = Jobs.Fail("fault");
try { await failed; } catch (Exception e) { Console.WriteLine(e.Message); }
try { await failed; } catch (Exception e) { Console.WriteLine(e.Message); }
static class Jobs {
    public static async Task<string> Heavy(string tag) {
        var scratch = new byte[1048576];
        await Task.Delay(1);
        return tag + scratch.Length;
    }
    public static async Task<string> Wrap(string input) {
        string tag = input + "!";
        for (int i = 0; i < 4; i++) {
            string temporary = input + i;
            await Task.Delay(1);
            if (temporary != input + i) throw new Exception("lost");
        }
        return await Echo(tag);
    }
    public static async Task<string> Echo(string s) {
        await Task.Delay(1);
        return s;
    }
    public static async Task Fail(string s) {
        await Task.Delay(1);
        throw new Exception(s + "!");
    }
}"#;
    run(
        source,
        "first1048576second1048576\nfault!\nfault!\n",
        &[(1, false), (1, true), (4, false), (4, true)],
        |heaps, _| {
            let large: Vec<_> = heaps
                .iter()
                .filter(|h| n(h, "peak_bytes") >= 1048576)
                .collect();
            assert_eq!(large.len(), 2);
            for h in large {
                assert!(n(h, "reclaimed_bytes") >= 1048576);
                assert!((1..128).contains(&n(h, "transferred_out")));
            }
            assert!(n(heaps[0], "peak_bytes") < 1048576);
            assert!(n(heaps[0], "transferred_in") > 0);
            assert_eq!(
                heaps
                    .iter()
                    .filter(|h| n(h, "transferred_out") > 0 && n(h, "transferred_in") > 0)
                    .count(),
                8
            );
        },
    );
}

#[test]
fn profile_is_optional_and_preserves_existing_files() {
    let (dir, exe) = build("System.Console.WriteLine(42);");
    let path = dir.path().join("existing.json");
    fs::write(&path, "preserve").unwrap();
    let mut cmd = Command::new(exe);
    cmd.current_dir(dir.path())
        .env_remove("CSXX_GC_PROFILE")
        .env_remove("CSXX_GC_STATS");
    let normal = cmd.output().unwrap();
    assert!(normal.status.success());
    assert_eq!(normal.stdout, b"42\n");
    assert!(normal.stderr.is_empty());
    let failed = cmd.env("CSXX_GC_PROFILE", &path).output().unwrap();
    assert!(failed.status.success());
    assert_eq!(failed.stdout, normal.stdout);
    assert!(String::from_utf8_lossy(&failed.stderr).contains("cannot create CSXX_GC_PROFILE"));
    assert_eq!(fs::read_to_string(path).unwrap(), "preserve");
}

#[test]
fn channel_promises_and_abandoned_graphs_are_counted_at_shutdown() {
    let source = r#"using System;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;
var pipe = Channel.CreateBounded<string>(0);
var read = pipe.Reader.ReadAsync();
await pipe.Writer.WriteAsync("delivered");
Console.WriteLine(await read);
var stop = new CancellationTokenSource();
var cancel = pipe.Reader.ReadAsync(stop.Token);
stop.Cancel();
try { await cancel; } catch (OperationCanceledException ex) { Console.WriteLine("canceled"); }
var closed = pipe.Reader.ReadAsync();
pipe.Writer.TryComplete();
try { await closed; } catch (ChannelClosedException ex) { Console.WriteLine("closed"); }
var unused = Jobs.Drop("abandoned");
static class Jobs {
    public static async Task<string> Drop(string s) {
        await Task.Delay(1);
        return s + "!";
    }
}"#;
    run(
        source,
        "delivered\ncanceled\nclosed\n",
        &[(1, false), (4, true)],
        |heaps, _| {
            let promises = heaps
                .iter()
                .skip(1)
                .filter(|h| n(h, "collections") == 0 && n(h, "transferred_out") > 0)
                .count();
            assert_eq!(promises, 3);
            assert!(
                heaps
                    .iter()
                    .skip(1)
                    .any(|h| n(h, "disposed_bytes") > 0 && n(h, "transferred_out") == 0)
            );
        },
    );
}

#[test]
fn byte_pool_counts_successful_rents_and_returns_across_worker_heaps() {
    let source = r#"using System;
using System.Buffers;
using System.Threading.Tasks;

var a = Task.Run(() => Work.Move());
var b = Task.Run(() => Work.Move());
int x = await a;
int y = await b;
Console.WriteLine(x + y);
var pool = ArrayPool<byte>.Shared;
byte[] zero = pool.Rent(0);
pool.Return(zero);
try { pool.Return(zero); } catch (ObjectDisposedException) { }
try { pool.Rent(-1); } catch (ArgumentOutOfRangeException) { }
using var owner = MemoryPool<byte>.Shared.Rent(65536);
owner.Dispose();
owner.Dispose();

static class Work {
    public static int Move() {
        int sum = 0;
        var pool = ArrayPool<byte>.Shared;
        for (int i = 0; i < 128; ++i) {
            byte[] buffer = pool.Rent(65536);
            buffer[0] = (byte)i;
            sum += buffer[0];
            pool.Return(buffer, true);
        }
        return sum;
    }
}"#;
    let (dir, exe) = build(source);
    for stress in ["0", "1"] {
        let path = dir.path().join(format!("pool-{stress}.json"));
        let output = Command::new(&exe)
            .current_dir(dir.path())
            .env("CSXX_WORKERS", "4")
            .env("CSXX_GC_STRESS", stress)
            .env("CSXX_GC_PROFILE", &path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"16256\n");
        let report: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        verify(&report);
        let pool = &report["byte_pool"];
        assert_eq!(n(pool, "rent_count"), 258);
        assert_eq!(n(pool, "return_count"), 258);
        let hits = n(pool, "hit_count");
        let insertions = n(pool, "cached_count");
        let final_size = n(pool, "retained_bytes");
        let high = n(pool, "peak_retained_bytes");
        assert!(hits <= insertions && insertions <= 257);
        assert!(final_size <= high && high <= 4 * 1024 * 1024);
        assert!(n(pool, "hit_bytes") <= n(&report["totals"], "reused_bytes"));
        if stress == "1" {
            assert_eq!((hits, insertions, high), (0, 0, 0));
            assert_eq!(n(pool, "hit_bytes"), 0);
        } else {
            assert!(hits > 0 && final_size > 0, "{pool}");
            let size = n(pool, "hit_bytes") / hits;
            assert!(size > 65536);
            assert_eq!(size * hits, n(pool, "hit_bytes"));
            assert_eq!(size * (insertions - hits), final_size);
        }
    }
}
