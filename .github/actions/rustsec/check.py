# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
# SPDX-License-Identifier: Apache-2.0
"""Keep the raw RustSec report separate from the decision to ship."""

import hashlib
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
import tomllib


# suchapalaver/cctp-rs#96. A new version or a different advisory needs review.
KNOWN = ("RUSTSEC-2026-0387", "crypto-bigint", "0.5.5")
INACTIVE = {"chrono": "RUSTSEC-2026-0543", "derivative": "RUSTSEC-2024-0388"}


def check(report, status, active, mode, accepted=False):
    settings = report["settings"]
    if (
        settings["ignore"]
        or settings["severity"]
        or settings["target_arch"]
        or settings["target_os"]
        or not {"unsound", "unmaintained", "notice"} <= set(settings["informational_warnings"])
    ):
        raise ValueError("Refusing a filtered audit")
    vulnerabilities = report["vulnerabilities"]
    findings = vulnerabilities["list"]
    if (
        status != int(bool(findings))
        or vulnerabilities["count"] != len(findings)
        or vulnerabilities["found"] != bool(findings)
    ):
        raise ValueError("cargo-audit failed or returned an inconsistent report")
    if mode not in ("ci", "release"):
        raise ValueError("Choose ci or release explicitly")

    errors = []
    for entry in findings:
        key = identity(entry)
        label = " ".join(key)
        if key != KNOWN or (mode == "release" and not accepted):
            errors.append(f"Unaccepted vulnerability {label}")
        else:
            print(f"::warning::{label} remains unresolved (suchapalaver/cctp-rs#96, {mode})")
    for kind, warnings in report["warnings"].items():
        for entry in warnings:
            advisory, name, version = identity(entry)
            if kind == "unmaintained" and (
                INACTIVE.get(name) == advisory
                or (advisory, name, version) == ("RUSTSEC-2024-0436", "paste", "1.0.15")
            ):
                scope = "active" if name in active else "lockfile only"
                print(f"::warning::{advisory} {name} {version} ({scope})")
            else:
                errors.append(f"Review {kind} finding for {name} {version}")
    for name in INACTIVE.keys() & active:
        errors.append(f"{name} became active in the all-target, all-feature graph")
    return errors


def identity(entry):
    package = entry["package"]
    return entry["advisory"]["id"], package["name"], package["version"]


def verify_scope(report, lock_bytes):
    if not re.fullmatch("[a-f0-9]{40}", report["database"]["last-commit"] or ""):
        raise ValueError("Missing RustSec database revision")
    packages = tomllib.loads(lock_bytes.decode())["package"]
    if report["lockfile"]["dependency-count"] != len(packages):
        raise ValueError("Audit dependency count differs from Cargo.lock")
    # An incomplete scan must not silently clear the release blocker.
    locked = {(p["name"], p["version"]) for p in packages}
    reported = {identity(e) for e in report["vulnerabilities"]["list"]}
    if (KNOWN[1:] in locked) != (KNOWN in reported):
        raise ValueError("Known advisory and Cargo.lock disagree. Review the RustSec report.")


def accepted_release(env):
    ref = env.get("GITHUB_REF", "")
    sha = env.get("GITHUB_SHA", "")
    return (
        env.get("GITHUB_EVENT_NAME") == "push"
        and ref.startswith("refs/tags/v")
        and re.fullmatch("[a-f0-9]{40}", sha) is not None
        and env.get("ACCEPTED_RELEASE") == f"{ref}@{sha}"
    )


def main():
    root = Path(os.environ["GITHUB_WORKSPACE"]).resolve()
    lock = root / "Cargo.lock"
    mode = os.environ["AUDIT_MODE"]
    if mode == "release":
        version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
        if os.environ["GITHUB_REF"] != f"refs/tags/v{version}":
            raise ValueError("Release tag must match the crate version")
    lock_bytes = lock.read_bytes()
    print(f"Auditing {lock} at {os.environ['GITHUB_SHA']}", flush=True)
    print("Cargo.lock SHA-256", hashlib.sha256(lock_bytes).hexdigest())
    # --file selects the lockfile, but cargo-audit reads policy from its cwd.
    with tempfile.TemporaryDirectory() as neutral:
        result = subprocess.run(
            ["cargo", "audit", "--json", "--file", str(lock)],
            cwd=neutral, stdout=subprocess.PIPE, check=False,
        )
    (Path(os.environ["RUNNER_TEMP"]) / "audit-results.json").write_bytes(result.stdout)
    report = json.loads(result.stdout)
    print("RustSec revision", report["database"]["last-commit"])
    verify_scope(report, lock_bytes)
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "--all-features", "--target", "all", "--prefix", "none"],
        cwd=root, text=True,
    )
    active = {line.split()[0] for line in tree.splitlines() if line.strip()}
    if not active:
        raise ValueError("Cargo returned an empty dependency graph")
    problems = check(
        report, result.returncode, active, mode, accepted_release(os.environ)
    )
    if problems:
        raise SystemExit("\n".join(problems))


if __name__ == "__main__":
    main()
