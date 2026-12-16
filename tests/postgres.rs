//! These tests need no server or libpq. The live fixture runs via tools/verify_postgres.py.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

#[test]
fn postgres_is_optional_and_open_errors_are_catchable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Probe.csxx"),
        r#"using System;
using System.Data.Postgres;
using System.Data.Sqlite;
using System.Threading;
try { new PostgresConnection(null); return 1; } catch (ArgumentNullException e) {}
try { new PostgresConnection("", 0); return 2; } catch (ArgumentOutOfRangeException e) {}
try { new PostgresConnection("", 129); return 3; } catch (ArgumentOutOfRangeException e) {}
try { new PostgresConnection("bad\0name").Open(); return 4; }
catch (PostgresException e) { if (e.SqlState != "22023") return 5; }
using var db = new PostgresConnection("application_name=private-value", 1);
try { db.Execute("SELECT 1"); return 6; } catch (InvalidOperationException e) {}
try { db.BeginTransaction(); return 7; } catch (InvalidOperationException e) {}
try { db.Open(); return 8; }
catch (PostgresException e)
{
    if (e.SqlState != "08001" || !e.Message.Contains("CSXX_LIBPQ") || e.Message.Contains("private-value")) return 9;
}
if (db.IsOpen || !PostgresConnection.ClearPool()) return 10;
try { await db.OpenAsync(); return 13; }
catch (PostgresException e)
{
    if (e.SqlState != "08001" || !e.Message.Contains("CSXX_LIBPQ") || e.Message.Contains("private-value")) return 14;
}
try { await db.OpenAsync(0); return 15; } catch (ArgumentOutOfRangeException e) {}
try { await db.OpenAsync(1, null); return 16; } catch (ArgumentNullException e) {}
try { await db.BeginTransactionAsync(); return 17; } catch (InvalidOperationException e) {}
try { await db.ExecuteAsync("DELETE FROM t"); return 18; } catch (InvalidOperationException e) {}
try { await new PostgresConnection("bad\0name").OpenAsync(); return 19; }
catch (PostgresException e) { if (e.SqlState != "22023") return 20; }
var stop = new CancellationTokenSource();
stop.Cancel();
try { await db.OpenAsync(stop.Token); return 21; } catch (OperationCanceledException e) {}
if (db.IsOpen || !PostgresConnection.ClearPool()) return 22;
await db.CloseAsync();
db.Close();
db.Dispose();
try { db.Open(); return 11; } catch (ObjectDisposedException e) {}
try { await db.OpenAsync(); return 23; } catch (ObjectDisposedException e) {}
await db.DisposeAsync();
using var local = new SqliteConnection(":memory:");
local.Open();
if (local.ExecuteScalar("SELECT 42") != "42") return 12;
Console.WriteLine("OK");
return 0;"#,
    )
    .unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["build", "Probe.csxx", "--release"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let result = Command::new(root.join(format!("bin/Release/Probe{EXE_SUFFIX}")))
        .current_dir(root)
        .env("CSXX_LIBPQ", root.join("missing-libpq"))
        .env("CSXX_GC_STRESS", "1")
        .env_remove("CSXX_GC_STATS")
        .output()
        .unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    assert_eq!(result.stdout, b"OK\n");
}

#[test]
fn postgres_handles_and_lease_owners_cannot_cross_worker_heaps() {
    let dir = tempfile::tempdir().unwrap();
    for (body, code) in [
        ("var h = db.handle;", "CSXX2017"),
        ("var h = new PostgresHandle();", "CSXX2008"),
        ("db.Query(123);", "CSXX2003"),
        ("await db.OpenAsync(\"timeout\");", "CSXX2003"),
        ("await db.QueryAsync(\"SELECT 1\", new int[1]);", "CSXX2003"),
        (
            "var job = Task.Run(async () => { await db.OpenAsync(); });",
            "CSXX2027",
        ),
        ("db.Execute(\"DELETE FROM t\", new int[1]);", "CSXX2003"),
        ("db.IsOpen = true;", "CSXX2017"),
        (
            "var job = Task.Run(() => db.ExecuteScalar(\"SELECT 1\"));",
            "CSXX2027",
        ),
        (
            "static class Job { public static async Task Run(PostgresConnection owner) {} }",
            "CSXX2024",
        ),
        (
            "static class Job { public static async Task Run(PostgresTransaction scope) {} }",
            "CSXX2024",
        ),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!(
                "using System.Data.Postgres; using System.Threading.Tasks;\nvar db = new PostgresConnection(\"\"); {body}"
            ),
        )
        .unwrap();
        let check = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(
            !check.status.success() && String::from_utf8_lossy(&check.stderr).contains(code),
            "{body}: {check:?}"
        );
    }
}
