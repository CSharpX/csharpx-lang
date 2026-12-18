//! Run the example under allocation stress in both native build profiles.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

#[test]
fn record_keys_and_checked_reservations_preserve_depot_balances() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("StockLedger.csxxproj"),
        include_str!("../examples/StockLedger/StockLedger.csxxproj"),
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        include_str!("../examples/StockLedger/Program.csxx"),
    )
    .unwrap();
    for profile in ["Debug", "Release"] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "."])
            .args((profile == "Release").then_some("--release"))
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let run = |args: &[&str]| {
            Command::new(root.join(format!("bin/{profile}/StockLedger{EXE_SUFFIX}")))
                .current_dir(root)
                .args(args)
                .env("CSXX_GC_STRESS", "1")
                .env_remove("CSXX_GC_STATS")
                .output()
                .unwrap()
        };
        for (args, reserved, free, prefix) in [
            (&[][..], 6, 3, ""),
            (&["7"], 9, 0, ""),
            (&["8"], 2, 7, "Reservation declined.\n"),
            (&["2147483647"], 2, 7, "Reservation declined.\n"),
        ] {
            let result = run(args);
            assert!(
                result.status.success() && result.stderr.is_empty(),
                "{result:?}"
            );
            assert_eq!(
                String::from_utf8(result.stdout).unwrap(),
                format!(
                    "{prefix}West opened with 12 on hand and 0 reserved.\n\
                     West M8 has 9 on hand, {reserved} reserved, {free} available.\n\
                     East M8 has 8 on hand, 0 reserved, 8 available.\n"
                )
            );
        }
        for (args, held, free) in [
            (&["--summary"][..], 6, 11),
            (&["--summary", "5"], 7, 10),
            (&["--summary", "7"], 9, 8),
        ] {
            let result = run(args);
            assert!(
                result.status.success() && result.stderr.is_empty(),
                "{result:?}"
            );
            assert_eq!(
                String::from_utf8(result.stdout).unwrap(),
                format!(
                    "West opened with 12 on hand and 0 reserved.\nSKU M8    On hand   17 Reserved {held:4} Available {free:4}\n"
                )
            );
        }
        for (quantity, accepted, reserved) in
            [("5", true, 7), ("8", false, 2), ("2147483647", false, 2)]
        {
            let result = run(&["--json", quantity]);
            assert!(
                result.status.success() && result.stderr.is_empty(),
                "{result:?}"
            );
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
                serde_json::json!({
                    "Sku": "M8", "Accepted": accepted, "OnHand": 17,
                    "Reserved": reserved, "Available": 17 - reserved
                })
            );
        }
        for args in [
            &["0"][..],
            &["-1"],
            &["bad"],
            &["2147483648"],
            &["1", "2"],
            &["--summary", "bad"],
            &["--summary", "1", "2"],
            &["--json", "0"],
            &["--json", "5", "8"],
        ] {
            let result = run(args);
            assert_eq!(result.status.code(), Some(2), "{result:?}");
            assert!(result.stdout.is_empty());
            assert_eq!(
                result.stderr,
                b"Supply one positive reservation quantity.\n"
            );
        }
    }
}
