# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
#
# SPDX-License-Identifier: Apache-2.0
"""Track one GitHub issue from the first scheduled failure through recovery."""

import json
import os
import subprocess
from collections.abc import Iterator

MARKER = "<!-- cctp-rs:protocol-drift:"
REASONS = {
    "fetch": "The checker could not fetch Circle's published tables.",
    "parse": "The checker could not parse its inputs.",
    "drift": "Circle's published tables differ from the snapshot or local model.",
    "check": "The protocol drift job failed before producing a diagnosis.",
}


def bot_reports(endpoint: str) -> Iterator[dict]:
    pages = subprocess.check_output(
        ["gh", "api", "--paginate", "--slurp", f"{endpoint}?per_page=100"]
    )
    for page in json.loads(pages):
        for item in page:
            if (
                "pull_request" not in item
                and (item["user"] or {}).get("login") == "github-actions[bot]"
                and (item["body"] or "").startswith(MARKER)
            ):
                yield item


def write(method: str, endpoint: str, **fields: str) -> None:
    response = subprocess.check_output(
        ["gh", "api", "--method", method, endpoint, "--input", "-"],
        input=json.dumps(fields).encode(),
    )
    print(json.loads(response)["html_url"])


def reconcile(repo: str, run_url: str, result: str, failure: str) -> None:
    if result not in {"success", "failure"}:
        return
    issues = f"repos/{repo}/issues"
    # The issues API defaults to open issues. A later recurrence starts fresh.
    issue = next(bot_reports(issues), None)
    if result == "success":
        if issue:
            write(
                "PATCH",
                f"{issues}/{issue['number']}",
                state="closed",
                body=issue["body"] + f"\n\n[Scheduled check passed]({run_url}).",
            )
        return

    failure = failure or "check"
    reason = REASONS[failure.partition("-")[0]]
    marker = f"{MARKER}{failure} -->"
    report = f"{marker}\n{reason} [View the scheduled run]({run_url})."
    if not issue:
        write(
            "POST",
            issues,
            title="Investigate the scheduled CCTP protocol drift failure",
            body=report + "\n\nRun `python3 scripts/check_cctp_protocol_drift.py` "
            "to reproduce. Review any changes before refreshing the snapshot. "
            "The next successful scheduled check will close this issue.",
        )
        return

    comments = f"{issues}/{issue['number']}/comments"
    # GitHub lists comments oldest first. A return to an earlier failure
    # is a change, so compare only with the latest bot report.
    latest = issue
    for comment in bot_reports(comments):
        latest = comment
    if not latest["body"].startswith(marker):
        write("POST", comments, body=report)


if __name__ == "__main__" and os.environ["GITHUB_EVENT_NAME"] == "schedule":
    repo = os.environ["GITHUB_REPOSITORY"]
    run_url = (
        f"{os.environ['GITHUB_SERVER_URL']}/{repo}/actions/runs/"
        f"{os.environ['GITHUB_RUN_ID']}"
    )
    reconcile(repo, run_url, os.environ["CHECK_RESULT"], os.environ["FAILURE"])
