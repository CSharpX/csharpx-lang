//! Integration tests for transitive packages, central JSON registry, diamond
//! SemVer resolution, and `csxx.lock` deterministic lockfiles.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, args: &[&str], success: bool) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir)
        .env_remove("CSXX_REGISTRY")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), success, "{args:?}: {out:?}");
    out
}

fn sha256_file(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}

#[test]
fn transitive_registry_resolution_lockfile_and_locked_restore() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let reg_dir = dir.join("registry");
    let pkg_dir = reg_dir.join("packages");
    fs::create_dir_all(&pkg_dir)?;
    let index_path = reg_dir.join("index.json");

    // 1. Pack CorePkg 1.0.0 and 1.2.0 (plus a 1.3.0-beta.1 prerelease).
    run(dir, &["new", "--lib", "CorePkg"], true);
    fs::write(
        dir.join("CorePkg/Library.csxx"),
        r#"namespace CorePkg;

public readonly record struct Metric(string Label, int Value);

public static class CoreMath
{
    public static int Scale(Metric m) => m.Value * 2;
    public static string VersionTag() => "1.0.0";
}
"#,
    )?;
    run(
        dir,
        &[
            "pack",
            "CorePkg",
            "--version",
            "1.0.0",
            "--output",
            "registry/packages",
        ],
        true,
    );
    let core_100 = pkg_dir.join("CorePkg.1.0.0.csxxpkg");
    let core_100_sha = sha256_file(&core_100);

    // Publish initial registry with CorePkg 1.0.0 so ServicePkg can depend on CorePkg ^1.0.0.
    fs::write(
        &index_path,
        serde_json::to_vec_pretty(&json!({
            "format": 1,
            "packages": {
                "CorePkg": [
                    {
                        "version": "1.0.0",
                        "source": "packages/CorePkg.1.0.0.csxxpkg",
                        "sha256": core_100_sha,
                        "dependencies": []
                    }
                ]
            }
        }))?,
    )?;

    // Pack dependent library ServicePkg 1.0.0 depending on CorePkg ^1.0.0.
    run(dir, &["new", "--lib", "ServicePkg"], true);
    run(
        dir,
        &[
            "add",
            "CorePkg",
            "--version",
            "^1.0.0",
            "--registry",
            "registry/index.json",
            "--project",
            "ServicePkg",
        ],
        true,
    );
    fs::write(
        dir.join("ServicePkg/Library.csxx"),
        r#"namespace ServicePkg;

using CorePkg;

public static class ServiceApi
{
    public static Metric Compute(string label, int raw) =>
        new Metric(label, CoreMath.Scale(new Metric(label, raw)));
}
"#,
    )?;
    run(
        dir,
        &[
            "pack",
            "ServicePkg",
            "--version",
            "1.0.0",
            "--output",
            "registry/packages",
        ],
        true,
    );
    let svc_100 = pkg_dir.join("ServicePkg.1.0.0.csxxpkg");
    let svc_100_sha = sha256_file(&svc_100);

    // Verify ServicePkg.1.0.0.csxxpkg recorded its transitive dependency metadata.
    let svc_archive: Value = serde_json::from_slice(&fs::read(&svc_100)?)?;
    assert_eq!(svc_archive["dependencies"][0]["name"], "CorePkg");
    assert_eq!(svc_archive["dependencies"][0]["version"], "^1.0.0");

    // Pack CorePkg 1.2.0 (new multiplier + 1.2.0 tag) and 1.3.0-beta.1.
    fs::write(
        dir.join("CorePkg/Library.csxx"),
        r#"namespace CorePkg;

public readonly record struct Metric(string Label, int Value);

public static class CoreMath
{
    public static int Scale(Metric m) => m.Value * 3;
    public static string VersionTag() => "1.2.0";
}
"#,
    )?;
    run(
        dir,
        &[
            "pack",
            "CorePkg",
            "--version",
            "1.2.0",
            "--output",
            "registry/packages",
        ],
        true,
    );
    run(
        dir,
        &[
            "pack",
            "CorePkg",
            "--version",
            "1.3.0-beta.1",
            "--output",
            "registry/packages",
        ],
        true,
    );
    let core_120_sha = sha256_file(&pkg_dir.join("CorePkg.1.2.0.csxxpkg"));
    let core_beta_sha = sha256_file(&pkg_dir.join("CorePkg.1.3.0-beta.1.csxxpkg"));

    // Publish full index.json with CorePkg 1.0.0, 1.2.0, 1.3.0-beta.1 and ServicePkg 1.0.0.
    fs::write(
        &index_path,
        serde_json::to_vec_pretty(&json!({
            "format": 1,
            "packages": {
                "CorePkg": [
                    {
                        "version": "1.0.0",
                        "source": "packages/CorePkg.1.0.0.csxxpkg",
                        "sha256": core_100_sha,
                        "dependencies": []
                    },
                    {
                        "version": "1.2.0",
                        "source": "packages/CorePkg.1.2.0.csxxpkg",
                        "sha256": core_120_sha,
                        "dependencies": []
                    },
                    {
                        "version": "1.3.0-beta.1",
                        "source": "packages/CorePkg.1.3.0-beta.1.csxxpkg",
                        "sha256": core_beta_sha,
                        "dependencies": []
                    }
                ],
                "ServicePkg": [
                    {
                        "version": "1.0.0",
                        "source": "packages/ServicePkg.1.0.0.csxxpkg",
                        "sha256": svc_100_sha,
                        "dependencies": [
                            { "name": "CorePkg", "version": "^1.0.0" }
                        ]
                    }
                ]
            }
        }))?,
    )?;

    // 2. Add ServicePkg ^1.0.0 from registry -> resolves ServicePkg 1.0.0 + CorePkg 1.2.0!
    run(dir, &["new", "App"], true);
    run(
        dir,
        &[
            "add",
            "ServicePkg",
            "--version",
            "^1.0.0",
            "--registry",
            "registry/index.json",
            "--project",
            "App",
        ],
        true,
    );

    let lock_path = dir.join("App/csxx.lock");
    let lock_bytes = fs::read(&lock_path)?;
    let lock_json: Value = serde_json::from_slice(&lock_bytes)?;
    assert_eq!(lock_json["format"], 1);
    let locked_pkgs = lock_json["packages"].as_array().unwrap();
    assert_eq!(locked_pkgs.len(), 2);
    assert_eq!(locked_pkgs[0]["name"], "CorePkg");
    assert_eq!(locked_pkgs[0]["version"], "1.2.0");
    assert_eq!(locked_pkgs[0]["sha256"], core_120_sha);
    assert_eq!(locked_pkgs[1]["name"], "ServicePkg");
    assert_eq!(locked_pkgs[1]["version"], "1.0.0");
    assert_eq!(locked_pkgs[1]["dependencies"], json!(["CorePkg@1.2.0"]));

    fs::write(
        dir.join("App/Program.csxx"),
        r#"using System;
using CorePkg;
using ServicePkg;

Metric m = ServiceApi.Compute("req", 14);
Console.WriteLine(m.Label + "=" + m.Value + "@" + CoreMath.VersionTag());
"#,
    )?;
    assert_eq!(run(dir, &["run", "App"], true).stdout, b"req=42@1.2.0\n");

    // 4. Fresh clone restore --locked (after deleting obj/), plus tampering & drift checks.
    fs::remove_dir_all(dir.join("App/obj"))?;
    let offline_err = run(dir, &["check", "App"], false);
    assert!(String::from_utf8_lossy(&offline_err.stderr).contains("csxx restore"));

    run(dir, &["restore", "App", "--locked"], true);
    assert_eq!(fs::read(&lock_path)?, lock_bytes);
    assert_eq!(run(dir, &["run", "App"], true).stdout, b"req=42@1.2.0\n");

    // Also test a separate cloned directory without obj/, passing --registry.
    let clone_dir = dir.join("clones/fresh/App");
    fs::create_dir_all(&clone_dir)?;
    fs::copy(dir.join("App/App.csxxproj"), clone_dir.join("App.csxxproj"))?;
    fs::copy(dir.join("App/Program.csxx"), clone_dir.join("Program.csxx"))?;
    fs::copy(&lock_path, clone_dir.join("csxx.lock"))?;
    run(
        dir,
        &[
            "restore",
            "clones/fresh/App",
            "--locked",
            "--registry",
            "registry",
        ],
        true,
    );
    assert_eq!(
        run(dir, &["run", "clones/fresh/App"], true).stdout,
        b"req=42@1.2.0\n"
    );

    // Missing csxx.lock fails --locked.
    let backup_lock = dir.join("csxx.lock.bak");
    fs::rename(&lock_path, &backup_lock)?;
    let missing_lock = run(dir, &["restore", "App", "--locked"], false);
    assert!(String::from_utf8_lossy(&missing_lock.stderr).contains("missing csxx.lock"));
    fs::copy(&backup_lock, &lock_path)?;

    // Tampered SHA-256 in csxx.lock fails --locked.
    let bad_sha = if let Some(rest) = core_120_sha.strip_prefix('a') {
        format!("b{rest}")
    } else {
        format!("a{}", &core_120_sha[1..])
    };
    let tampered_lock = String::from_utf8(lock_bytes.clone())
        .unwrap()
        .replace(&core_120_sha, &bad_sha);
    fs::write(&lock_path, tampered_lock)?;
    fs::remove_dir_all(dir.join("App/obj"))?;
    let sha_fail = run(dir, &["restore", "App", "--locked"], false);
    assert!(String::from_utf8_lossy(&sha_fail.stderr).contains("SHA-256 mismatch"));
    fs::copy(&backup_lock, &lock_path)?;

    // Tampered .csxxpkg archive on disk fails --locked after clearing obj/.
    let core_120_path = pkg_dir.join("CorePkg.1.2.0.csxxpkg");
    let orig_core_120 = fs::read(&core_120_path)?;
    fs::write(&core_120_path, b"corrupted archive bytes")?;
    let pkg_tamper = run(dir, &["restore", "App", "--locked"], false);
    assert!(String::from_utf8_lossy(&pkg_tamper.stderr).contains("SHA-256 mismatch"));
    fs::write(&core_120_path, &orig_core_120)?;
    run(dir, &["restore", "App", "--locked"], true);

    // Out-of-sync .csxxproj (incompatible version requirement, added package, removed package).
    let manifest_path = dir.join("App/App.csxxproj");
    let orig_manifest = fs::read_to_string(&manifest_path)?;

    fs::write(
        &manifest_path,
        orig_manifest.replace("Version=\"^1.0.0\"", "Version=\"^2.0.0\""),
    )?;
    let drift_ver = run(dir, &["restore", "App", "--locked"], false);
    assert!(String::from_utf8_lossy(&drift_ver.stderr).contains("out of sync"));
    assert!(!run(dir, &["check", "App"], false).status.success());

    fs::write(
        &manifest_path,
        orig_manifest.replace(
            "</ItemGroup>",
            "  <PackageReference Include=\"ExtraPkg\" Version=\"^1.0.0\" />\n  </ItemGroup>",
        ),
    )?;
    let drift_added = run(dir, &["restore", "App", "--locked"], false);
    assert!(String::from_utf8_lossy(&drift_added.stderr).contains("out of sync"));

    fs::write(
        &manifest_path,
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
    <AssemblyName>App</AssemblyName>
  </PropertyGroup>
</Project>
"#,
    )?;
    let drift_removed = run(dir, &["restore", "App", "--locked"], false);
    assert!(String::from_utf8_lossy(&drift_removed.stderr).contains("out of sync"));

    fs::write(&manifest_path, orig_manifest)?;
    run(dir, &["restore", "App", "--locked"], true);
    Ok(())
}

