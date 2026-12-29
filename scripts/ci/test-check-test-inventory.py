#!/usr/bin/env python3
"""Tests check-test-inventory.py's comparison and reading of a nextest list. Needs no cargo."""

import collections
import importlib.util
import os
import sys
import tempfile

path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check-test-inventory.py")
spec = importlib.util.spec_from_file_location("inventory", path)
inventory = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inventory)


assert inventory.selection(True) == (["--workspace"], inventory.FILTER)
workspace, test_filter = inventory.selection(False)
assert "imperium-phone" in workspace and "imperium-remote-client" in workspace
assert "imperium-core" not in workspace and "imperium-remote-proto" not in workspace
assert "test(/^phone(_pair)?::/)" in test_filter
assert not inventory.enabled("imperium-core", "phone::pair", False)
assert not inventory.enabled("src-tauri", "phone_pair::tests::pair", False)
assert inventory.enabled("imperium-core", "phone::pair", True)
assert inventory.enabled("imperium-protocol", "phone::binding", False)
assert inventory.enabled("imperium-core", "redaction_leaks::phone", False)


def case(status="matches", ignored=False):
    return {"ignored": ignored, "filter-match": {"status": status}}


listing = {"rust-suites": {"a::it": {"binary-path": "/t/it-1", "testcases": {
    "one": case(), "other_shard": case("mismatch"), "slow": case(ignored=True)}}, "skipped": {"binary-path": "/t/s"}}}
assert list(inventory.selected(listing)) == [("it-1", "one")]

today = collections.Counter({("it-1", "one"): 1, ("it-1", "two"): 1})
assert inventory.compare(today, collections.Counter(today)) == []
assert inventory.compare(today, collections.Counter({("it-1", "one"): 1})) == ["not run: it-1 two"]
assert len(inventory.compare(today, today + collections.Counter({("it-1", "one"): 1}))) == 1
assert inventory.compare(collections.Counter(), collections.Counter()) != []
assert inventory.harness_false_targets(os.path.join(os.path.dirname(path), "..", "..")) == len(inventory.OWN_MAIN)
# A file of a merged test program without its `mod` line is never compiled, so neither side lists it.
with tempfile.TemporaryDirectory() as tree:
    it = os.path.join(tree, "crates", "c", "tests", "it")
    os.makedirs(os.path.join(it, "nested"))
    for name, text in {"main.rs": "mod declared;\nmod nested;\n// mod commented;\n", "declared.rs": "",
                       "commented.rs": "", "forgotten.rs": "", "nested.rs": "mod inner;\n",
                       "nested/inner.rs": "", "nested/lost.rs": ""}.items():
        with open(os.path.join(it, name), "w", encoding="utf-8") as file:
            file.write(text)
    found = sorted(path.replace(os.sep, "/") for path in inventory.undeclared_modules(tree))
    assert found == ["crates/c/tests/it/commented.rs", "crates/c/tests/it/forgotten.rs",
                     "crates/c/tests/it/nested/lost.rs"], found
assert inventory.undeclared_modules(os.path.join(os.path.dirname(path), "..", "..")) == []
print("ok")
sys.exit(0)
