#!/usr/bin/env python3
"""Proves that scripts/check-rust.sh's test stages run exactly the enabled tests.

`check-test-inventory.py N` lists, after the workspace's tests are built:
  - what `cargo test --workspace` runs: every test program's own list, ignored tests left out;
  - what the N nextest partitions select, plus imperium-protocol's own `cargo test`.
The two must be equal, every test once. The programs with `harness = false` cannot be listed, so
both sides leave them to `cargo test --test <name>` and this checks that there are exactly those.
Doc tests run by the same `cargo test --doc` as before; their number is printed.
"""

import collections
import json
import os
import re
import subprocess
import sys

# Kept equal to check-rust.sh's: (package directory, test target).
OWN_MAIN = {("imperium-core", "terminal"), ("imperium-local", "held_exec"), ("imperium-local", "unit_ledger")}
FILTER = (
    "not (package(imperium-protocol) | binary_id(imperium-core::terminal) | "
    "binary_id(imperium-local::held_exec) | binary_id(imperium-local::unit_ledger))"
)
PROTOCOL = "imperium-protocol"
PHONE_PACKAGES = ("imperium-phone", "imperium-phone-link", "imperium-phone-harness", "imperium-remote-client")


def selection(phone):
    """The package list and nextest filter used by check-rust.sh."""
    workspace = ["--workspace"]
    if phone:
        return workspace, FILTER
    for package in PHONE_PACKAGES:
        workspace.extend(["--exclude", package])
    return workspace, FILTER + " and not test(/^phone(_pair)?::/)"


def enabled(package, name, phone):
    # Protocol exports always run under cargo test, including phone bindings.
    return phone or package == PROTOCOL or not name.startswith(("phone::", "phone_pair::"))


def output(args, cwd=None):
    return subprocess.run(args, cwd=cwd, check=True, stdout=subprocess.PIPE).stdout.decode("utf-8")


def test_programs(selection):
    """(package directory, target name, executable) of each test program cargo builds."""
    messages = output(["cargo", "test", "--locked", "--no-run", "--message-format=json", *selection])
    for line in messages.splitlines():
        message = json.loads(line)
        if message.get("reason") != "compiler-artifact" or not message["profile"]["test"]:
            continue
        if message.get("executable"):
            package = os.path.basename(os.path.dirname(message["manifest_path"]))
            yield package, message["target"]["name"], message["executable"]


def listed(executable, cwd):
    def names(*extra):
        text = output([executable, "--list", "--format", "terse", *extra], cwd)
        return collections.Counter(line[: -len(": test")] for line in text.splitlines() if line.endswith(": test"))

    return names() - names("--ignored")


def selected(listing):
    """(program file, test) of each test a `cargo nextest list --message-format json` selects."""
    for suite in listing["rust-suites"].values():
        for name, case in suite.get("testcases", {}).items():
            if case["filter-match"]["status"] == "matches" and not case["ignored"]:
                yield os.path.basename(suite["binary-path"]), name


def compare(today, run):
    """The complaints about two multisets of (program, test): empty when they are equal."""
    problems = [f"not run: {program} {name}" for program, name in sorted((today - run).elements())]
    problems += [f"run but not one of cargo test's, or twice: {program} {name}" for program, name in sorted((run - today).elements())]
    if not today:
        problems.append("cargo test lists no test at all")
    return problems


def harness_false_targets(root="."):
    count = 0
    for top in ("crates", "apps", "tools"):
        for folder, _, files in os.walk(os.path.join(root, top)):
            if "fixtures" in folder or "node_modules" in folder or "Cargo.toml" not in files:
                continue
            with open(os.path.join(folder, "Cargo.toml"), encoding="utf-8") as manifest:
                count += len(re.findall(r"^harness\s*=\s*false", manifest.read(), re.M))
    return count


def undeclared_modules(root="."):
    """Files under a crate's tests/it that no `mod` line compiles: their tests never run, and
    neither side of the comparison below lists them."""
    found = []
    crates = os.path.join(root, "crates")
    for crate in sorted(os.listdir(crates)):
        top = os.path.join(crates, crate, "tests", "it")
        for folder, _, files in os.walk(top):
            # The file whose `mod` lines declare this folder's files.
            owners = [os.path.join(top, "main.rs")] if folder == top else [
                os.path.join(folder, "mod.rs"), folder + ".rs"]
            declared = set()
            for owner in owners:
                if os.path.isfile(owner):
                    with open(owner, encoding="utf-8") as source:
                        declared |= set(re.findall(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?mod\s+(\w+)\s*;",
                                                   source.read(), re.M))
            for file in sorted(files):
                stem, extension = os.path.splitext(file)
                root_file = file == "mod.rs" or (folder == top and file == "main.rs")
                if extension == ".rs" and not root_file and stem not in declared:
                    found.append(os.path.relpath(os.path.join(folder, file), root))
    return found


def main(shards):
    root = os.getcwd()
    phone = os.environ.get("IMPERIUM_PHONE_TESTS") == "true"
    workspace, test_filter = selection(phone)
    today, protocol_today, own_main = collections.Counter(), collections.Counter(), set()
    for package, target, executable in test_programs(workspace):
        if (package, target) in OWN_MAIN:
            own_main.add((package, target))
            continue
        for name, n in listed(executable, root).items():
            if not enabled(package, name, phone):
                continue
            if package == PROTOCOL:
                protocol_today[(target, name)] += n
            else:
                today[(os.path.basename(executable), name)] += n

    run, sizes = collections.Counter(), []
    for shard in range(1, shards + 1):
        listing = output(["cargo", "nextest", "list", *workspace, "--locked", "-E", test_filter,
                          "--partition", f"hash:{shard}/{shards}", "--message-format", "json"])
        part = collections.Counter(selected(json.loads(listing)))
        sizes.append(sum(part.values()))
        run += part

    protocol_run = collections.Counter()
    for _, target, executable in test_programs(["-p", PROTOCOL]):
        for name, n in listed(executable, root).items():
            protocol_run[(target, name)] += n

    problems = compare(today, run) + compare(protocol_today, protocol_run)
    problems += [f"not compiled, no `mod` line declares it: {file}" for file in undeclared_modules()]
    missing = OWN_MAIN - own_main
    # held_exec and unit_ledger hold no test off Linux, but are built everywhere.
    if missing:
        problems.append(f"not built: {sorted(missing)}")
    if harness_false_targets() != len(OWN_MAIN):
        problems.append("a `harness = false` target was added or removed: update OWN_MAIN and check-rust.sh")

    docs = output(["cargo", "test", *workspace, "--locked", "--doc", "--", "--list", "--format", "terse"])
    doc_count = sum(line.endswith(": test") for line in docs.splitlines())
    print(f"cargo test: {sum(today.values()) + sum(protocol_today.values())} tests; "
          f"nextest partitions: {' + '.join(map(str, sizes))}; {PROTOCOL}: {sum(protocol_run.values())}; "
          f"own-main programs: {len(own_main)}; doc tests: {doc_count}")
    for problem in problems:
        print(f"::error::{problem}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(int(sys.argv[1])))
