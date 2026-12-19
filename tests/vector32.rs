//! Byte ranges and integer/hash operations across copies, slices and workers.
use std::{fs, process::Command};

fn verify(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for release in [false, true] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_WORKERS", "2")
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n"),
            expected
        );
    }
}

#[test]
fn first_match_is_relative_to_slice() {
    verify(
        include_str!("compatibility/match/span_byte_range.csxx"),
        "15\n12\n17\n0\n-1\n-1\n32\n",
    );
}

#[test]
fn xxh32_official_vectors_unaligned_and_shared() {
    // xxHash v0.8.3 cli/xsum_sanity_check.c. See runtime/third_party/xxhash.
    verify(
        r#"using System;
using System.IO.Hashing;
using System.Threading.Tasks;
byte[] data = new byte[224];
ulong state = 2654435761UL;
for (int i = 1; i <= 222; i++) {
    data[i] = (byte)(state >> 56);
    state *= 11400714785074694797UL;
}
var shared = Task.Run(() => Vectors.Check(data));
Console.WriteLine(Vectors.Check(data));
Console.WriteLine(await shared);
static class Vectors {
    public static bool Check(byte[] buffer) {
        ReadOnlySpan<byte> range = buffer.AsSpan(1,222);
        if (range.IndexOfAnyInRange((byte)0,(byte)0) != 0) return false;
        int seed = -1640531535;
        return XxHash32.HashToUInt32(range.Slice(0,0)) == 0x02CC5D05u &&
               XxHash32.HashToUInt32(range.Slice(0,0), seed) == 0x36B78AE7u &&
               XxHash32.HashToUInt32(range.Slice(0,1)) == 0xCF65B03Eu &&
               XxHash32.HashToUInt32(range.Slice(0,1), seed) == 0xB4545AA4u &&
               XxHash32.HashToUInt32(range.Slice(0,14)) == 0x1208E7E2u &&
               XxHash32.HashToUInt32(range.Slice(0,14), seed) == 0x6AF1D1FEu &&
               XxHash32.HashToUInt32(range) == 0x5BD11DBDu &&
               XxHash32.HashToUInt32(range, seed) == 0x58803C5Fu;
    }
}
"#,
        "True\nTrue\n",
    );
}

#[test]
fn dictionary_capacity_and_string_cache_preserve_keys() {
    verify(
        r#"using System;
using System.Collections.Generic;
for (int capacity = 4; capacity <= 17; capacity++) {
    var table = new Dictionary<string,int>(capacity);
    string prefix = "a\0🚀";
    for (int i = 0; i < 120; i++) table.Add(prefix + i, i);
    for (int i = 0; i < 120; i += 2) {
        string key = prefix + i;
        if (!table.Remove(key) || table.ContainsKey(key)) return 1;
        table.Add(key, i);
    }
    for (int i = 0; i < 120; i++) {
        string key = prefix + i;
        if (table[key] != i || table[key] != i) return 2;
    }
    table.Clear();
    table.Add("a\0🚀", 42);
    if (table[prefix] != 42 || table.Count != 1) return 3;
}
Console.WriteLine("ok");
return 0;
"#,
        "ok\n",
    );
}
