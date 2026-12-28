#!/usr/bin/env bash
# Fails when a change alters what the Kani proofs take for granted: the `kani::unwind`,
# `kani::assume`, `kani::stub` and `kani::stub_verified` constructs, and `use` lines naming kani.
# A reviewer accepts such a change with the pull request label `kani-review` (KANI_REVIEW=true).
#
# Each construct is read whole, over as many lines as it takes, without comments and layout, and
# compared together with the name of its function: moving a harness to another file changes
# nothing, moving a bound to another harness does. ci.yml runs the base branch's copy of this file,
# so a pull request cannot edit its own check. Anything that cannot be read fails the check.
#
# Usage, in the repository: kani-guard.sh <base-commit> [head-commit, HEAD by default]
set -euo pipefail

base="${1:?usage: kani-guard.sh <base-commit> [head-commit]}"
head="${2:-HEAD}"

exec python3 - "$base" "$head" "${KANI_REVIEW:-false}" <<'PYTHON'
import collections
import re
import subprocess
import sys

TOKEN = re.compile(
    r"""(?P<skip>\s+|//[^\n]*)
    |(?P<block>/\*)
    |(?P<token>
        (?:br|cr|r)(?P<hashes>\#*)".*?"(?P=hashes)
      | [bc]?"(?:\\.|[^"\\])*"
      | b?'(?:\\(?:u\{[^}]*\}|x..|.)|[^'\\\n])'
      | \w+ | :: | .)""",
    re.VERBOSE | re.DOTALL,
)
NAMES = {"unwind", "assume", "stub", "stub_verified"}
OPEN, CLOSE = {"(", "[", "{"}, {")", "]", "}"}


def git(*args, allowed=(0,)):
    done = subprocess.run(["git", *args], capture_output=True)
    if done.returncode not in allowed:
        sys.exit(f"::error::git {args[0]} failed: {done.stderr.decode(errors='replace')}")
    return done.stdout.decode(errors="replace")


def tokens(text):
    found, at = [], 0
    while at < len(text):
        match = TOKEN.match(text, at)
        at = match.end()
        if match["block"]:
            depth = 1
            while depth:
                edge = re.compile(r"/\*|\*/").search(text, at)
                if not edge:
                    break
                depth += 1 if edge[0] == "/*" else -1
                at = edge.end()
        elif match["token"]:
            found.append(match["token"])
    return found


def joined(part):
    # rustfmt adds a trailing comma when it breaks a list over lines.
    return " ".join(
        t for i, t in enumerate(part) if not (t == "," and i + 1 < len(part) and part[i + 1] in CLOSE)
    )


def constructs(path, text):
    words = tokens(text)
    functions = [(i, words[i + 1]) for i, w in enumerate(words[:-1]) if w == "fn"]
    for at, word in enumerate(words):
        if word == "use":
            end = words.index(";", at) if ";" in words[at:] else len(words)
            if "kani" in words[at:end]:
                yield f"{joined(words[at:end])}"
            continue
        if words[at : at + 2] != ["kani", "::"] or at + 2 >= len(words) or words[at + 2] not in NAMES:
            continue
        depth, end = 0, at + 3
        while end < len(words):
            depth += (words[end] in OPEN) - (words[end] in CLOSE)
            if depth <= 0:
                break
            end += 1
        if end >= len(words):
            sys.exit(f"::error::{path}: a kani::{words[at + 2]} that does not end")
        # An assumption belongs to the function around it, an attribute to the one below.
        if words[at + 2] == "assume":
            owner = next((name for i, name in reversed(functions) if i < at), "?")
        else:
            owner = next((name for i, name in functions if i > at), "?")
        yield f"{owner}: {joined(words[at : end + 1])}"


def read(revision):
    git("rev-parse", "--verify", "--quiet", f"{revision}^{{commit}}")
    # git grep exits with 1 when nothing matches.
    listed = git("grep", "-z", "-l", "-F", "kani", revision, "--", "*.rs", allowed=(0, 1))
    found = collections.Counter()
    for entry in filter(None, listed.split("\0")):
        path = entry[len(revision) + 1 :]
        found.update(constructs(path, git("show", f"{revision}:{path}")))
    return found


base, head, reviewed = sys.argv[1:]
before, after = read(base), read(head)
changes = [f"- {c}" for c in sorted((before - after).elements())]
changes += [f"+ {c}" for c in sorted((after - before).elements())]
if not changes:
    print("Kani bounds, assumptions and stubs are those of the base.")
    sys.exit(0)
print("\n".join(changes))
if reviewed == "true":
    print("::notice::Kani bounds, assumptions or stubs changed; accepted by the label kani-review.")
    sys.exit(0)
print("::error::Kani bounds, assumptions or stubs differ from the base. They decide what the proofs "
      "cover: ask for review and the label kani-review.")
sys.exit(1)
PYTHON
