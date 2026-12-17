//! Check ArrivalAudit against raw fixed-arrival rows in both native profiles.
use serde_json::{Value, json};
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn report(
    rate: u64,
    seconds: u64,
    clients: u64,
    rows: impl IntoIterator<Item = [u64; 6]>,
) -> Value {
    let rows: Vec<_> = rows
        .into_iter()
        .map(|[due, release, issue, end, client, id]| {
            json!([due, release, issue, end, client, "ok", id])
        })
        .collect();
    json!({
        "schema": 1, "verified": true, "complete": true,
        "settings": {"rate": rate, "seconds": seconds, "clients": clients},
        "columns": ["due_ns", "release_ns", "issue_ns", "end_ns", "client", "result", "note_id"],
        "rows": rows,
    })
}

#[test]
fn reconstructs_scheduled_tails_and_rejects_invalid_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("ArrivalAudit.csxxproj"),
        include_str!("../examples/ArrivalAudit/ArrivalAudit.csxxproj"),
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/ArrivalAudit/Program.csxx"),
    )
    .unwrap();

    // Issues and IDs can arrive out of order. The third release coincides
    // with the second issue, so Q remains two. Client zero has no idle gap.
    let mut burst = report(
        3,
        1,
        2,
        [
            [0, 1, 700_000_000, 700_000_050, 0, 4],
            [333_333_333, 333_333_340, 666_666_666, 700_000_049, 1, 3],
            [666_666_666, 666_666_666, 700_000_050, 3_666_666_666, 0, 5],
        ],
    );
    // Ignore the slowest commit from warmup. Convert the measured batch's
    // absolute end back to the relative clock used by the request rows.
    let epoch = 9_000_000_000u64;
    burst["epoch_ns"] = json!(epoch);
    burst["sqlite_trace"] = json!({"groups": {"commit": {"slowest": [
        [epoch - 100, 80, epoch - 120, 1],
        [epoch + 700_000_015, 31, epoch + 700_000_001, 2],
        [epoch + 700_000_100, 17, epoch + 700_000_080, 1]
    ]}}});
    let immediate = report(1, 1, 1, [[0, 0, 0, 42, 0, 2]]);
    // Two releases together while only the second request is still in flight.
    let tied = report(
        4,
        1,
        2,
        [
            [0, 0, 0, 500_000_000, 0, 3],
            [250_000_000, 250_000_000, 250_000_000, 750_000_010, 1, 4],
            [500_000_000, 750_000_000, 750_000_010, 750_000_020, 0, 5],
            [750_000_000, 750_000_000, 750_000_010, 750_000_030, 1, 6],
        ],
    );
    // Multiplication by 37 permutes the 1,000 ranks. Scheduled latencies
    // are 10,000 + 10 * rank, so neither tail equals the maximum.
    let ranked = report(
        500,
        2,
        1,
        (0..1000).map(|i| {
            let due = i * 2_000_000;
            let rank = i * 37 % 1000 + 1;
            [
                due,
                due + 7,
                due + 7 + rank,
                due + 10_000 + 10 * rank,
                0,
                i + 2,
            ]
        }),
    );
    // Cross both rank boundaries around 1,000 observations. Nine equal
    // delays and a final outlier leave exactly ten nonzero dispatches.
    for n in [999, 1001] {
        let boundary = report(
            n,
            1,
            1,
            (0..n).map(|i| {
                let due = i * 1_000_000_000 / n;
                let (dispatch, latency) = match i {
                    0..=8 => (7, 19),
                    9 => (0, 6),
                    _ if i == n - 1 => (13, 31),
                    _ => (0, 0),
                };
                [due, due, due + dispatch, due + latency, 0, i + 2]
            }),
        );
        fs::write(root.join(format!("{n}.json")), boundary.to_string()).unwrap();
    }
    for (name, data) in [
        ("fixed burst.json", &burst),
        ("immediate.json", &immediate),
        ("tied.json", &tied),
        ("ranked.json", &ranked),
    ] {
        fs::write(root.join(name), data.to_string()).unwrap();
    }
    fs::write(root.join("broken.json"), b"{").unwrap();

    for profile in ["Debug", "Release"] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "."])
            .args((profile == "Release").then_some("--release"))
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let run = |args: &[&str], stress: &str| {
            Command::new(root.join(format!("bin/{profile}/ArrivalAudit{EXE_SUFFIX}")))
                .current_dir(root)
                .args(args)
                .env("CSXX_GC_STRESS", stress)
                .env_remove("CSXX_GC_STATS")
                .output()
                .unwrap()
        };
        let check = |args: &[&str], stress: &str, expected: &[Value]| {
            let output = run(args, stress);
            assert!(
                output.status.success() && output.stderr.is_empty(),
                "{output:?}"
            );
            let stdout = String::from_utf8(output.stdout).unwrap();
            let actual: Vec<Value> = stdout
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(actual, expected, "{profile} {args:?}");
        };
        check(
            &["fixed burst.json", "immediate.json", "tied.json"],
            "1",
            &[
                json!({
                    "Count": 3, "Rate": 3, "P99Ns": 3_000_000_000u64, "P999Ns": 3_000_000_000u64,
                    "DispatchP99Ns": 700_000_000, "Peak": 2, "PeakNs": 333_333_340,
                    "InFlightAtPeak": 0, "MaxReleaseGapNs": 333_333_339,
                    "MaxIssueGapNs": 33_333_334, "MaxReplyGapNs": 2_966_666_616u64,
                    "LongestCommitNs": 31, "CommitBatch": 2, "CommitEndNs": 700_000_046
                }),
                json!({
                    "Count": 1, "Rate": 1, "P99Ns": 42, "P999Ns": 42,
                    "DispatchP99Ns": 0, "Peak": 0, "PeakNs": 0,
                    "InFlightAtPeak": 0, "MaxReleaseGapNs": 0,
                    "MaxIssueGapNs": 0, "MaxReplyGapNs": 0,
                    "LongestCommitNs": 0, "CommitBatch": 0, "CommitEndNs": 0
                }),
                json!({
                    "Count": 4, "Rate": 4, "P99Ns": 500_000_010, "P999Ns": 500_000_010,
                    "DispatchP99Ns": 250_000_010, "Peak": 2, "PeakNs": 750_000_000,
                    "InFlightAtPeak": 1, "MaxReleaseGapNs": 500_000_000,
                    "MaxIssueGapNs": 500_000_010, "MaxReplyGapNs": 250_000_010,
                    "LongestCommitNs": 0, "CommitBatch": 0, "CommitEndNs": 0
                }),
            ],
        );
        check(
            &["ranked.json"],
            "0",
            &[json!({
                "Count": 1000, "Rate": 500, "P99Ns": 19_900, "P999Ns": 19_990,
                "DispatchP99Ns": 997, "Peak": 1, "PeakNs": 7,
                "InFlightAtPeak": 0, "MaxReleaseGapNs": 2_000_000,
                "MaxIssueGapNs": 2_000_037, "MaxReplyGapNs": 2_000_370,
                "LongestCommitNs": 0, "CommitBatch": 0, "CommitEndNs": 0
            })],
        );
        // P99 moves from the tenth largest to the eleventh largest.
        // P99.9 moves from the maximum to the second largest.
        check(
            &["999.json", "1001.json"],
            "1",
            &[
                json!({
                    "Count": 999, "Rate": 999, "P99Ns": 19, "P999Ns": 31,
                    "DispatchP99Ns": 7, "Peak": 1, "PeakNs": 0,
                    "InFlightAtPeak": 0, "MaxReleaseGapNs": 1_001_001,
                    "MaxIssueGapNs": 1_001_014, "MaxReplyGapNs": 1_001_032,
                    "LongestCommitNs": 0, "CommitBatch": 0, "CommitEndNs": 0
                }),
                json!({
                    "Count": 1001, "Rate": 1001, "P99Ns": 6, "P999Ns": 19,
                    "DispatchP99Ns": 0, "Peak": 1, "PeakNs": 0,
                    "InFlightAtPeak": 0, "MaxReleaseGapNs": 999_001,
                    "MaxIssueGapNs": 999_014, "MaxReplyGapNs": 999_032,
                    "LongestCommitNs": 0, "CommitBatch": 0, "CommitEndNs": 0
                }),
            ],
        );

        let reject = |args: &[&str], case: &str| {
            let output = run(args, "0");
            assert_eq!(output.status.code(), Some(2), "{profile} {case} {output:?}");
            assert!(
                output.stdout.is_empty() && !output.stderr.is_empty(),
                "{case} {output:?}"
            );
        };
        reject(&[], "missing arguments");
        reject(&["missing.json"], "missing file");
        reject(&["broken.json"], "malformed JSON");
        for (pointer, replacement) in [
            ("/schema", json!(2)),
            ("/verified", json!(false)),
            ("/verified", json!("true")),
            ("/complete", json!(false)),
            ("/settings/rate", json!(0)),
            ("/settings/seconds", json!(2)),
            ("/settings/clients", json!(129)),
            ("/columns/0", json!("issue_ns")),
            ("/epoch_ns", json!(-1)),
            ("/sqlite_trace/groups/commit/slowest/1", json!([epoch])),
            ("/sqlite_trace/groups/commit/slowest/0/2", json!(-1)),
            ("/sqlite_trace/groups/commit/slowest/0/2", json!(epoch - 99)),
            ("/sqlite_trace/groups/commit/slowest/0/1", json!(101)), // straddles epoch
            (
                "/sqlite_trace/groups/commit/slowest/2/1",
                json!(3_000_000_000u64),
            ), // after last reply
            ("/sqlite_trace/groups/commit/slowest/2/1", json!(-1)),
            ("/sqlite_trace/groups/commit/slowest/1/1", json!(i64::MAX)),
            ("/sqlite_trace/groups/commit/slowest/1/3", json!(0)),
            ("/sqlite_trace/groups/commit/slowest/1/3", json!(17)),
            ("/rows/1", json!([333_333_333])),
            ("/rows/0/0", json!("0")),
            ("/rows/1/0", json!(333_333_334)), // deadline must round down
            ("/rows/1/1", json!(333_333_332)), // released before due
            ("/rows/0/1", json!(400_000_000)), // next release goes backwards
            ("/rows/1/2", json!(333_333_339)), // issue before release
            ("/rows/1/3", json!(666_666_665)), // end before issue
            ("/rows/2/2", json!(700_000_049)), // one ns overlap on client zero
            ("/rows/1/4", json!(2)),
            ("/rows/1/5", json!("dropped")),
            ("/rows/1/6", json!(4)), // duplicate
            ("/rows/1/6", json!(2)), // warmup ID
            ("/rows/1/6", json!(6)), // past the final ID
        ] {
            let mut bad = burst.clone();
            let case = format!("{pointer} = {replacement}");
            *bad.pointer_mut(pointer).unwrap() = replacement;
            fs::write(root.join("invalid.json"), bad.to_string()).unwrap();
            reject(&["invalid.json"], &case);
        }
    }
}