#[test]
fn diamond_dependency_unification_conflicts_and_cycles() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let reg_dir = dir.join("registry");
    let pkg_dir = reg_dir.join("packages");
    fs::create_dir_all(&pkg_dir)?;
    let index_path = reg_dir.join("index.json");

    // Create PkgD 1.0.0, 1.2.0, and 2.0.0 defining SharedToken.
    run(dir, &["new", "--lib", "PkgD"], true);
    for ver in ["1.0.0", "1.2.0", "2.0.0"] {
        fs::write(
            dir.join("PkgD/Library.csxx"),
            format!(
                r#"namespace PkgD;

public readonly record struct SharedToken(string Value);

public static class TokenVersion
{{
    public static string Current() => "{ver}";
}}
"#
            ),
        )?;
        run(
            dir,
            &[
                "pack",
                "PkgD",
                "--version",
                ver,
                "--output",
                "registry/packages",
            ],
            true,
        );
    }
    let d_100_sha = sha256_file(&pkg_dir.join("PkgD.1.0.0.csxxpkg"));
    let d_120_sha = sha256_file(&pkg_dir.join("PkgD.1.2.0.csxxpkg"));
    let d_200_sha = sha256_file(&pkg_dir.join("PkgD.2.0.0.csxxpkg"));

    // Write base index with PkgD versions.
    fs::write(
        &index_path,
        serde_json::to_vec_pretty(&json!({
            "format": 1,
            "packages": {
                "PkgD": [
                    { "version": "1.0.0", "source": "packages/PkgD.1.0.0.csxxpkg", "sha256": d_100_sha, "dependencies": [] },
                    { "version": "1.2.0", "source": "packages/PkgD.1.2.0.csxxpkg", "sha256": d_120_sha, "dependencies": [] },
                    { "version": "2.0.0", "source": "packages/PkgD.2.0.0.csxxpkg", "sha256": d_200_sha, "dependencies": [] }
                ]
            }
        }))?,
    )?;

    // Pack PkgB 1.0.0 -> PkgD ^1.0.0
    run(dir, &["new", "--lib", "PkgB"], true);
    run(
        dir,
        &[
            "add",
            "PkgD",
            "--version",
            "^1.0.0",
            "--registry",
            "registry",
            "--project",
            "PkgB",
        ],
        true,
    );
    fs::write(
        dir.join("PkgB/Library.csxx"),
        r#"namespace PkgB;

using PkgD;

public static class BranchB
{
    public static SharedToken Create() => new SharedToken("B@" + TokenVersion.Current());
}
"#,
    )?;
    run(
        dir,
        &[
            "pack",
            "PkgB",
            "--version",
            "1.0.0",
            "--output",
            "registry/packages",
        ],
        true,
    );
    let b_100_sha = sha256_file(&pkg_dir.join("PkgB.1.0.0.csxxpkg"));

    // Pack PkgC 1.0.0 -> PkgD >=1.1.0, <2.0.0 (exercises XML escaping of >= and < in .csxxproj!)
    run(dir, &["new", "--lib", "PkgC"], true);
    run(
        dir,
        &[
            "add",
            "PkgD",
            "--version",
            ">=1.1.0, <2.0.0",
            "--registry",
            "registry",
            "--project",
            "PkgC",
        ],
        true,
    );
    fs::write(
        dir.join("PkgC/Library.csxx"),
        r#"namespace PkgC;

using PkgD;

public static class BranchC
{
    public static string Combine(SharedToken token) =>
        token.Value + "+C@" + TokenVersion.Current();
}
"#,
    )?;
    run(
        dir,
        &[
            "pack",
            "PkgC",
            "--version",
            "1.0.0",
            "--output",
            "registry/packages",
        ],
        true,
    );
    let c_100_sha = sha256_file(&pkg_dir.join("PkgC.1.0.0.csxxpkg"));

    // Pack PkgC2 1.0.0 -> PkgD ^2.0.0 (incompatible with PkgB's ^1.0.0)
    run(dir, &["new", "--lib", "PkgC2"], true);
    run(
        dir,
        &[
            "add",
            "PkgD",
            "--version",
            "^2.0.0",
            "--registry",
            "registry",
            "--project",
            "PkgC2",
        ],
        true,
    );
    fs::write(
        dir.join("PkgC2/Library.csxx"),
        r#"namespace PkgC2;

using PkgD;

public static class BranchC2
{
    public static string Ver() => TokenVersion.Current();
}
"#,
    )?;
    run(
        dir,
        &[
            "pack",
            "PkgC2",
            "--version",
            "1.0.0",
            "--output",
            "registry/packages",
        ],
        true,
    );
    let c2_100_sha = sha256_file(&pkg_dir.join("PkgC2.1.0.0.csxxpkg"));

    // Publish complete registry index (including cyclic packages CycleX <-> CycleY).
    fs::write(
        &index_path,
        serde_json::to_vec_pretty(&json!({
            "format": 1,
            "packages": {
                "PkgB": [{
                    "version": "1.0.0",
                    "source": "packages/PkgB.1.0.0.csxxpkg",
                    "sha256": b_100_sha,
                    "dependencies": [{ "name": "PkgD", "version": "^1.0.0" }]
                }],
                "PkgC": [{
                    "version": "1.0.0",
                    "source": "packages/PkgC.1.0.0.csxxpkg",
                    "sha256": c_100_sha,
                    "dependencies": [{ "name": "PkgD", "version": ">=1.1.0, <2.0.0" }]
                }],
                "PkgC2": [{
                    "version": "1.0.0",
                    "source": "packages/PkgC2.1.0.0.csxxpkg",
                    "sha256": c2_100_sha,
                    "dependencies": [{ "name": "PkgD", "version": "^2.0.0" }]
                }],
                "PkgD": [
                    { "version": "1.0.0", "source": "packages/PkgD.1.0.0.csxxpkg", "sha256": d_100_sha, "dependencies": [] },
                    { "version": "1.2.0", "source": "packages/PkgD.1.2.0.csxxpkg", "sha256": d_120_sha, "dependencies": [] },
                    { "version": "2.0.0", "source": "packages/PkgD.2.0.0.csxxpkg", "sha256": d_200_sha, "dependencies": [] }
                ],
                "CycleX": [{
                    "version": "1.0.0",
                    "source": "packages/PkgD.1.0.0.csxxpkg",
                    "sha256": d_100_sha,
                    "dependencies": [{ "name": "CycleY", "version": "^1.0.0" }]
                }],
                "CycleY": [{
                    "version": "1.0.0",
                    "source": "packages/PkgD.1.0.0.csxxpkg",
                    "sha256": d_100_sha,
                    "dependencies": [{ "name": "CycleX", "version": "^1.0.0" }]
                }]
            }
        }))?,
    )?;

    // 3a. Diamond resolution: AppA -> PkgB & PkgC => single unified PkgD 1.2.0 without duplicate types!
    // Also exercise <PackageRegistry> in .csxxproj.
    run(dir, &["new", "AppA"], true);
    let app_a_proj = dir.join("AppA/AppA.csxxproj");
    let xml = fs::read_to_string(&app_a_proj)?.replace(
        "</PropertyGroup>",
        "    <PackageRegistry>../registry</PackageRegistry>\n  </PropertyGroup>",
    );
    fs::write(&app_a_proj, xml)?;

    run(
        dir,
        &["add", "PkgB", "--version", "^1.0.0", "--project", "AppA"],
        true,
    );
    run(
        dir,
        &["add", "PkgC", "--version", "^1.0.0", "--project", "AppA"],
        true,
    );

    let lock: Value = serde_json::from_slice(&fs::read(dir.join("AppA/csxx.lock"))?)?;
    let names_vers: Vec<(String, String)> = lock["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap().to_owned(),
                p["version"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        names_vers,
        vec![
            ("PkgB".into(), "1.0.0".into()),
            ("PkgC".into(), "1.0.0".into()),
            ("PkgD".into(), "1.2.0".into()),
        ]
    );

    fs::write(
        dir.join("AppA/Program.csxx"),
        r#"using System;
using PkgB;
using PkgC;

Console.WriteLine(BranchC.Combine(BranchB.Create()));
"#,
    )?;
    assert_eq!(
        run(dir, &["run", "AppA"], true).stdout,
        b"B@1.2.0+C@1.2.0\n"
    );

    // 3b. Incompatible version conflict rejection: PkgB (PkgD ^1.0.0) vs PkgC2 (PkgD ^2.0.0).
    run(dir, &["new", "ConflictApp"], true);
    run(
        dir,
        &[
            "add",
            "PkgB",
            "--version",
            "^1.0.0",
            "--registry",
            "registry",
            "--project",
            "ConflictApp",
        ],
        true,
    );
    let before_proj = fs::read_to_string(dir.join("ConflictApp/ConflictApp.csxxproj"))?;
    let before_lock = fs::read_to_string(dir.join("ConflictApp/csxx.lock"))?;
    let conflict = run(
        dir,
        &[
            "add",
            "PkgC2",
            "--version",
            "^1.0.0",
            "--registry",
            "registry",
            "--project",
            "ConflictApp",
        ],
        false,
    );
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("version conflict") && stderr.contains("PkgD"),
        "{stderr}"
    );
    // Manifest and lockfile remain uncorrupted on failed add.
    assert_eq!(
        fs::read_to_string(dir.join("ConflictApp/ConflictApp.csxxproj"))?,
        before_proj
    );
    assert_eq!(
        fs::read_to_string(dir.join("ConflictApp/csxx.lock"))?,
        before_lock
    );

    // 3c. Dependency cycle rejection.
    let cycle = run(
        dir,
        &[
            "add",
            "CycleX",
            "--registry",
            "registry",
            "--project",
            "ConflictApp",
        ],
        false,
    );
    let cycle_err = String::from_utf8_lossy(&cycle.stderr);
    assert!(
        cycle_err.contains("cyclic package dependency"),
        "{cycle_err}"
    );
    Ok(())
}

