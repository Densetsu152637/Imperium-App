"""Offline fixtures for the release selector, coordinated edits and publication boundary."""

import subprocess
import tempfile
import unittest
from contextlib import chdir
from pathlib import Path
from unittest.mock import patch

import prepare_dependency as prep
import publish_dependency as publish

OLD = "1" * 40
NEW = "2" * 40
TAG = "v1.2.3"


class ReleaseSelection(unittest.TestCase):
    def test_annotated_release_uses_peeled_commit(self) -> None:
        refs = f"{OLD}\trefs/tags/{TAG}\n{NEW}\trefs/tags/{TAG}^{{}}"
        with patch.object(prep, "output", side_effect=[TAG, refs]):
            self.assertEqual(prep.release("org/project"), (TAG, NEW))

    def test_no_ref_expressions_or_prereleases(self) -> None:
        for tag in ("main", "v1.2.3-rc", "v1.2.3^{}", "v1.2.3\nv2.3.4"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                prep.version(tag)

    def test_legacy_doctrine_pin_can_rejoin_release_history(self) -> None:
        repo = prep.REPOS["doctrine"]
        pin = prep.LEGACY_DOCTRINE_PIN
        self.assertTrue(prep.should_advance(repo, pin, prep.DOCTRINE_0251))
        with patch.object(prep, "output", return_value="ahead") as compare:
            self.assertTrue(prep.should_advance(repo, pin, NEW))
            compare.assert_called_once_with(
                "gh", "api", f"repos/{repo}/compare/{prep.DOCTRINE_0251}...{NEW}", "--jq", ".status"
            )

    def test_legacy_exception_does_not_allow_other_divergence(self) -> None:
        doctrine = prep.REPOS["doctrine"]
        pin = prep.LEGACY_DOCTRINE_PIN
        for repo, current, target in (
            (doctrine, pin, OLD),
            (doctrine, OLD, prep.DOCTRINE_0251),
            (prep.REPOS["ratio"], pin, prep.DOCTRINE_0251),
        ):
            with self.subTest(repo=repo, current=current), patch.object(
                prep, "output", return_value="diverged"
            ), self.assertRaises(ValueError):
                prep.should_advance(repo, current, target)

    def test_only_descendants_advance(self) -> None:
        self.assertFalse(prep.should_advance("org/project", OLD, OLD))
        with patch.object(prep, "output", side_effect=["behind", "ahead", "diverged"]):
            self.assertFalse(prep.should_advance("org/project", OLD, NEW))
            self.assertTrue(prep.should_advance("org/project", OLD, NEW))
            with self.assertRaises(ValueError):
                prep.should_advance("org/project", OLD, NEW)


class RatioUpdate(unittest.TestCase):
    def test_coordinated_pins_and_unchanged_features(self) -> None:
        with tempfile.TemporaryDirectory() as root, chdir(root):
            for path in (prep.ENGINE, prep.DRIVER, prep.LICTOR):
                path.parent.mkdir(parents=True, exist_ok=True)
                record = f'git = "{prep.RATIO_URL}", '
                if path == prep.ENGINE:
                    path.write_text(
                        f'ratio-lang = {{ {record}tag = "v1.2.2" }}\n'
                        f'[dev-dependencies]\nratio-lang = {{ {record}tag = "v1.2.2", features = ["host-tests"] }}\n'
                    )
                else:
                    path.write_text(f'ratio = {{ package = "ratio-lang", {record}rev = "{OLD}" }}\n')
                prep.rewrite_manifest(path, OLD, TAG, NEW)
            self.assertEqual(prep.ENGINE.read_text().count(f'tag = "{TAG}"'), 2)
            self.assertIn('features = ["host-tests"]', prep.ENGINE.read_text())
            for path in (prep.DRIVER, prep.LICTOR):
                self.assertIn(f'rev = "{NEW}"', path.read_text())
                with self.assertRaises(ValueError):
                    prep.rewrite_manifest(path, OLD, TAG, NEW)
            with self.assertRaises(ValueError):
                prep.rewrite_manifest(prep.ENGINE, OLD, "v1.0.0", NEW)

    def test_independent_lictor_lock_cannot_be_left_behind(self) -> None:
        with tempfile.TemporaryDirectory() as root, chdir(root):
            lock = prep.LOCKS[-1]
            lock.parent.mkdir(parents=True)
            lock.write_text(
                '[[package]]\nname = "ratio-lang"\n'
                f'source = "git+{prep.RATIO_URL}?rev={NEW}#{NEW}"\n'
            )
            prep.verify_lock(lock, TAG, NEW)
            lock.write_text(lock.read_text().replace(NEW, OLD))
            with self.assertRaises(ValueError):
                prep.verify_lock(lock, TAG, NEW)


class Publication(unittest.TestCase):
    def test_declined_release_and_unrelated_branches(self) -> None:
        for responses, expected in (
            (["", "1"], True),
            ([f"chore/sync-doctrine-{OLD}\t12", "0"], False),
            (["chore/sync-ratio-not-a-release\t15", "0"], False),
        ):
            with patch.object(publish, "output", side_effect=responses):
                self.assertEqual(publish.existing_request("ratio", "branch"), expected)

    def test_both_updates_stay_drafts_and_require_security(self) -> None:
        url = f"https://github.com/{publish.APP}/pull/17"
        for dep in ("ratio", "doctrine"):
            with self.subTest(dep=dep), patch.object(
                subprocess, "check_output", return_value=url
            ) as command, patch.object(
                publish, "output", side_effect=["other", "", "other\nsecurity"]
            ) as api:
                publish.open_request(dep, TAG, NEW, "Update", "branch")
                self.assertIn("--draft", command.call_args.args[0])
                body = command.call_args.kwargs["input"]
                self.assertIn("security label", body)
                self.assertEqual("baseline_sha256" in body, dep == "ratio")
                self.assertIn(f"repos/{publish.APP}/issues/17/labels", api.call_args_list[1].args)
                self.assertIn("labels[]=security", api.call_args_list[1].args)

    def test_partial_label_failure_repairs_existing_draft(self) -> None:
        active = f"chore/sync-ratio-{OLD}\t17"
        with patch.object(publish, "output", side_effect=[active, "", "", "other"]):
            with self.assertRaises(ValueError):
                publish.existing_request("ratio", "branch")
        with patch.object(publish, "output", side_effect=[active, "", "", "security"]):
            self.assertTrue(publish.existing_request("ratio", "branch"))
        with patch.object(publish, "output", side_effect=[active, "security"]) as api:
            self.assertTrue(publish.existing_request("ratio", "branch"))
            self.assertEqual(api.call_count, 2)

    def test_reject_partial_or_unrelated_changes(self) -> None:
        paths = {*prep.RATIO_FILES, Path("changelog.d/sync-ratio.md")}
        publish.check_paths("ratio", paths)
        with self.assertRaises(ValueError):
            publish.check_paths("ratio", paths - {prep.LOCKS[-1]})
        with self.assertRaises(ValueError):
            publish.check_paths("ratio", paths | {Path(".github/workflows/ci.yml")})

    def test_policy_patch_only_changes_index_and_requires_expected_pin(self) -> None:
        with tempfile.TemporaryDirectory() as root, chdir(root):
            subprocess.run(["git", "init", "-q"], check=True)
            pin = prep.SNAPSHOT / "PINNED"
            pin.parent.mkdir(parents=True)
            pin.write_text(NEW + "\n")
            fragment = Path("changelog.d/sync-doctrine.md")
            fragment.parent.mkdir()
            fragment.write_text("Update\n")
            subprocess.run(["git", "add", "--", pin, fragment], check=True)
            diff = subprocess.check_output(["git", "diff", "--cached", "--binary", "--full-index"])
            directory = Path(root)
            (directory / "update.patch").write_bytes(diff)
            pin.write_text(OLD + "\n")
            for revision in (OLD, NEW):
                subprocess.run(["git", "read-tree", "--empty"], check=True)
                if revision == NEW:
                    publish.stage_patch("doctrine", directory, revision)
                else:
                    with self.assertRaises(ValueError):
                        publish.stage_patch("doctrine", directory, revision)
            self.assertEqual(pin.read_text(), OLD + "\n")
            self.assertEqual(prep.output("git", "show", f":{pin}"), NEW)


if __name__ == "__main__":
    unittest.main()
