#!/usr/bin/env python3
"""Tests check-test-inventory.py's comparison and reading of a nextest list. Needs no cargo."""

import collections
import importlib.util
import os
import sys

path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check-test-inventory.py")
spec = importlib.util.spec_from_file_location("inventory", path)
inventory = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inventory)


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
print("ok")
sys.exit(0)
