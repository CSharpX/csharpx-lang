"""Synthetic, offline tests for release checks. Never persist test observations or signing keys."""

import argparse
from io import StringIO
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZIP_DEFLATED, ZipFile

import check_release
import first_use
import measure_release
import rc_metadata
import replay_rc
import verify_ci
from package_managers import TARGETS, sdk_name, version, wheel_name
from package_pypi import EPOCH_TAR_TIME, build_sdist, check_wheel
from package_sdk import GPU_GUIDES, sdk_document, sdk_flags
from qualify_sdk import checkout
from release_evidence import DAY, MIB, SOAK, orders, tasks, validate_native, validate_recipe
from sdk_artifacts import ROOT, digest, extract, verify_architecture, write_json
from verify_publisher import MANIFEST, SIGNATURE, assets, checksums, verify
from verify_upgrade import cache_step, subset


class Publisher(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        root = Path(cls.temp.name)
        cls.private, cls.public = root / "fixture.key", root / "fixture.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048",
                        "-out", cls.private], check=True, timeout=60, stderr=subprocess.PIPE)
        subprocess.run(["openssl", "pkey", "-in", cls.private, "-pubout", "-out", cls.public],
                       check=True, timeout=30)
        cls.pin = digest(cls.public)

    def setUp(self):
        tmp = TemporaryDirectory(dir=self.temp.name)
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        entries = []
        for name in sorted(assets(version())):
            path = self.folder / name
            path.write_bytes(b"fixture:" + name.encode())
            entries.append(f"{digest(path)}  {name}\n")
        self.sums = self.folder / MANIFEST
        self.sums.write_bytes("".join(entries).encode())
        subprocess.run(["openssl", "dgst", "-sha256", "-sign", self.private, "-out",
                        self.folder / SIGNATURE, self.sums], check=True, timeout=30)

    def test_complete_exact_set(self):
        signed = verify(self.folder, self.public, self.pin, version())
        self.assertEqual(len(signed["assets"]), 15)
        self.assertEqual(signed["manifest_sha256"], digest(self.sums))

    def test_different_pin(self):
        with self.assertRaisesRegex(ValueError, "trusted pin"):
            verify(self.folder, self.public, "0" * 64, version())

    def test_changed_bytes_in_signed_manifest(self):
        self.sums.write_bytes(self.sums.read_bytes() + b"\n")
        with self.assertRaisesRegex(ValueError, "signature"):
            verify(self.folder, self.public, self.pin, version())

    def test_changed_download(self):
        (self.folder / "install.sh").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "altered asset"):
            verify(self.folder, self.public, self.pin, version())

    def test_unsigned_extra_file(self):
        (self.folder / "extra.zip").write_bytes(b"unsigned")
        with self.assertRaisesRegex(ValueError, "unsigned file"):
            verify(self.folder, self.public, self.pin, version())

    def test_duplicate_partial_wrong_version_and_traversal(self):
        data = self.sums.read_bytes()
        for bad in (data + data, data.splitlines()[0], data.replace(b"install.sh", b"../install.sh")):
            with self.assertRaises(ValueError):
                checksums(bad, version())
        with self.assertRaises(ValueError):
            checksums(data, "0.0.0-test.1")


