# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
#
# SPDX-License-Identifier: Apache-2.0

import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]


class DocumentationTests(unittest.TestCase):
    def test_testing_guide_links(self):
        guide = ROOT / "testing-guidelines.md"
        self.assertTrue(guide.is_file(), f"Missing testing guide: {guide}")
        for name in ("AGENTS.md", "CONTRIBUTING.md", "README.md"):
            with self.subTest(document=name):
                text = (ROOT / name).read_text(encoding="utf-8")
                links = re.findall(r"\[[^\]\n]+\]\(([^)\n]+)\)", text)
                self.assertIn(guide.name, links)
