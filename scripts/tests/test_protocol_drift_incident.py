# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
#
# SPDX-License-Identifier: Apache-2.0

import json
import unittest
from unittest.mock import patch

from scripts.protocol_drift_incident import MARKER, reconcile


REPO = "owner/repo"
ISSUES = f"repos/{REPO}/issues"
RUN = "https://github.com/owner/repo/actions/runs/1"


def report(failure, author="github-actions[bot]"):
    return {
        "user": {"login": author},
        "number": 42,
        "body": f"{MARKER}{failure} -->\nOriginal report",
    }


class ProtocolDriftIncidentTests(unittest.TestCase):
    def setUp(self):
        gh = patch("scripts.protocol_drift_incident.subprocess.check_output")
        self.gh = gh.start()
        self.addCleanup(gh.stop)
        self.issues = []
        self.comments = []
        self.writes = []
        self.gh.side_effect = self.github

    def github(self, command, *, input=None):
        if input is None:
            items = {
                f"{ISSUES}?per_page=100": self.issues,
                f"{ISSUES}/42/comments?per_page=100": self.comments,
            }[command[-1]]
            return json.dumps([[], items])
        self.writes.append((*command[3:5], json.loads(input)))
        return b'{"html_url": "https://example.test/42"}'

    def test_only_opens_for_failure_and_ignores_unrelated_issues(self):
        self.issues = [
            report("parse-a", "maintainer"),
            dict(report("parse-a"), pull_request={}),
            dict(report("parse-a"), body="Different workflow"),
        ]
        reconcile(REPO, RUN, "success", "")
        self.assertEqual(self.writes, [])
        reconcile(REPO, RUN, "failure", "parse-a")
        (method, endpoint, fields), = self.writes
        self.assertEqual((method, endpoint), ("POST", ISSUES))
        self.assertTrue(fields["body"].startswith(f"{MARKER}parse-a -->"))
        self.assertIn(RUN, fields["body"])

    def test_only_changed_failures_comment_and_recurrence_is_visible(self):
        self.issues = [report("drift-a")]
        reconcile(REPO, RUN, "failure", "drift-a")
        self.assertEqual(self.writes, [])
        reconcile(REPO, RUN, "failure", "drift-b")
        (method, endpoint, fields), = self.writes
        self.assertEqual((method, endpoint), ("POST", f"{ISSUES}/42/comments"))
        self.assertIn("drift-b", fields["body"])
        self.comments = [report("drift-b"), report("drift-a", "maintainer")]
        reconcile(REPO, RUN, "failure", "drift-b")
        self.assertEqual(len(self.writes), 1)
        reconcile(REPO, RUN, "failure", "drift-a")
        self.assertEqual(len(self.writes), 2)

    def test_only_success_closes_an_open_incident(self):
        self.issues = [report("fetch-a")]
        reconcile(REPO, RUN, "cancelled", "")
        self.assertEqual(self.writes, [])
        reconcile(REPO, RUN, "success", "")
        (method, endpoint, fields), = self.writes
        self.assertEqual((method, endpoint, fields["state"]), ("PATCH", f"{ISSUES}/42", "closed"))
        self.assertIn("Original report", fields["body"])
        self.assertIn(RUN, fields["body"])

    def test_job_failure_without_checker_output_still_opens_an_issue(self):
        reconcile(REPO, RUN, "failure", "")
        self.assertIn("before producing a diagnosis", self.writes[0][2]["body"])