class Distribution(unittest.TestCase):
    def test_msvc_rebuild_flags_preserve_caller_options(self):
        custom = "--cfg=profile\x1f-Lnative=C:\\SDK tools"
        env = dict(CARGO_ENCODED_RUSTFLAGS=custom, RUSTFLAGS="--cfg=ignored")
        flags = sdk_flags(env, TARGETS["windows"]).split("\x1f")
        self.assertEqual(flags[:2], custom.split("\x1f"))
        self.assertEqual(flags[-4:], ["-C", "target-feature=+crt-static", "-C", "link-arg=/Brepro"])
        for host in (TARGETS["linux"], TARGETS["mac_arm"], TARGETS["mac_intel"], "x86_64-pc-windows-gnu"):
            flags = sdk_flags({"RUSTFLAGS": "-C opt-level=3"}, host).split("\x1f")
            self.assertEqual(flags[:2], ["-C", "opt-level=3"])
            self.assertNotIn("link-arg=/Brepro", flags)
            self.assertNotIn("target-feature=+crt-static", flags)

    def test_second_windows_build_must_match_all_installed_bytes(self):
        hashes = dict(compiler_sha256="a" * 64, sha256="b" * 64, wheel_sha256="c" * 64)
        install = dict(candidate=hashes)
        files = ["target/release/csxx.exe", "target/sdk/" + sdk_name("windows"),
                 "target/sdk/" + wheel_name("windows", version())]
        rows = [f"{value} *{name}" for name, value in zip(files, hashes.values())]
        with TemporaryDirectory() as folder:
            root = Path(folder)
            receipt = root / "windows-rebuild.sha256"
            with self.assertRaises(FileNotFoundError):
                verify_ci.verify_windows_rebuild(root, install)
            receipt.write_bytes(("\r\n".join(rows) + "\r\n").encode("ascii"))
            verify_ci.verify_windows_rebuild(root, install)
            for key in hashes:
                with self.assertRaises(ValueError):
                    verify_ci.verify_windows_rebuild(root, dict(candidate={**hashes, key: "0" * 64}))
            for bad in (rows[1:], rows + rows[:1], [rows[0].replace("csxx.exe", "other.exe"), *rows[1:]]):
                receipt.write_text("\n".join(bad), encoding="ascii")
                with self.assertRaises(ValueError):
                    verify_ci.verify_windows_rebuild(root, install)

    def test_gpu_guides_keep_their_local_source_links(self):
        guides = sorted((ROOT / "docs").glob("gpu*.md"))
        self.assertCountEqual(GPU_GUIDES, [path.stem for path in guides])
        for path in guides:
            with self.subTest(guide=path.name):
                self.assertEqual(sdk_document(f"docs/{path.name}"), path.read_bytes())

    def test_rehearsal_links_survive_sdk_extraction(self):
        guide = sdk_document("docs/release-rehearsal.md")
        for name in (b"site/README.md#performance-inputs", b".github/workflows/ci.yml",
                     b".github/workflows/rc-rehearsal.yml"):
            self.assertIn(b"](https://github.com/CSharpX/csharpx-lang/blob/main/" + name + b")", guide)
        self.assertIn(b"](stability.md)", guide)
        self.assertIn(b"](quality-results.md)", guide)
        results = sdk_document("docs/quality-results.md")
        self.assertIn(b"](release-rehearsal.md#review-the-rc4-runs)", results)
        self.assertIn(b"](https://github.com/CSharpX/csharpx-lang/blob/main/tools/check_release.py)", results)

    def test_wheel_compression_and_changed_payload(self):
        with TemporaryDirectory() as folder:
            tested, generated, altered = (Path(folder) / name for name in ("a.whl", "b.whl", "c.whl"))
            for path in (tested, generated, altered):
                with ZipFile(path, "w", compression=ZIP_DEFLATED if path == generated else 0) as wheel:
                    wheel.writestr("csharpx/__init__.py", b"changed" if path == altered else b"fixture")
            check_wheel(tested, generated)
            with self.assertRaisesRegex(ValueError, "Unexpected wheel payload"):
                check_wheel(altered, generated)

    def test_fixed_tarball_header(self):
        with TemporaryDirectory() as folder:
            a, b = (build_sdist(Path(folder) / sub) for sub in ("a", "b"))
            self.assertEqual(int.from_bytes(a.read_bytes()[4:8], "little"), EPOCH_TAR_TIME)
            self.assertEqual(digest(a), digest(b))


class UpgradeCache(unittest.TestCase):
    def test_native_trace_and_cross_host_review(self):
        for key, triple in TARGETS.items():
            for mode, status in (("cold", "miss"), ("warm", "hit"), ("uncached", "disabled")):
                with self.subTest(host=key, mode=mode):
                    trace = [dict(stage=s, status=status) for s in ("frontend", "object", "runtime")]
                    trace.append(dict(stage="link", status="disabled" if key == "windows" else status))
                    hits, stages = cache_step(trace, triple, "FrameInspector", mode)
                    self.assertEqual(hits, sorted(s["stage"] for s in trace if s["status"] == "hit"))
                    check_release.validate_cache(triple, "FrameInspector", mode, hits, stages)
                    for bad in (trace[:-1], trace + trace[:1], trace + [dict(stage="parse", status="write_failed")]):
                        with self.assertRaises(ValueError):
                            cache_step(bad, triple, "FrameInspector", mode)
                    if mode != "uncached":
                        other = TARGETS["linux" if key == "windows" else "windows"]
                        with self.assertRaises(ValueError):
                            check_release.validate_cache(other, "FrameInspector", mode, hits, stages)

    def test_no_implicit_fallback_or_inconsistent_hit_list(self):
        triple = TARGETS["windows"]
        warm = dict(frontend="hit", object="hit", runtime="hit", link="disabled")
        hits = ["frontend", "object", "runtime"]
        for stage in hits:
            with self.assertRaises(ValueError):
                check_release.validate_cache(triple, "OrdersApi", "warm", hits, {**warm, stage: "miss"})
        for wrong in (hits[1:], sorted(hits + ["link"]), hits + hits):
            with self.assertRaises(ValueError):
                check_release.validate_cache(triple, "OrdersApi", "warm", wrong, warm)
        with self.assertRaises(ValueError):
            check_release.validate_cache(triple, "OrdersApi", "uncached", [], warm)

    def test_only_in_process_parse_reuse_is_cold(self):
        cold = [dict(stage=s, status="miss") for s in ("frontend", "object", "runtime", "link")]
        miss = dict(stage="parse", status="miss", file="a")
        hit = dict(miss, status="hit")
        host = TARGETS["linux"]
        self.assertEqual(cache_step([miss, hit] + cold, host, "StoreApi", "cold")[0], ["parse"])
        for trace in ([hit, miss], [miss, dict(hit, file="b")]):
            with self.assertRaisesRegex(ValueError, "external hit"):
                cache_step(trace + cold, host, "StoreApi", "cold")


