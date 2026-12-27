"""Synthetic, offline tests for release checks. Never persist test observations or signing keys."""

import argparse
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

import check_release
import first_use
from package_managers import TARGETS, version
from package_pypi import EPOCH_TAR_TIME, build_sdist, check_wheel
from release_evidence import DAY, MIB, SOAK, orders, tasks, validate_native, validate_recipe
from sdk_artifacts import ROOT, digest, extract, verify_architecture, write_json
from verify_publisher import MANIFEST, SIGNATURE, assets, checksums, verify
from verify_upgrade import subset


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


class Evidence(unittest.TestCase):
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
        result = dict(errors=[], observations=[], gates={}, qualified=False)
        for target in TARGETS.values():
            for check in ("http", "upgrade", "install"):
                result["gates"][f"{target}/{check}"] = "pass"
            for name in ("tasks", "backend", "orders"):
                facts = {"waves": 8} if name == "orders" else {"seconds_per_mode": 120}
                result["observations"].append(dict(host=target, kind="native", checks={name: facts}))
        self.assertTrue(check_release.ci_verified(result, 120))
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