#[test]
fn env_registry_default_highest_stable_and_direct_archive_transitives() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();

    // Direct .csxxpkg transitive dependency chain without a central registry:
    // DirectApp -> UpperLib.1.0.0.csxxpkg -> BaseLib.1.0.0.csxxpkg
    run(dir, &["new", "--lib", "BaseLib"], true);
    fs::write(
        dir.join("BaseLib/Library.csxx"),
        "namespace BaseLib; public static class BaseNum { public static int Ten() => 10; }\n",
    )?;
    run(
        dir,
        &["pack", "BaseLib", "--version", "1.0.0", "--output", "dist"],
        true,
    );

    run(dir, &["new", "--lib", "UpperLib"], true);
    run(
        dir,
        &["add", "dist/BaseLib.1.0.0.csxxpkg", "--project", "UpperLib"],
        true,
    );
    fs::write(
        dir.join("UpperLib/Library.csxx"),
        "namespace UpperLib; using BaseLib; public static class UpperNum { public static int Twenty() => BaseNum.Ten() * 2; }\n",
    )?;
    run(
        dir,
        &["pack", "UpperLib", "--version", "1.0.0", "--output", "dist"],
        true,
    );

    run(dir, &["new", "DirectApp"], true);
    run(
        dir,
        &[
            "add",
            "dist/UpperLib.1.0.0.csxxpkg",
            "--project",
            "DirectApp",
        ],
        true,
    );
    fs::write(
        dir.join("DirectApp/Program.csxx"),
        "using System; using BaseLib; using UpperLib; Console.WriteLine(BaseNum.Ten() + UpperNum.Twenty());\n",
    )?;
    assert_eq!(run(dir, &["run", "DirectApp"], true).stdout, b"30\n");

    // CSXX_REGISTRY env discovery + omitting --version selects highest non-prerelease version.
    let reg_dir = dir.join("env_reg");
    fs::create_dir_all(&reg_dir)?;
    run(
        dir,
        &[
            "pack",
            "BaseLib",
            "--version",
            "2.0.0-rc.1",
            "--output",
            "dist",
        ],
        true,
    );
    let b100_sha = sha256_file(&dir.join("dist/BaseLib.1.0.0.csxxpkg"));
    let brc_sha = sha256_file(&dir.join("dist/BaseLib.2.0.0-rc.1.csxxpkg"));
    fs::write(
        reg_dir.join("index.json"),
        serde_json::to_vec_pretty(&json!({
            "format": 1,
            "packages": {
                "BaseLib": [
                    {
                        "version": "1.0.0",
                        "source": "../dist/BaseLib.1.0.0.csxxpkg",
                        "sha256": b100_sha,
                        "dependencies": []
                    },
                    {
                        "version": "2.0.0-rc.1",
                        "source": "../dist/BaseLib.2.0.0-rc.1.csxxpkg",
                        "sha256": brc_sha,
                        "dependencies": []
                    }
                ]
            }
        }))?,
    )?;

    run(dir, &["new", "EnvApp"], true);
    let add_out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir)
        .env("CSXX_REGISTRY", "env_reg")
        .args(["add", "BaseLib", "--project", "EnvApp"])
        .output()
        .unwrap();
    assert!(add_out.status.success(), "{add_out:?}");

    let env_lock: Value = serde_json::from_slice(&fs::read(dir.join("EnvApp/csxx.lock"))?)?;
    assert_eq!(env_lock["packages"][0]["version"], "1.0.0");
    Ok(())
}
