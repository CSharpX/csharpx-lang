//! Exercise the optional native SQLite bridge through generated programs.
use std::{env::consts::EXE_SUFFIX, fs, path::Path, process::Command};

fn profiles(source: &str, verify: impl Fn(&Path)) {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("Store.csxx"), source).unwrap();
    for (profile, flag) in [("Debug", None), ("Release", Some("--release"))] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["build", "Store.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        verify(&root.path().join(format!("bin/{profile}/Store{EXE_SUFFIX}")));
    }
}

fn run(binary: &Path, dir: &Path, workers: &str, args: &[&str], expected: &str) {
    let result = Command::new(binary)
        .current_dir(dir)
        .args(args)
        .env("CSXX_WORKERS", workers)
        .env("CSXX_GC_STRESS", "1")
        .env_remove("CSXX_GC_STATS")
        .output()
        .unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{binary:?} CSXX_WORKERS={workers} CSXX_GC_STRESS=1: {result:?}"
    );
    assert_eq!(
        result.stdout,
        expected.as_bytes(),
        "{binary:?} CSXX_WORKERS={workers} CSXX_GC_STRESS=1"
    );
}

#[test]
fn a_file_survives_process_exit_and_parameters_remain_data() {
    profiles(include_str!("../examples/Sqlite/Program.csxx"), |binary| {
        let root = tempfile::tempdir().unwrap();
        let db = "visits ★.db";
        let name = "O'Connor'); DROP TABLE visits; --";
        for n in 1..=2 {
            run(
                binary,
                root.path(),
                "1",
                &[db, name],
                &format!("{name} = {n}\n"),
            );
        }
        run(binary, root.path(), "1", &[db], "sample = 1\n");
        let bytes = fs::read(root.path().join(db)).unwrap();
        assert!(bytes.starts_with(b"SQLite format 3\0"));
    });
}

#[test]
fn cached_templates_release_values_locks_and_stale_shapes() {
    profiles(
        r#"using System;
using System.Data.Sqlite;

using var db = new SqliteConnection("store.db");
if (db.CacheStatements) return 1;
db.CacheStatements = true;
db.BusyTimeoutMilliseconds = 0;
db.Open();
db.Execute("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT UNIQUE)");
string insert = "INSERT INTO t(v) VALUES (?)";
string lookup = "SELECT * FROM t WHERE id = ?";
for (int i = 0; i < 30; i++)
{
    if (db.Execute(insert, [$"value {i}"]) != 1 || db.LastInsertRowId != i + 1) return 2;
    if (db.Query(lookup, [$"{i+1}"])[0, 1] != $"value {i}") return 3;
}
try { db.Execute(insert, ["value 1"]); return 4; }
catch (SqliteException e) { if (e.SqliteErrorCode != 19) return 5; }
if (db.Execute(insert, [null]) != 1 || db.Query(lookup, ["31"])[0, 1] != null) return 6;
if (db.ExecuteScalar(lookup, ["2"]) != "2") return 7;
try { db.Execute(lookup, ["2"]); return 8; } catch (SqliteException e) {}
if (db.Query(lookup, ["3"])[0, 1] != "value 2") return 9;
try { db.Query(lookup, []); return 10; } catch (SqliteException e) {}
try { db.Query(lookup + "; DELETE FROM t", ["2"]); return 11; } catch (SqliteException e) {}
if (db.Query(lookup, ["1"]).GetLength(1) != 2) return 12;

using var other = new SqliteConnection("store.db");
other.BusyTimeoutMilliseconds = 0;
other.Open();
// A first-row read must have released its cursor before a schema change.
if (db.ExecuteScalar("SELECT v FROM t WHERE id >= ?", ["1"]) != "value 0") return 13;
other.Execute("ALTER TABLE t ADD COLUMN extra TEXT DEFAULT 'added'");
var expanded = db.Query(lookup, ["1"]);
if (expanded.GetLength(1) != 3 || expanded[0, 2] != "added") return 14;
db.Execute("BEGIN IMMEDIATE");
db.Execute("COMMIT");
other.Execute("BEGIN IMMEDIATE");
try { db.Execute("BEGIN IMMEDIATE"); return 15; }
catch (SqliteException e) { if (e.SqliteErrorCode != 5) return 16; }
other.Execute("ROLLBACK");
db.Execute("BEGIN IMMEDIATE");
db.Execute(insert, ["pending"]);
db.Close();
db.Open();
if (db.ExecuteScalar("SELECT COUNT(*) FROM t") != "31") return 17;
for (int round = 0; round < 2; round++)
{
    for (int i = 0; i < 24; i++)
    {
        if (db.ExecuteScalar($"SELECT ? || '{i}'", ["A"]) != $"A{i}") return 18;
    }
}
db.CacheStatements = false;
if (db.ExecuteScalar(lookup, ["7"]) != "7") return 19;
db.CacheStatements = true;
if (db.ExecuteScalar(lookup, ["8"]) != "8") return 20;
Console.Write("cache OK");
return 0;"#,
        |binary| {
            let root = tempfile::tempdir().unwrap();
            run(binary, root.path(), "1", &[], "cache OK");
        },
    );
}

#[test]
fn concurrent_private_connections_survive_suspension_and_roll_back_on_throw() {
    profiles(include_str!("native/sqlite.csxx"), |binary| {
        for workers in ["1", "4"] {
            let root = tempfile::tempdir().unwrap();
            run(binary, root.path(), workers, &[], "sqlite OK\n");
        }
    });
}