class FirstUse(unittest.TestCase):
    def setUp(self):
        self.pins = {triple: str(index) * 64 for index, triple in enumerate(TARGETS.values())}
        self.cohort = first_use.blank(version())
        self.cohort.update(site_commit="a" * 40, vsix_sha256="f" * 64)
        self.rows = self.cohort["trials"]
        for index, row in enumerate(self.rows):
            target = list(self.pins)[index % len(self.pins)]
            row.update(independent=True, host=target, sdk_sha256=self.pins[target],
                       prepared=True, selected_unaided=True, helped=False, greeting_seconds=300)
            for item in row["follow_up"].values():
                item.update(outcome="passed", seconds=1, helped=False)

    def score(self):
        return first_use.score(self.cohort, version(), self.pins, "f" * 64)

    def test_four_unaided_at_limit_and_one_abandonment(self):
        self.rows[0].update(greeting_seconds=None, first_error="private text")
        report = self.score()
        self.assertTrue(report["verified"])
        self.assertEqual(report["prepared_greetings"], 4)
        self.assertEqual(report["prepared_failures"], ["A"])
        self.assertEqual(report["prepared_median_seconds"], 300)
        self.assertNotIn("private text", json.dumps(report))

    def test_empty_prepared_group_is_unmeasured(self):
        for row in self.rows:
            row["prepared"] = False
        report = self.score()
        self.assertFalse(report["verified"])
        self.assertIsNone(report["prepared_median_seconds"])

    def test_assisted_runs_and_slow_greetings(self):
        for row in self.rows[:2]:
            row.update(helped=True, first_error="helped")
        self.assertFalse(self.score()["checks"]["four_unaided"])
        for row in self.rows:
            row["greeting_seconds"] = 301
        self.assertFalse(self.score()["checks"]["prepared_median"])

    def test_missing_os_or_duplicate(self):
        for row in self.rows:
            row.update(host=TARGETS["linux"], sdk_sha256=self.pins[TARGETS["linux"]])
        self.assertFalse(self.score()["checks"]["three_platforms"])
        self.rows[0]["id"] = self.rows[1]["id"]
        with self.assertRaises(ValueError):
            self.score()

    def test_invalid_time_and_wrong_asset(self):
        for elapsed in (True, -5, float("nan"), float("inf")):
            self.rows[0]["greeting_seconds"] = elapsed
            with self.assertRaises(ValueError):
                self.score()
        self.rows[0].update(greeting_seconds=123, sdk_sha256="different")
        with self.assertRaises(ValueError):
            self.score()


