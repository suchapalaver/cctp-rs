# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
# SPDX-License-Identifier: Apache-2.0
"""Regression tests for audit scope and release decisions."""

import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest import mock


action = runpy.run_path(Path(__file__).resolve().parents[2] / ".github/actions/rustsec/check.py")
check = action["check"]
accepted_release = action["accepted_release"]


def entry(advisory, name, version):
    return {"advisory": {"id": advisory}, "package": {"name": name, "version": version}}


def report(*findings):
    return {
        "settings": {
            "ignore": [], "severity": None, "target_arch": [], "target_os": [],
            "informational_warnings": ["notice", "unmaintained", "unsound"],
        },
        "vulnerabilities": {"found": bool(findings), "count": len(findings), "list": findings},
        "warnings": {},
    }


class RustSecTests(unittest.TestCase):
    def setUp(self):
        self.output = io.StringIO()
        self.enterContext(contextlib.redirect_stdout(self.output))
        self.known = entry("RUSTSEC-2026-0387", "crypto-bigint", "0.5.5")

    def test_wrong_repository_policy_cannot_make_a_clean_report(self):
        filtered = report()
        filtered["settings"]["ignore"] = ["RUSTSEC-2026-0387"]
        with self.assertRaisesRegex(ValueError, "filtered"):
            check(filtered, 0, set(), "ci")

    def test_audit_failure_is_not_a_finding(self):
        for data, status in [(report(), 1), (report(self.known), 2), (report(self.known), 0)]:
            with self.assertRaises(ValueError):
                check(data, status, set(), "ci")

    def test_known_debt_is_visible_and_blocks_release_by_default(self):
        self.assertFalse(check(report(self.known), 1, set(), "ci"))
        self.assertIn("RUSTSEC-2026-0387", self.output.getvalue())
        self.assertTrue(check(report(self.known), 1, set(), "release"))
        self.assertFalse(check(report(self.known), 1, set(), "release", accepted=True))
        self.assertFalse(check(report(), 0, set(), "release"))

    def test_acceptance_does_not_cover_other_findings_or_versions(self):
        for extra in [entry("NEW", "crypto-bigint", "0.5.5"),
                      entry("RUSTSEC-2026-0387", "crypto-bigint", "0.5.6")]:
            self.assertTrue(check(report(self.known, extra), 1, set(), "release", accepted=True))
        data = report()
        data["warnings"]["unsound"] = [self.known]
        self.assertTrue(check(data, 0, set(), "ci"))

    def test_inactive_packages_must_stay_inactive(self):
        data = report()
        data["warnings"]["unmaintained"] = [entry("RUSTSEC-2026-0543", "chrono", "0.4.46")]
        self.assertFalse(check(data, 0, set(), "ci"))
        for name in ("chrono", "derivative"):
            self.assertTrue(check(data, 0, {name}, "ci"))

    def test_acceptance_only_matches_the_specified_tag_and_commit(self):
        env = {
            "GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/tags/v1.0.0",
            "GITHUB_SHA": "a" * 40, "ACCEPTED_RELEASE": "refs/tags/v1.0.0@" + "a" * 40,
        }
        self.assertTrue(accepted_release(env))
        for key, value in [("GITHUB_EVENT_NAME", "workflow_dispatch"),
                           ("GITHUB_REF", "refs/tags/v1.0.1"), ("GITHUB_SHA", "b" * 40),
                           ("ACCEPTED_RELEASE", "")]:
            self.assertFalse(accepted_release({**env, key: value}))

    def test_missing_advisory_blocks_until_dependency_is_removed(self):
        data = report()
        data["lockfile"] = {"dependency-count": 1}
        data["database"] = {"last-commit": None}
        with self.assertRaisesRegex(ValueError, "database revision"):
            action["verify_scope"](data, b"")
        data["database"]["last-commit"] = "b" * 40
        locked = b'[[package]]\nname="crypto-bigint"\nversion="0.5.5"'
        with self.assertRaisesRegex(ValueError, "disagree"):
            action["verify_scope"](data, locked)
        action["verify_scope"](data, locked.replace(b"0.5.5", b"0.7.12"))
        data["lockfile"]["dependency-count"] = 0
        with self.assertRaisesRegex(ValueError, "dependency count"):
            action["verify_scope"](data, locked)

    def test_audit_uses_empty_directory_and_preserves_failed_release_report(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        (root / ".cargo").mkdir()
        (root / ".cargo/audit.toml").write_text('[advisories]\nignore = ["RUSTSEC-2026-0387"]')
        (root / "Cargo.lock").write_text('[[package]]\nname="crypto-bigint"\nversion="0.5.5"')
        (root / "Cargo.toml").write_text('[package]\nversion="1.0.0"')
        env = dict(GITHUB_WORKSPACE=str(root), RUNNER_TEMP=str(root), AUDIT_MODE="release",
                   GITHUB_SHA="a" * 40, GITHUB_REF="refs/tags/v1.0.0", GITHUB_EVENT_NAME="push")
        data = report(self.known)
        data["lockfile"] = {"dependency-count": 1}
        data["database"] = {"last-commit": "a" * 40}
        raw = json.dumps(data).encode()

        def audit(command, *, cwd, **kwargs):
            self.assertEqual(command, ["cargo", "audit", "--json", "--file", str(root / "Cargo.lock")])
            self.assertEqual(list(Path(cwd).iterdir()), [])
            return subprocess.CompletedProcess(command, 1, raw)

        self.enterContext(mock.patch.dict(os.environ, env, clear=True))
        self.enterContext(mock.patch("subprocess.run", side_effect=audit))
        tree = self.enterContext(mock.patch("subprocess.check_output", return_value="crypto-bigint v0.5.5"))
        with self.assertRaisesRegex(SystemExit, "Unaccepted vulnerability"):
            action["main"]()
        self.assertEqual(tree.call_args.kwargs["cwd"], root)
        self.assertEqual((root / "audit-results.json").read_bytes(), raw)
        os.environ["GITHUB_REF"] = "refs/tags/v1.0.1"
        with self.assertRaisesRegex(ValueError, "tag must match"):
            action["main"]()
