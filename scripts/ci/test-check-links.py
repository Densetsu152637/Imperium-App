#!/usr/bin/env python3
"""Fixture tests for check-links.py. Usage: python3 scripts/ci/test-check-links.py"""

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("check-links.py")
SPEC = importlib.util.spec_from_file_location("check_links", SCRIPT)
check_links = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check_links)


class CheckLinks(unittest.TestCase):
    def run_on(self, files: dict[str, str]) -> tuple[int, str]:
        """Writes the fixture tree, runs the script's `main` on it and returns status and output."""
        with tempfile.TemporaryDirectory() as folder:
            for name, text in files.items():
                path = Path(folder) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            out = io.StringIO()
            with mock.patch.object(sys, "argv", [str(SCRIPT), folder]):
                with contextlib.redirect_stdout(out):
                    status = check_links.main()
            return status, out.getvalue()

    def assert_clean(self, files: dict[str, str]) -> None:
        status, out = self.run_on(files)
        self.assertEqual(status, 0, out)

    def assert_broken(self, files: dict[str, str], *expected: str) -> None:
        status, out = self.run_on(files)
        self.assertEqual(status, 1, out)
        for line in expected:
            self.assertIn(line, out)
        self.assertIn(f"{len(expected)} broken links.", out)

    def test_files_folders_and_root_paths_resolve(self):
        self.assert_clean(
            {
                "a.md": "[b](docs/b.md) [folder](docs) ![image](docs/i.png)\n",
                "docs/b.md": "[a](../a.md) [root](/a.md)\n",
                "docs/i.png": "",
            }
        )

    def test_a_missing_file_fails_inline_and_as_a_reference(self):
        self.assert_broken(
            {"a.md": "[x](gone.md)\n\n[y]: also-gone.md\n"},
            "gone.md: no such file",
            "also-gone.md: no such file",
        )

    def test_urls_and_plugin_variables_are_not_checked(self):
        self.assert_clean(
            {"a.md": "[w](https://example.com) [m](mailto:a@example.com) [p](${ROOT}/x.md)\n"}
        )

    def test_links_in_code_are_ignored(self):
        self.assert_clean(
            {"a.md": "`[x](gone.md)` and ``[y](gone.md) ` z``\n\n```md\n[z](gone.md)\n```\n"}
        )

    def test_heading_anchors_follow_github(self):
        self.assert_clean(
            {
                "a.md": "# One, Two!\n\n## Again\n\n## Again\n\n"
                "[a](#one-two) [b](#again) [c](#again-1) [d](b.md#see-this)\n",
                "b.md": "## See [this](a.md)\n",
            }
        )
        self.assert_broken({"a.md": "# Here\n\n[x](#there)\n"}, "#there: no heading #there")

    def test_a_heading_with_inline_code_keeps_its_text_in_the_anchor(self):
        self.assert_clean({"a.md": "## The `serve` command\n\n[x](#the-serve-command)\n"})

    def test_an_explicit_anchor_in_the_prose_counts(self):
        self.assert_clean({"a.md": '<a id="one"></a>\n<a name="two"></a>\n\n[1](#one) [2](#two)\n'})

    def test_an_anchor_written_in_code_does_not_count(self):
        for code in ('`<a id="x">`', '``<a name="x">``', '```html\n<a id="x">\n```'):
            with self.subTest(code=code):
                self.assert_broken({"a.md": f"Text:\n\n{code}\n\n[x](#x)\n"}, "#x: no heading #x")

    def test_skipped_folders_are_not_read(self):
        self.assert_clean({"node_modules/a.md": "[x](gone.md)\n", "a.md": "text\n"})


if __name__ == "__main__":
    unittest.main()