class CITransfers(unittest.TestCase):
    def test_partial_download_is_replaced_and_redirect_is_private(self):
        with TemporaryDirectory() as tmp:
            src = Path(tmp) / "fixture.zip"
            with ZipFile(src, "x") as fixture:
                fixture.writestr("report.json", b'{"ok":true}')
            data = src.read_bytes()
            meta = dict(id=7, size_in_bytes=len(data), digest="sha256:" + digest(src))
            out = Path(tmp) / "received"

            def respond(command, *, stdout, stderr, timeout):
                self.assertEqual((command[-1], stderr, timeout),
                                 (f"repos/{verify_ci.REPO}/actions/artifacts/7/zip", subprocess.PIPE, 300))
                if run.call_count == 1:
                    stdout.write(b"x" * (len(data) + 30))
                    return subprocess.CompletedProcess(command, 1, stderr=b'Get "https://example.invalid/?sig=private": '
                                                        b'net/http: TLS handshake timeout')
                stdout.write(data)
                return subprocess.CompletedProcess(command, 0)

            with patch.object(verify_ci.subprocess, "run", side_effect=respond) as run, \
                    patch.object(verify_ci, "sleep") as pause, patch("sys.stderr", new_callable=StringIO) as log:
                verify_ci.download(out, meta)
            self.assertEqual(run.call_count, 2)
            pause.assert_called_once_with(1)
            self.assertNotIn("private", log.getvalue())
            self.assertEqual((out / "report.json").read_bytes(), b'{"ok":true}')

    def test_api_retry_budget_covers_gh_timeout_and_temporary_http_errors(self):
        responses = [subprocess.TimeoutExpired("gh", 60), subprocess.CompletedProcess([], 1, stderr=b"gh: HTTP 503"),
                     subprocess.CompletedProcess([], 0, stdout=b'{"id":7}')]
        with patch.object(verify_ci.subprocess, "run", side_effect=responses) as run, \
                patch.object(verify_ci, "sleep") as pause, patch("sys.stderr", new_callable=StringIO):
            self.assertEqual(verify_ci.api("runs/7"), {"id": 7})
        self.assertEqual([c.args[0] for c in pause.call_args_list], [1, 2])
        self.assertEqual(run.call_count, 3)
        self.assertTrue(all(c.kwargs["timeout"] == 60 and c.kwargs["stdout"] == subprocess.PIPE
                            for c in run.call_args_list))

    def test_permanent_and_exhausted_download_errors_stop(self):
        for message, attempts in [(b"gh: access denied (HTTP 403)", 1), (b"missing (HTTP 404)", 1),
                                  (b"SSL certificate check failed", 1), (b"unexpected EOF", 3)]:
            with self.subTest(message=message):
                failure = subprocess.CompletedProcess([], 1, stderr=message + b" https://example.invalid/?sig=private")
                with patch.object(verify_ci.subprocess, "run", return_value=failure) as run, \
                        patch.object(verify_ci, "sleep") as pause, patch("sys.stderr", new_callable=StringIO) as log, \
                        self.assertRaises(RuntimeError) as caught:
                    verify_ci.api("runs/7")
                self.assertEqual(run.call_count, attempts)
                self.assertEqual(pause.call_count, attempts - 1)
                self.assertNotIn("private", str(caught.exception) + log.getvalue())

    def test_changed_artifact_and_invalid_json_do_not_retry(self):
        with TemporaryDirectory() as tmp, patch.object(verify_ci, "sleep") as pause:
            out = Path(tmp) / "received"
            with patch.object(verify_ci.subprocess, "run", return_value=subprocess.CompletedProcess([], 0)) as run:
                with self.assertRaisesRegex(ValueError, "Changed CI archive"):
                    verify_ci.download(out, dict(id=8, size_in_bytes=0, digest="sha256:" + "0" * 64))
                self.assertFalse(out.exists())
                run.assert_called_once()
            with patch.object(verify_ci.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, b"{")) as run:
                with self.assertRaises(json.JSONDecodeError):
                    verify_ci.api("runs/8")
                run.assert_called_once()
            pause.assert_not_called()