#[test]
fn values_limits_and_failures_leave_the_connection_usable() {
    profiles(
        r#"using System;
using System.Data.Sqlite;

try { new SqliteConnection(null); return 1; } catch (ArgumentNullException e) {}
try { new SqliteConnection(""); return 2; } catch (ArgumentException e) {}
try { new SqliteConnection("bad\0name").Open(); return 3; }
catch (SqliteException e) { if (e.SqliteErrorCode != 14) return 4; }
using var db = new SqliteConnection(":memory:");
if (db.IsOpen) return 5;
try { db.Query("SELECT 1"); return 6; } catch (InvalidOperationException e) {}
db.BusyTimeoutMilliseconds = -1;
try { db.Open(); return 7; } catch (ArgumentOutOfRangeException e) {}
db.BusyTimeoutMilliseconds = 0;
db.Open();
try { db.Open(); return 8; } catch (InvalidOperationException e) {}
db.Execute("CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT, b TEXT)");
string text = "quotes ' ? \0 🚀";
if (db.Execute("INSERT INTO t VALUES (?, ?, ?); ", ["5000000000", text, null]) != 1) return 9;
if (db.LastInsertRowId != 5000000000L) return 10;
if (db.Execute("CREATE TABLE another(id INTEGER PRIMARY KEY)") != 0) return 11;
if (db.Execute("UPDATE t SET a = ? WHERE 0", ["unused"]) != 0) return 12;
var rows = db.Query("SELECT id, a, b FROM t WHERE id = ?", ["5000000000"]);
if (rows.GetLength(0) != 1 || rows.GetLength(1) != 3) return 13;
if (rows[0, 0] != "5000000000" || rows[0, 1] != text || rows[0, 2] != null) return 14;
var none = db.Query("SELECT id, a FROM t WHERE 0");
if (none.GetLength(0) != 0 || none.GetLength(1) != 2) return 15;
if (db.ExecuteScalar("SELECT a FROM t WHERE 0") != null) return 16;
if (db.ExecuteScalar("SELECT NULL") != null || db.ExecuteScalar("SELECT ''") != "") return 17;
if (db.ExecuteScalar("SELECT 42, 0 UNION ALL SELECT 1, 2") != "42") return 18;

try { db.Execute("DELETE FROM t; DELETE FROM t"); return 19; } catch (SqliteException e) {}
try { db.Execute("DELETE FROM t\0 WHERE 0"); return 20; } catch (SqliteException e) {}
try { db.Execute("DELETE FROM t WHERE id=?"); return 21; }
catch (SqliteException e) { if (e.SqliteErrorCode != 25) return 22; }
try { db.Execute("DELETE FROM t", ["extra"]); return 23; } catch (SqliteException e) {}
try { db.Execute("DELETE FROM t WHERE id=@id", ["5000000000"]); return 24; } catch (SqliteException e) {}
try { db.Execute("DELETE FROM t WHERE id=?1", ["5000000000"]); return 25; } catch (SqliteException e) {}
try { db.Query("DELETE FROM t"); return 26; } catch (SqliteException e) {}
try { db.Execute("SELECT 42"); return 27; } catch (SqliteException e) {}
try { db.Query("SELECT ?"); return 28; } catch (SqliteException e) {}
try { db.Execute(null); return 29; } catch (ArgumentNullException e) {}
try { db.Execute("DELETE FROM t", null); return 30; } catch (ArgumentNullException e) {}
try { db.ExecuteScalar("SELECT X'41'"); return 31; } catch (SqliteException e) {}
try { db.ExecuteScalar("SELECT CAST(X'FF' AS TEXT)"); return 32; } catch (SqliteException e) {}
try { db.Query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<65537) SELECT NULL FROM n"); return 33; }
catch (SqliteException e) { if (e.SqliteErrorCode != 18) return 34; }
try { db.Execute("not valid SQL"); return 35; }
catch (SqliteException e) { if (e.Message.Length == 0) return 36; }
try { db.Query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1025) SELECT hex(zeroblob(4096)) FROM n"); return 41; }
catch (SqliteException e) { if (e.SqliteErrorCode != 18) return 42; }
if (db.ExecuteScalar("SELECT a FROM t") != text) return 37;
db.Close();
if (db.IsOpen || db.LastInsertRowId != 0 || rows[0, 1] != text) return 38;
db.Open();
if (db.ExecuteScalar("SELECT 1") != "1") return 39;
db.Dispose();
db.Close();
try { db.Open(); return 40; } catch (ObjectDisposedException e) {}
Console.WriteLine("values OK");
return 0;"#,
        |binary| {
            let root = tempfile::tempdir().unwrap();
            run(binary, root.path(), "1", &[], "values OK\n");
        },
    );
}

#[test]
fn connections_are_not_shared_between_active_workers() {
    let root = tempfile::tempdir().unwrap();
    for (body, code) in [
        (
            "var v = Task.Run(() => db.ExecuteScalar(\"SELECT 1\"));",
            "CSXX2027",
        ),
        (
            "static class Work { public static async Task Run(SqliteConnection connection) {} }",
            "CSXX2024",
        ),
        ("db.Query(42);", "CSXX2003"),
        ("db.Execute(\"DELETE FROM t\", new int[0]);", "CSXX2003"),
        ("db.LastInsertRowId = 42;", "CSXX2017"),
        ("var h = db.handle;", "CSXX2017"),
        ("var h = new SqliteHandle();", "CSXX2008"),
    ] {
        fs::write(
            root.path().join("Bad.csxx"),
            format!(
                "using System.Data.Sqlite; using System.Threading.Tasks;\nvar db = new SqliteConnection(\":memory:\"); {body}"
            ),
        )
        .unwrap();
        let check = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(
            !check.status.success() && String::from_utf8_lossy(&check.stderr).contains(code),
            "{body}: {check:?}"
        );
    }
}
