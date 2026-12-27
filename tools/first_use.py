"""Prepare and score a single anonymized cohort for one published SDK and site revision."""

import argparse
from math import isfinite
from pathlib import Path
import re
from statistics import median

from package_managers import TARGETS, version
from sdk_artifacts import require, write_json

FOLLOW_UP = ("binary", "editor", "compatibility", "benchmark")
LABELS = "ABCDE"


def blank(sdk):
    def participant(label):
        return dict(id=label, host=None, sdk_sha256=None, independent=None, prepared=None,
                    selected_unaided=None, helped=None, download_seconds=None, setup_seconds=None,
                    greeting_seconds=None, first_error=None,
                    follow_up={task: dict(outcome=None, seconds=None, helped=None, issue=None)
                               for task in FOLLOW_UP})
    return dict(schema=1, version=sdk, site_commit=None, vsix_sha256=None,
                trials=[participant(label) for label in LABELS])


def timing(value):
    return type(value) in (int, float) and isfinite(value) and value >= 0


def validate_trial(item, digests):
    label = item["id"]
    host = item["host"]
    require(host in TARGETS.values() and item["sdk_sha256"] == digests[host],
            f"{label}: use the exact published SDK for the tested host")
    require(item["independent"] is True, f"{label}: participant must be independent")
    for key in ("prepared", "selected_unaided", "helped"):
        require(type(item[key]) is bool, f"{label}: missing {key}")
    for key in ("download_seconds", "setup_seconds"):
        require(item[key] is None or timing(item[key]), f"{label}: invalid {key}")
    elapsed = item["greeting_seconds"]
    if elapsed is not None:
        require(timing(elapsed) and elapsed > 0, f"{label}: invalid greeting time")
        require(all(item[k] is None or item[k] <= elapsed for k in ("download_seconds", "setup_seconds")),
                f"{label}: elapsed time must include setup and download")
    accepted = elapsed is not None and item["selected_unaided"] and not item["helped"]
    if not accepted:
        require(isinstance(item["first_error"], str) and item["first_error"].strip(),
                f"{label}: record the first issue or why the trial stopped")
    for task in FOLLOW_UP:
        result = item["follow_up"][task]
        outcome = result["outcome"]
        require(outcome in ("passed", "failed", "skipped"), f"{label}: missing {task} result")
        if outcome != "skipped":
            require(type(result["helped"]) is bool and timing(result["seconds"]),
                    f"{label}: incomplete {task} record")
        if outcome != "passed":
            require(isinstance(result["issue"], str) and result["issue"].strip(),
                    f"{label}: record the {task} issue")
    return accepted


def score(cohort, sdk, digests, vsix):
    require(cohort["schema"] == 1 and cohort["version"] == sdk and cohort["vsix_sha256"] == vsix,
            "Mismatched cohort version or editor")
    require(isinstance(cohort["site_commit"], str) and re.fullmatch("[a-f0-9]{40}", cohort["site_commit"]),
            "Record the published site commit")
    rows = cohort["trials"]
    require(len(rows) == 5 and {row["id"] for row in rows} == set(LABELS),
            "Expected exactly five distinct anonymous labels A through E")
    passed = [row["id"] for row in rows if validate_trial(row, digests)]
    prepared = [row for row in rows if row["prepared"]]
    samples = [row["greeting_seconds"] for row in prepared if row["greeting_seconds"] is not None]
    elapsed = median(samples) if samples else None
    families = {key.split("_")[0] for key, triple in TARGETS.items()
                if any(t["host"] == triple for t in rows)}
    failures = [row["id"] for row in rows if row["id"] not in passed]
    checks = dict(three_platforms=len(families) == 3, four_unaided=len(passed) >= 4,
                  prepared_median=elapsed is not None and elapsed <= 300)
    # The public summary never includes participant notes or diagnostic text.
    return dict(schema=1, version=sdk, site_commit=cohort["site_commit"], participants=len(rows),
                families=sorted(families), unaided=len(passed), failures=failures, prepared=len(prepared),
                prepared_failures=[row["id"] for row in prepared if row["id"] in failures],
                prepared_greetings=len(samples), prepared_median_seconds=elapsed,
                follow_up={task: {outcome: sum(row["follow_up"][task]["outcome"] == outcome for row in rows)
                                  for outcome in ("passed", "failed", "skipped")} for task in FOLLOW_UP},
                checks=checks, verified=all(checks.values()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path, help="Fresh worksheet path")
    args = parser.parse_args()
    if args.path.exists():
        parser.error("Choose a new worksheet path")
    write_json(args.path, blank(version()))
