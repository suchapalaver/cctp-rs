# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
#
# SPDX-License-Identifier: Apache-2.0

import json
import re
import unittest
from pathlib import Path

from scripts.check_cctp_protocol_drift import (
    DEFAULT_README,
    DEFAULT_SNAPSHOT,
    parse_markdown_table,
    subsection,
)


ROOT = Path(__file__).resolve().parents[2]


class DocumentationTests(unittest.TestCase):
    def test_protocol_roadmap_link(self):
        readme = (ROOT / DEFAULT_README).read_text(encoding="utf-8")
        roadmap = subsection(readme, "Protocol currency roadmap")
        self.assertIn("](https://github.com/suchapalaver/cctp-rs/issues/35)", roadmap)

    def test_route_matrix_matches_reviewed_snapshot(self):
        readme = (ROOT / DEFAULT_README).read_text(encoding="utf-8")
        matrix = subsection(readme, "CCTP domain route-support matrix")
        _, rows = parse_markdown_table(matrix)
        snapshot = json.loads((ROOT / DEFAULT_SNAPSHOT).read_text(encoding="utf-8"))
        capabilities = {row["blockchain"]: row for row in snapshot["capabilities"]}
        labels = {True: "Yes", False: "No", None: "N/A"}
        expected = []
        for domain in snapshot["domains"]:
            number, chain = domain["domain"], domain["blockchain"]
            capability = capabilities[chain]
            expected.append(
                (
                    number,
                    chain,
                    labels[capability["fast_transfer"]],
                    labels[capability["forwarding_service"]],
                    "Enabled" if number in snapshot["bridge_domain_ids"] else "Parser-only",
                )
            )

        # Preserve duplicate rows and ignore the free-form reason after the decision.
        actual = [
            (
                int(row["Domain"]),
                row["Chain"],
                row["Fast"],
                row["Forwarding"],
                row["Bridge SDK decision"].partition(":")[0],
            )
            for row in rows
        ]
        self.assertCountEqual(actual, expected)

    def test_testing_guide_links(self):
        guide = ROOT / "testing-guidelines.md"
        self.assertTrue(guide.is_file(), f"Missing testing guide: {guide}")
        for name in ("AGENTS.md", "CONTRIBUTING.md", "README.md"):
            with self.subTest(document=name):
                text = (ROOT / name).read_text(encoding="utf-8")
                links = re.findall(r"\[[^\]\n]+\]\(([^)\n]+)\)", text)
                self.assertIn(guide.name, links)
