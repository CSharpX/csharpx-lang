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

fn probe(exe: &std::path::Path) -> Command {
    let mut command = Command::new(exe);
    command
        .env_remove("CSXX_GC_PROFILE_MODE")
        .env_remove("CSXX_GC_REUSE_BYTES")
        .env_remove("CSXX_GC_TASK_REUSE_BYTES")
        .env_remove("CSXX_GC_TASK_ARRAY_REUSE_BYTES")
        .env_remove("CSXX_GC_TARGET_US")
        .env_remove("CSXX_GC_PROCESS_REUSE_BYTES")
        .env_remove("CSXX_GC_TRIM_ON_WAIT")
        .env_remove("CSXX_GC_STATS")
        .env("CSXX_GC_STRESS", "0");
    command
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
        let mut cmd = probe(&exe);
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
    // Check aggregate accounting on the same graphs, including abandoned
    // jobs, transfers, nested exceptions and canceled channel promises.
    summary(&exe, stdout, &[("CSXX_GC_TASK_REUSE_BYTES", "65536")]);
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
fn native_group_observers_request_a_poll_below_the_managed_threshold() {
    // Keep two groups alive while dropping 512 groups of 64 distinct jobs.
    // Together their observer slots reach 1 MiB while the snapshots stay below it.
    run(
        r#"using System;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;

var idle = Channel.CreateBounded<int>(1);
var stop = new CancellationTokenSource();
var inputs = new Task<bool>[64];
for (int i = 0; i < inputs.Length; i++) inputs[i] = idle.Reader.WaitToReadAsync(stop.Token);
var pending = inputs[0];
var all = Task.WhenAll(inputs);
var any = Task.WhenAny(inputs);
for (int i = 0; i < 256; i++) {
    Task.WhenAll(inputs);
    Task.WhenAny(inputs);
}
if (pending.IsCompleted || all.IsCompleted || any.IsCompleted) return 1;
stop.Cancel();
var winner = await any;
if (!winner.IsCompleted) return 2;
try { await all; return 3; }
catch (OperationCanceledException error) { Console.WriteLine("canceled"); }
idle.Writer.Complete();
await idle.Reader.Completion;
return 0;"#,
        "canceled\n",
        &[(1, false), (4, true)],
        |heaps, _| {
            assert_eq!(heaps.len(), 65); // Caller and one cancellation graph per job.
            let main = heaps[0];
            assert!(n(main, "allocated_bytes") < 1024 * 1024);
            assert!(n(main, "collections") > 0);
            assert!(n(main, "reclaimed_bytes") > 0);
            assert!(n(main, "transferred_in") > 0);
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
    let mut cmd = probe(&exe);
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
fn detached_channel_strings_trigger_collection_before_shutdown() {
    let source = r#"using System;
using System.Threading.Channels;
var pipe = Channel.CreateBounded<string>(0);
string payload = "x";
for (int i = 0; i < 16; i++) payload += payload;
for (int i = 0; i < 32; i++) {
    pipe.Reader.ReadAsync();
    if (!pipe.Writer.TryWrite(payload)) return 1;
}
Console.WriteLine(payload.Length);
return 0;"#;
    run(source, "65536\n", &[(1, false)], |heaps, _| {
        // The reader allocates only the input and small task wrappers.
        // Every copied payload is still detached when its task is dropped.
        assert!(n(heaps[0], "allocated_bytes") < 1024 * 1024);
        assert!(n(heaps[0], "collections") >= 16);
        assert_eq!(heaps.len(), 33);
        for result in &heaps[1..] {
            assert!(n(result, "disposed_bytes") >= 65536);
            assert_eq!(n(result, "transferred_out"), 0);
        }
    });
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
        let output = probe(&exe)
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
    let disabled = summary(&exe, "16256\n", &[("CSXX_GC_PROCESS_REUSE_BYTES", "0")]);
    assert_eq!(n(&disabled, "peak_process_retained_bytes"), 0);
    assert!(n(&disabled["byte_pool"], "hit_bytes") > 0);
    assert_eq!(
        n(&disabled["totals"], "reused_bytes"),
        n(&disabled["byte_pool"], "hit_bytes")
    );
}

fn summary(exe: &std::path::Path, stdout: &str, settings: &[(&str, &str)]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("summary ★.json");
    let out = probe(exe)
        .current_dir(dir.path())
        .env("CSXX_GC_PROFILE", &path)
        .env("CSXX_GC_PROFILE_MODE", "summary")
        .envs(settings.iter().copied())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, stdout.as_bytes());
    assert!(out.stderr.is_empty(), "{out:?}");
    let data = fs::read(path).unwrap();
    assert!(data.len() < 4096);
    let report: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(report["schema"], 2);
    assert!(report["events"].as_array().unwrap().is_empty());
    let t = &report["totals"];
    let allocated = n(t, "allocated_bytes");
    assert_eq!(allocated, n(t, "fresh_bytes") + n(t, "reused_bytes"));
    assert_eq!(allocated, n(t, "reclaimed_bytes") + n(t, "disposed_bytes"));
    assert_eq!(n(t, "transferred_in"), n(t, "transferred_out"));
    assert!(n(&report, "max_live_after_gc") <= n(&report, "max_heap_bytes"));
    assert!(n(&report, "max_heap_bytes") <= allocated);
    let high = n(&report, "peak_process_retained_bytes");
    assert!(high >= n(&report, "max_retained_bytes"));
    assert_eq!(n(&report, "final_process_retained_bytes"), 0);
    if let Some(limit) = report["process_reuse_limit_bytes"].as_u64() {
        assert!(high <= limit);
    } else {
        assert_eq!(report["process_reuse_limit_bytes"], Value::Null);
        assert_eq!(n(&report, "process_reuse_denied_bytes"), 0);
    }
    for field in ["pause_ns", "safepoint_wait_ns"] {
        let h = &report[field];
        let numbers = |key: &str| {
            h[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect::<Vec<_>>()
        };
        let bounds = numbers("upper_bounds");
        let counts = numbers("counts");
        let max = n(h, "max");
        assert_eq!(bounds.len(), counts.len());
        assert_eq!(bounds.first(), Some(&0));
        assert_eq!(bounds.last(), Some(&u64::MAX));
        assert!(bounds.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(counts.iter().sum::<u64>(), n(t, "collections"));
        assert!(max <= n(t, field));
        if let Some(last) = counts.iter().rposition(|count| *count > 0) {
            assert_eq!(bounds.partition_point(|&bound| bound < max), last);
        } else {
            assert_eq!(max, 0);
        }
    }
    report
}

#[test]
fn bounded_summary_without_collections_and_invalid_configuration() {
    let (dir, exe) = build(r#"System.Console.WriteLine("ok");"#);
    let report = summary(&exe, "ok\n", &[]);
    assert_eq!(n(&report, "heap_count"), 1);
    assert_eq!(n(&report["totals"], "collections"), 0);
    assert_eq!(n(&report, "max_live_after_gc"), 0);
    assert_eq!(n(&report, "reuse_limit_bytes"), 1048576);
    assert_eq!(n(&report, "task_reuse_limit_bytes"), 0);
    assert_eq!(report.get("process_reuse_limit_bytes"), Some(&Value::Null));
    assert_eq!(n(&report, "peak_process_retained_bytes"), 0);
    for (key, bad) in [
        ("CSXX_GC_PROFILE_MODE", "summry"),
        ("CSXX_GC_REUSE_BYTES", "-1"),
        ("CSXX_GC_REUSE_BYTES", "1048577"),
        ("CSXX_GC_TASK_REUSE_BYTES", "65537"),
        ("CSXX_GC_TASK_REUSE_BYTES", "9999999999999999999999999999"),
        ("CSXX_GC_TASK_REUSE_BYTES", "32k"),
        ("CSXX_GC_TASK_ARRAY_REUSE_BYTES", "1048577"),
        ("CSXX_GC_TASK_ARRAY_REUSE_BYTES", "-1"),
        ("CSXX_GC_TASK_ARRAY_REUSE_BYTES", "128KiB"),
        ("CSXX_GC_PROCESS_REUSE_BYTES", "-1"),
        ("CSXX_GC_PROCESS_REUSE_BYTES", "16777217"),
        ("CSXX_GC_PROCESS_REUSE_BYTES", "999999999999999"),
        ("CSXX_GC_PROCESS_REUSE_BYTES", " "),
    ] {
        let path = dir.path().join("invalid.json");
        let out = probe(&exe)
            .env("CSXX_GC_PROFILE", &path)
            .env(key, bad)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(key),
            "{out:?}"
        );
        assert!(!path.exists());
    }
}

#[test]
fn main_reuse_obeys_byte_limits_and_can_trim_before_waiting() {
    let (_dir, exe) = build(
        r#"using System;
using System.Threading.Tasks;
for (int i = 0; i < 8; i++) {
    for (int j = 0; j < 64; j++) {
        var small = new byte[8];
        small[0] = 42;
    }
    var trigger = new byte[1048576];
}
await Task.Delay(100);
Console.WriteLine("ok");
"#,
    );
    for (limit, trim) in [(0, false), (1, false), (4096, false), (4096, true)] {
        let report = summary(
            &exe,
            "ok\n",
            &[
                ("CSXX_GC_REUSE_BYTES", &limit.to_string()),
                ("CSXX_GC_TRIM_ON_WAIT", if trim { "1" } else { "0" }),
            ],
        );
        let t = &report["totals"];
        let high = n(&report, "max_retained_bytes");
        assert_eq!(n(&report, "reuse_limit_bytes"), limit);
        assert!(high <= limit);
        assert_eq!(high > 0, limit == 4096);
        assert_eq!(n(t, "reused_bytes") > 0, high > 0);
        assert_eq!(n(&report, "trimmed_bytes") > 0, trim);
        assert_eq!(n(t, "retained_bytes") > 0, !trim && high > 0);
    }
    let bad = probe(&exe)
        .env("CSXX_GC_TRIM_ON_WAIT", "2")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("CSXX_GC_TRIM_ON_WAIT"));
}

#[test]
fn task_reuse_is_local_to_one_run_and_zeroes_arrays_and_cyclic_objects() {
    let (_dir, exe) = build(include_str!("native/task_reuse.csxx"));
    for (workers, limit, stress) in [
        ("1", 0, false),
        ("1", 4096, false),
        ("4", 65536, false),
        ("4", 65536, true),
    ] {
        let report = summary(
            &exe,
            "ok\n",
            &[
                ("CSXX_WORKERS", workers),
                ("CSXX_GC_REUSE_BYTES", "0"),
                ("CSXX_GC_TASK_REUSE_BYTES", &limit.to_string()),
                ("CSXX_GC_PROCESS_REUSE_BYTES", "16777216"),
                ("CSXX_GC_STRESS", if stress { "1" } else { "0" }),
            ],
        );
        let t = &report["totals"];
        let effective = if stress { 0 } else { limit };
        let high = n(&report, "max_task_retained_bytes");
        assert_eq!(n(&report, "task_reuse_limit_bytes"), effective);
        assert_eq!(n(&report, "max_retained_bytes"), high);
        assert!(high <= effective);
        assert_eq!(high > 0, effective > 0);
        assert_eq!(n(t, "reused_bytes") > 0, effective > 0);
        assert_eq!(n(t, "retained_bytes"), 0);
        assert_eq!(n(&report, "trimmed_bytes") > 0, effective > 0);
        assert!(n(t, "transferred_in") > 0);
        assert!(n(&report, "heap_count") >= 5);
        if stress {
            assert!(n(t, "collections") > 1000);
            assert_eq!(n(&report, "process_reuse_limit_bytes"), 0);
            assert_eq!(n(&report, "process_reuse_denied_bytes"), 0);
        }
    }
}

#[test]
fn worker_array_cache_zeroes_mixed_bins_and_releases_combined_credit() {
    let (_dir, exe) = build(
        r#"using System;
using System.Threading.Tasks;
var jobs = new Task<int>[4];
for (int i = 0; i < jobs.Length; i++) jobs[i] = Work.Run(i);
int total = 0;
var results = await Task.WhenAll(jobs);
foreach (int value in results) total += value;
Console.WriteLine(total);
static class Work {
    public static void Burst() {
        for (int pass = 0; pass < 3; pass++) {
            for (int i = 0; i < 256; i++) {
                byte[] a = new byte[256];
                int[] b = new int[76];
                if (a[0] != 0 || a[255] != 0 || b[0] != 0 || b[75] != 0)
                    throw new Exception("dirty array");
                a[0] = 99;
                a[255] = 33;
                b[0] = -1;
                b[75] = 1234;
            }
            var trigger = new byte[131072];
        }
    }
    public static async Task<int> Run(int seed) {
        var saved = new byte[256];
        saved[0] = (byte)(40 + seed);
        Burst();
        Task.Delay(1).Wait();
        Burst();
        await Task.Delay(1);
        Burst();
        return saved[0];
    }
}"#,
    );
    for (workers, local, process, stress) in [
        ("1", 0, 8192, false),
        ("1", 8192, 335, false),
        ("1", 8192, 720, false),
        ("4", 8192, 16384, false),
        ("4", 8192, 8192, true),
    ] {
        let report = summary(
            &exe,
            "166\n",
            &[
                ("CSXX_WORKERS", workers),
                ("CSXX_GC_TARGET_US", "50"),
                ("CSXX_GC_TASK_ARRAY_REUSE_BYTES", &local.to_string()),
                ("CSXX_GC_PROCESS_REUSE_BYTES", &process.to_string()),
                ("CSXX_GC_REUSE_BYTES", "0"),
                ("CSXX_GC_STRESS", if stress { "1" } else { "0" }),
            ],
        );
        let active = !stress && local != 0;
        let hit = active && process >= 336;
        if active {
            assert_eq!(n(&report, "task_array_reuse_limit_bytes"), local);
            assert_eq!(
                n(&report, "max_task_array_retained_bytes"),
                n(&report, "max_task_retained_bytes")
            );
        } else {
            assert!(report.get("task_array_reuse_limit_bytes").is_none());
        }
        let high = n(&report, "max_task_retained_bytes");
        assert!(high <= local.min(process));
        assert_eq!(high > 0, hit);
        assert_eq!(n(&report["totals"], "reused_bytes") > 0, hit);
        if hit && workers == "1" {
            assert_eq!(high, 720);
            assert!(n(&report, "trimmed_bytes") > high);
        }
        if active && process < local {
            assert!(n(&report, "process_reuse_denied_bytes") > 0);
        }
    }
}

#[test]
fn process_reuse_budget_is_shared_and_refunded_across_task_suspension() {
    let (_dir, exe) = build(include_str!("native/task_reuse.csxx"));
    // The fixture fills the main cache before spawning workers. Without
    // trimming it remains charged throughout the overlapping worker bursts.
    for (workers, limit, trim) in [
        ("1", 6144, false),
        ("4", 6144, false),
        ("4", 4096, true),
        ("4", 0, false),
        ("1", 1, true),
        ("4", 16777216, false),
    ] {
        let report = summary(
            &exe,
            "ok\n",
            &[
                ("CSXX_WORKERS", workers),
                ("CSXX_GC_REUSE_BYTES", "4096"),
                ("CSXX_GC_TASK_REUSE_BYTES", "65536"),
                ("CSXX_GC_PROCESS_REUSE_BYTES", &limit.to_string()),
                ("CSXX_GC_TRIM_ON_WAIT", if trim { "1" } else { "0" }),
            ],
        );
        let high = n(&report, "peak_process_retained_bytes");
        let denied = n(&report, "process_reuse_denied_bytes");
        let task = n(&report, "max_task_retained_bytes");
        assert_eq!(n(&report, "process_reuse_limit_bytes"), limit);
        assert_eq!(denied > 0, limit < 16777216);
        assert_eq!(n(&report["totals"], "reused_bytes") > 0, limit >= 4096);
        if limit < 4096 {
            assert_eq!(high, 0);
        } else {
            assert!(task > 0);
            assert!(n(&report, "trimmed_bytes") > 0);
            if workers == "1" {
                // The same credit must be available again after each
                // synchronous wait, suspension and final detach.
                assert!(n(&report, "trimmed_bytes") > high);
            }
            if !trim {
                assert!(high > n(&report, "max_retained_bytes"));
            }
        }
    }
    // The cap is independent of diagnostics.
    let out = probe(&exe)
        .env_remove("CSXX_GC_PROFILE")
        .env("CSXX_GC_PROCESS_REUSE_BYTES", "4096")
        .env("CSXX_GC_TASK_REUSE_BYTES", "65536")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"ok\n");
    assert!(out.stderr.is_empty());
}

#[test]
fn four_order_producers_transfer_json_batches_and_balance_every_heap() {
    let (_dir, exe) = build(include_str!("../examples/RecordStress/Program.csxx"));
    for (workers, stress) in [("1", "1"), ("4", "1"), ("4", "0")] {
        let report = summary(
            &exe,
            "Verified 1024 orders, 32 keys, 1536 net units, 302592 cents.\n",
            &[
                ("CSXX_WORKERS", workers),
                ("CSXX_GC_STRESS", stress),
                ("CSXX_GC_PROCESS_REUSE_BYTES", "8192"),
                ("CSXX_GC_TASK_REUSE_BYTES", "4096"),
            ],
        );
        assert!(n(&report, "heap_count") >= 5);
        assert!(n(&report["totals"], "transferred_in") > 0);
        if stress == "1" {
            assert!(n(&report["totals"], "collections") > 0);
        }
    }
}

#[test]
fn pause_target_uses_per_heap_feedback_and_preserves_results() {
    let (dir, exe) = build(
        r#"using System;
using System.Threading.Tasks;
var jobs = new Task<int>[8];
for (int i = 0; i < jobs.Length; i++) jobs[i] = Work.Run(i);
var result = await Task.WhenAll(jobs);
int total = 0;
foreach (int n in result) total += n;
Console.WriteLine(total);
static class Work {
    public static async Task<int> Run(int seed) {
        int sum = seed;
        for (int i = 0; i < 192; i++) {
            byte[] scratch = new byte[16384];
            scratch[0] = (byte)i;
            if (i == 70) await Task.Delay(1);
            sum += scratch[0];
        }
        return sum;
    }
}
"#,
    );
    for (workers, start, stress, cache) in [
        (1, 0, 0, 0),
        (4, 1, 0, 0),
        (4, 1, 1, 131072),
        (4, 1, 0, 131072),
    ] {
        let path = dir
            .path()
            .join(format!("events-{workers}-{stress}-{cache}.json"));
        let result = probe(&exe)
            .env("CSXX_GC_TARGET_US", "50")
            .env("CSXX_GC_TASK_ARRAY_REUSE_BYTES", cache.to_string())
            .env("CSXX_GC_PROFILE", &path)
            .env("CSXX_PARALLEL_START", start.to_string())
            .env("CSXX_GC_STRESS", stress.to_string())
            .env("CSXX_WORKERS", workers.to_string())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "146716");
        let json: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let heaps = verify(&json);
        let mut caps = vec![1048576_u64; heaps.len()];
        if stress == 0 && cache != 0 {
            caps[1..].fill(cache);
        }
        let mut budgets = caps.clone();
        let mut count = 0;
        for event in json["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "collection")
        {
            let index = n(event, "heap_id") as usize;
            let b = &mut budgets[index];
            let elapsed = n(event, "pause_ns");
            if stress == 0 && elapsed != 0 {
                if elapsed > 50000 {
                    *b = (*b / 2).max(65536);
                } else if elapsed < 25000 {
                    *b = (*b * 2).min(caps[index]);
                }
            }
            let live = n(event, "live_after_gc");
            assert_eq!(n(event, "next_budget_bytes"), *b);
            assert_eq!(n(event, "next_threshold_bytes"), live + live.max(*b));
            count += 1;
        }
        assert!(count >= 16);
    }
    for (key, bad) in [
        ("CSXX_GC_TARGET_US", "-1"),
        ("CSXX_GC_TARGET_US", "1000001"),
        ("CSXX_PARALLEL_START", "2"),
    ] {
        let out = probe(&exe).env(key, bad).output().unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(key),
            "{out:?}"
        );
    }
}