class CIReview(unittest.TestCase):
    def setUp(self):
        repo = dict(full_name=verify_ci.REPO, id=123)
        self.revision = "f" * 40
        self.run = dict(id=5, head_sha=self.revision, head_branch="main", event="workflow_dispatch",
                        repository=repo, head_repository=repo, path=".github/workflows/ci.yml",
                        status="completed", conclusion="success")
        source = dict(id=5, head_sha=self.revision, head_branch="main",
                      repository_id=123, head_repository_id=123)
        names = ["preview-release", "beta-evidence", "proof-evidence"]
        names.extend(f"{group}-{os}" for group in ("native", "upgrade") for os in verify_ci.RUNNERS)
        self.entries = [dict(name=name, id=i, expired=False, workflow_run=source,
                             digest="sha256:" + "b" * 64, size_in_bytes=10)
                        for i, name in enumerate(names, 1)]

    def test_measurements_must_reproduce_each_log_median(self):
        info = dict(rows=100000, sorted_output_sha256="f" * 64)
        variants = ("eager", "original", "block", "copy", "repeat")
        blocks = dict(verified=True, input=info, rounds=1, builds={"original": {"compiler_sha256": "test"}},
                      samples=[dict(variant=k, phase="measured", round=1, verified=True, exit_code=0,
                                    output_sha256="f" * 64, elapsed_ns=10**9, peak_rss_bytes=100)
                               for k in variants],
                      medians={k: dict(elapsed_ms=1000, rows_per_second=100000, peak_rss_bytes=100)
                               for k in variants})
        logs = dict(input=info, samples=[], summary={})
        for name in ("CSharpX", "Rust", "NativeAOT"):
            for mode in ("empty", "workload"):
                logs["samples"].append(dict(program=name, phase="measured", mode=mode,
                                             elapsed_ns=10**9, peak_rss_bytes=100))
            logs["summary"][name] = dict(workload_ms={"median": 1000}, empty_ms={"median": 1000},
                                         rows_per_second={"median": 100000}, peak_rss_bytes={"median": 100})
        measure_release.validate_logs(blocks, logs, "test")
        with self.assertRaises(ValueError):
            measure_release.validate_logs(blocks, logs, "wrong compiler")
        for row, field, message in ((blocks["medians"]["block"], "elapsed_ms", "block"),
                                    (logs["summary"]["Rust"]["rows_per_second"], "median", "Rust"),
                                    (logs["summary"]["NativeAOT"]["empty_ms"], "median", "NativeAOT")):
            before = row[field]
            row[field] = 0
            with self.assertRaisesRegex(ValueError, message):
                measure_release.validate_logs(blocks, logs, "test")
            row[field] = before

    def test_run_and_host_coverage(self):
        selected = verify_ci.select(self.run, self.entries, 5, self.revision)
        self.assertEqual(len(selected), 11)
        for change in (dict(head_sha="a" * 40), dict(event="pull_request"), dict(status="in_progress"),
                       dict(head_branch="other"), dict(conclusion="failure"),
                       dict(path=".github/workflows/pages.yml"), dict(head_repository={"full_name": "x/y"})):
            with self.subTest(change=change), self.assertRaises(ValueError):
                verify_ci.select(dict(self.run, **change), self.entries, 5, self.revision)

    def test_rehearsal_must_use_matching_dispatch_and_artifacts(self):
        branch = rc_metadata.branch("1.0.0-rc.1")
        run = dict(self.run, head_branch=branch)
        forks = [dict(e, workflow_run=dict(e["workflow_run"], head_branch=branch)) for e in self.entries]
        self.assertEqual(len(verify_ci.select(run, forks, 5, self.revision, branch)), 11)
        with self.assertRaises(ValueError):
            verify_ci.select(run, self.entries, 5, self.revision, branch)
        with self.assertRaises(ValueError):
            verify_ci.select(run, forks, 5, self.revision)
        with self.assertRaises(ValueError):
            verify_ci.select(dict(run, event="push"), forks, 5, self.revision, branch)

    def test_upgrade_review_requires_the_other_workflow_and_all_hosts(self):
        branch = rc_metadata.branch("1.0.0-rc.1")
        run = dict(self.run, head_branch=branch, path=".github/workflows/rc-rehearsal.yml")
        records = [dict(e, name=f"transition-{runner}", workflow_run=dict(e["workflow_run"], head_branch=branch))
                   for runner, e in zip(verify_ci.RUNNERS, self.entries)]
        self.assertEqual(len(verify_ci.select(run, records, 5, self.revision, branch, transition=True)), 4)
        for bad, entries in ((dict(run, path=self.run["path"]), records),
                             (dict(run, event="push"), records), (run, records[1:]),
                             (run, records + records[:1]), (run, self.entries)):
            with self.assertRaises(ValueError):
                verify_ci.select(bad, entries, 5, self.revision, branch, transition=True)

    def test_upgrade_review_recomputes_each_uploaded_decision(self):
        base = (None, None, dict(run=3, version="0.42.0-beta.1"))
        rc = (None, None, dict(run=4, version="1.0.0-rc.1", revision=self.revision))
        run = dict(self.run, run_attempt=1, html_url="fixture")
        files = {name: "fixture" for name in ("install.json", "upgrade.json", "bundles.json")}

        def result(old, new, folder, target):
            return dict(host=target, verified=True, previous=old[2], candidate=new[2], files=files)

        with TemporaryDirectory() as temp, patch.object(replay_rc, "pair", return_value=(base, rc)), \
                patch.object(replay_rc, "fetch", return_value=(run, {})), \
                patch.object(replay_rc, "evidence", side_effect=result), patch("builtins.print"):
            args = argparse.Namespace(out=Path(temp), previous=None, candidate=None, review_run=5)
            for runner, platform in verify_ci.RUNNERS.items():
                folder = args.out / f"transition-{runner}"
                folder.mkdir()
                for name in files:
                    write_json(folder / name, {})
                path = folder / "transition.json"
                record = result(base, rc, folder, TARGETS[platform])
                write_json(path, record)
            for change in (dict(verified=1), dict(host="wrong"), dict(candidate=dict(rc[2], run=6))):
                write_json(path, dict(record, **change))
                with self.assertRaisesRegex(ValueError, "Recomputed transition"):
                    replay_rc.review(args)
                self.assertFalse((args.out / "review.json").exists())
            write_json(path, record)
            replay_rc.review(args)
            hosts = json.loads((args.out / "review.json").read_bytes())["hosts"]
            self.assertEqual(set(hosts), set(TARGETS.values()))

    def test_versions_are_consistent_and_pins_unchanged(self):
        cargo = b'name = "csxx"\nversion = "0.42.0-beta.1"\n'
        paths = rc_metadata.FILES
        inputs = dict(zip(paths, [b"[package]\n" + cargo, b"[[package]]\n" + cargo,
                                  b'{"version": "0.42.0"}', b'version = "0.42.0b1"',
                                  b'__version__ = "0.42.0b1"\nSDK_VERSION = "0.42.0-beta.1"\n']))
        inputs["install.sh"] = b"version=0.37.0-beta.1"
        old, new = rc_metadata.render(inputs, "1.0.0-rc.2")
        self.assertEqual(old, "0.42.0-beta.1")
        self.assertEqual({p for p in inputs if inputs[p] != new[p]}, set(paths))
        self.assertEqual(new[paths[2]], b'{"version": "1.0.0"}')
        self.assertEqual(new[paths[3]], b'version = "1.0.0rc2"')
        self.assertEqual(new[paths[4]], b'__version__ = "1.0.0rc2"\nSDK_VERSION = "1.0.0-rc.2"\n')
        for bad in ("1.0.0", "1.0.0-rc.01", "1.0.0-beta.1"):
            with self.assertRaises(ValueError):
                rc_metadata.render(inputs, bad)
        for bad in (b"", cargo + cargo):
            with self.assertRaises(ValueError):
                rc_metadata.render({**inputs, paths[1]: bad}, "1.0.0-rc.2")

    def test_transition_rechecks_downloaded_bytes_and_parent(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            files = root / "preview-release"
            files.mkdir()
            lines = []
            for name in sorted(assets(version())):
                path = files / name
                path.write_bytes(name.encode())
                lines.append(f"{digest(path)}  {name}\n")
            (files / MANIFEST).write_text("".join(lines), encoding="ascii")
            source = dict(revision=self.revision, dirty=False, verified=True)
            write_json(root / "review.json", dict(schema=1, version=version(), revision=self.revision,
                       run=5, branch="main", rehearsal=None, manifest_sha256=digest(files / MANIFEST),
                       decision=dict(ci_verified=True, errors=[], source=source)))
            args = (root, self.revision, version(), "main")
            self.assertEqual(replay_rc.preview(*args)[2]["run"], 5)
            with patch.object(check_release, "ci_verified", return_value=False) as workload:
                with self.assertRaisesRegex(ValueError, "too short"):
                    replay_rc.preview(*args, minimum=(1800, 3600))
                self.assertEqual(workload.call_args.args[1:], (1800, 3600))
            with self.assertRaises(ValueError):
                replay_rc.preview(root, "b" * 40, version(), "main")
            path.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "Changed"):
                replay_rc.preview(*args)

    def test_missing_expired_duplicate_or_mixed_artifacts(self):
        item = self.entries[0]
        other = dict(item, workflow_run=dict(item["workflow_run"], id=6))
        for records in (self.entries[1:], self.entries + [item], [other] + self.entries[1:],
                        [dict(item, expired=True)] + self.entries[1:]):
            with self.assertRaises(ValueError):
                verify_ci.select(self.run, records, 5, self.revision)

    def test_replayed_bundle_matrix(self):
        previous, current = dict(version="0.37.0-beta.1"), dict(version=version())
        upgrade = dict(host=TARGETS["linux"], previous=previous, candidate=current)
        bundle = dict(schema=1, host=upgrade["host"], candidate=current,
                      producers=[previous, current], fixtures=[])
        for sdk in bundle["producers"]:
            for profile in ("Debug", "Release"):
                runs = [dict(consumer_symbols=flag, mode=mode, output=["37", result])
                        for flag, result in [("APP_ONLY", "1"), ("", "0")]
                        for mode in ("first", "repeat", "uncached")]
                bundle["fixtures"].append(dict(profile=profile, producer=sdk["version"], runs=runs))
        verify_ci.verify_bundles(bundle, upgrade)
        with self.assertRaisesRegex(ValueError, "Missing bundle"):
            verify_ci.verify_bundles(dict(bundle, fixtures=bundle["fixtures"][1:]), upgrade)
        bundle["fixtures"][0]["runs"][1]["output"][0] = "38"
        with self.assertRaisesRegex(ValueError, "Inconsistent bundle"):
            verify_ci.verify_bundles(bundle, upgrade)

    def test_changed_closed_program(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            for name in ("arithmetic", "store", "dispatch"):
                proof = root / name
                proof.mkdir()
                data = dict(schema=1, compiler=version(), verified=True, lean=True,
                            entry_result_bits=42, whole=True, elf=True)
                for file, key in [("Proof.lean", "lean_sha256"), ("Whole.lean", "whole_lean_sha256"),
                                  ("functions.ll", "llvm_functions_sha256"), ("program.elf", "elf_sha256")]:
                    (proof / file).write_bytes(file.encode())
                    data[key] = digest(proof / file)
                write_json(proof / "report.json", data)
            verify_ci.verify_proofs(root)
            (root / "dispatch/program.elf").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "Changed proof file"):
                verify_ci.verify_proofs(root)


class Evidence(unittest.TestCase):
    def test_nested_source_tree_cannot_inherit_parent_revision(self):
        self.assertEqual(checkout(ROOT / "tools"), dict(revision=None, dirty=None))

    def test_duration_workers_and_memory(self):
        data = dict(seconds=SOAK, runs=[
            dict(workers=n, stress=n == 4, windows=1, rounds=4, seconds=SOAK, main_collections=1,
                 reclaimed_bytes=1, samples=3, peak_bytes=MIB, growth_bytes=0) for n in (1, 4)])
        self.assertTrue(tasks(data)["qualified"])
        data["seconds"] = 10
        self.assertFalse(tasks(data)["qualified"])
        for key, value in (("seconds", 1), ("workers", 4), ("growth_bytes", 33 * MIB)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                tasks(dict(data, runs=[dict(data["runs"][0], **{key: value}), data["runs"][1]]))

    def test_linux_only_endurance_and_sql(self):
        samples = [dict(phase="load" if i < 4 else "idle", rss_bytes=MIB, handles=12, sessions=8)
                   for i in range(5)]
        data = dict(target_seconds=DAY, state="verified", phase="complete", restart_verified=True,
                    completed_waves=DAY, load_seconds=DAY, orders_checked=DAY, checked_requests=DAY * 17,
                    target_requests=DAY * 17, logged_responses=DAY * 17 + 3,
                    sql_audit=dict(available=64, cancelled=DAY, quantity=4), gc_collections=5,
                    memory=dict(rss_bytes=dict(baseline=MIB, peak=MIB, idle=MIB, max_growth=0),
                                handles=dict(baseline=12, peak=12, idle=12, max_growth=0)))
        gc = dict(totals=dict(collections=5))
        self.assertFalse(orders(data, samples, gc, TARGETS["mac_arm"])["qualified"])
        self.assertTrue(orders(data, samples, gc, TARGETS["linux"])["qualified"])
        for key, value in (("restart_verified", False), ("sql_audit", {}), ("load_seconds", DAY - 1)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                orders(dict(data, **{key: value}), samples, gc, TARGETS["linux"])
        samples[0]["sessions"] = 9
        with self.assertRaises(ValueError):
            orders(data, samples, gc, TARGETS["linux"])

    def test_no_evidence(self):
        options = argparse.Namespace(native=[], upgrade=[], install=[], public=False,
                                     public_key=None, trials=None)
        report = check_release.assess(options)
        self.assertFalse(report["qualified"])
        self.assertFalse(report["source"]["verified"])
        self.assertEqual(set(report["gates"].values()), {"missing"})

    def test_site_revision_must_match_the_tested_release(self):
        with TemporaryDirectory() as path:
            folder = Path(path)
            sheet = folder / "trials.json"
            write_json(sheet, {})
            (folder / f"csharpx-{version().split('-')[0]}.vsix").write_bytes(b"editor")
            args = argparse.Namespace(native=[], upgrade=[], install=[], public=False,
                                      public_key=None, assets=folder, trials=sheet)
            score = dict(verified=True, site_commit="b" * 40)
            with patch.object(check_release, "identity", return_value=dict(sha256="a" * 64)), \
                    patch.object(check_release, "checkout", return_value=dict(revision="c" * 40, dirty=False)), \
                    patch.object(first_use, "score", return_value=score):
                report = check_release.assess(args)
                self.assertEqual(report["gates"]["first_use"], "failed")
                self.assertIn("site revision", report["errors"][0]["reason"])
                score.update(site_commit="c" * 40)
                self.assertEqual(check_release.assess(args)["gates"]["first_use"], "pass")

    def test_evidence_order_is_independent_of_shell_globs(self):
        with TemporaryDirectory() as temp:
            files = []
            for key, runner in (("mac_arm", "macos-26"), ("mac_intel", "macos-26-intel")):
                path = Path(temp) / runner / "upgrade.json"
                path.parent.mkdir()
                write_json(path, dict(host=TARGETS[key]))
                files.append(path)
            args = argparse.Namespace(native=[], upgrade=files, install=[], assets=Path(temp),
                                      public=False, public_key=None, trials=None)
            with patch.object(check_release, "identity", return_value=dict(sha256="a" * 64)), \
                    patch.object(check_release, "compare"):
                first = check_release.assess(args)
                self.assertEqual(len(first["observations"]), 2)
                files.reverse()
                self.assertEqual(check_release.assess(args), first)

    def test_promotion_needs_one_clean_source_revision(self):
        clean = dict(revision="a" * 40, dirty=False)
        native = dict(clean, kind="native")
        summary = dict(errors=[], gates={"fixture": "pass"}, observations=[
            native, dict(native), dict(kind="install")])
        check_release.decide(summary, clean)
        self.assertTrue(summary["qualified"])
        for invalid in (dict(clean, revision="b" * 40), dict(clean, dirty=True),
                        dict(clean, dirty=None), dict(clean, revision=None)):
            with self.subTest(invalid=invalid):
                check_release.decide(summary, invalid)
                self.assertFalse(summary["qualified"])
                summary["observations"][1] = dict(invalid, kind="native")
                check_release.decide(summary, clean)
                self.assertFalse(summary["source"]["verified"])
                self.assertFalse(summary["qualified"])
                summary["observations"][1] = dict(native)
        summary["observations"] = [dict(kind="install")]
        check_release.decide(summary, clean)
        self.assertFalse(summary["qualified"])

    def test_ci_needs_every_host_and_cannot_qualify_a_release(self):
        result = dict(errors=[], observations=[], gates={}, qualified=False, source=dict(verified=True))
        for target in TARGETS.values():
            for check in ("http", "upgrade", "install"):
                result["gates"][f"{target}/{check}"] = "pass"
            for name in ("tasks", "backend", "orders"):
                facts = {"waves": 8} if name == "orders" else {"seconds_per_mode": 120}
                result["observations"].append(dict(host=target, kind="native", checks={name: facts}))
        self.assertTrue(check_release.ci_verified(result, 120))
        self.assertFalse(check_release.ci_verified(dict(result, source=dict(verified=False)), 120))
        self.assertFalse(check_release.ci_verified(dict(result, source={}), 120))
        self.assertFalse(check_release.ci_verified(result, 120, 3600))
        linux = next(row for row in result["observations"] if row["host"] == TARGETS["linux"]
                     and "orders" in row["checks"])
        linux["checks"]["orders"]["waves"] = 3599
        self.assertFalse(check_release.ci_verified(result, 120, 3600))
        linux["checks"]["orders"]["waves"] = 3600
        self.assertTrue(check_release.ci_verified(result, 120, 3600))
        self.assertFalse(result["qualified"])
        self.assertFalse(check_release.ci_verified(result, SOAK))
        self.assertFalse(check_release.ci_verified(dict(result, errors=["mismatch"]), 120))
        result["observations"].pop()
        self.assertFalse(check_release.ci_verified(result, 120))

    def test_recipe_requires_matching_scripts_and_time_for_both_modes(self):
        record = dict(driver_sha256=digest(ROOT / "tools/verify_soak.py"),
                      arguments=["$CHECKOUT/tools/verify_soak.py"], seconds=2 * SOAK)
        report = dict(runner_sha256=digest(ROOT / "tools/qualify_sdk.py"),
                      checks={"tasks": record}, seconds=SOAK)
        facts = {"tasks": {"seconds_per_mode": SOAK}}
        validate_recipe(report, facts)
        for key, value in (("driver_sha256", "f" * 64), ("seconds", SOAK),
                           ("arguments", ["$CHECKOUT/other.py"])):
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_recipe(dict(report, checks={"tasks": dict(record, **{key: value})}), facts)

    def test_invalid_reported_memory_even_within_budget(self):
        from release_evidence import resources
        samples = [dict(phase="load" if i < 4 else "idle", rss_bytes=MIB, handles=12) for i in range(5)]
        memory = dict(rss_bytes=dict(baseline=MIB, peak=MIB, idle=MIB, max_growth=0),
                      handles=dict(baseline=12, peak=12, idle=12, max_growth=0))
        resources(memory, samples)
        for key in ("baseline", "peak", "idle", "max_growth"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                resources(dict(memory, handles=dict(memory["handles"], **{key: 3})), samples)

    def test_different_sdk_or_report(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            path = root / "http.json"
            write_json(path, {})
            report = dict(schema=1, host=TARGETS["linux"], os="Linux", architecture="x86_64",
                          distribution={"ID": "ubuntu", "VERSION_ID": "24.04"},
                          verified=True, state="verified", phase="complete", sdk={"fixture": 1},
                          selected=["http"], checks={"http": {"files": {"http.json": digest(path)}}})
            with self.assertRaisesRegex(ValueError, "mismatched SDK"):
                validate_native(root, report, {"fixture": 2})
            write_json(path, {"verified": True})
            with self.assertRaisesRegex(ValueError, "Changed evidence"):
                validate_native(root, report, report["sdk"])

    def test_safe_extraction_and_host(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            names = ("../file", "/root", "dir\\file", "C:drive", "FILE", "dir\0name",
                     "dir//bad", "dir./bad", "file ", "a?b", "dir/./file", "file/")
            for i, name in enumerate(names):
                path = root / "fixture.zip"
                # ZipFile.writestr rewrites backslashes on Windows. Use an
                # equal-size marker in the local and central headers instead.
                marker = "_" * len(name)
                with ZipFile(path, "w") as archive:
                    archive.writestr("file", "")
                    archive.writestr(marker, "")
                data = path.read_bytes()
                self.assertEqual(data.count(marker.encode()), 2)
                path.write_bytes(data.replace(marker.encode(), name.encode()))
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, "Invalid archive entry"):
                    extract(path, root / str(i))
                self.assertFalse((root / str(i)).exists())
            with ZipFile(path, "w") as archive:
                archive.writestr("bin/", "")
                archive.writestr("bin/tool", b"content")
            extract(path, root / "ok")
            self.assertEqual((root / "ok/bin/tool").read_bytes(), b"content")
            with self.assertRaises(ValueError):
                verify_architecture(b"\xcf\xfa\xed\xfe\x07\0\0\x01", TARGETS["mac_arm"])

    def test_additive_fields_and_strict_types(self):
        subset(dict(schema=1, extra=True), dict(schema=1))
        with self.assertRaisesRegex(ValueError, "Changed type"):
            subset(dict(schema=True), dict(schema=1))


if __name__ == "__main__":
    unittest.main()
