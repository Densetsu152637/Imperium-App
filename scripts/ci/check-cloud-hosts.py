#!/usr/bin/env python3
"""Fail on an Imperium Cloud host named outside the code that owns it.

The key is sent only to the built-in host, so the host has one definition
(crates/imperium-api/src/cloud_host.rs) and the portal's lives in crates/imperium-core/src/cloud/.
Tests (a `tests` or `test` folder, or what follows `#[cfg(test)]` in a Rust file) may name it.
Usage: check-cloud-hosts.py [root]
"""

import os
import re
import sys
from pathlib import Path

HOST = re.compile(r"imperium-?cloud\.[a-z]|\bcloud\.imperium\.[a-z]", re.IGNORECASE)
SCANNED = ("apps", "crates", "packages", "python", "scripts")
SUFFIXES = {".rs", ".ts", ".tsx", ".js", ".mjs", ".cjs", ".json", ".toml", ".py", ".sh", ".html"}
SKIP_DIRS = {".git", "node_modules", "target", "dist", "tests", "test"}
ALLOWED = ("crates/imperium-api/src/cloud_host.rs", "crates/imperium-core/src/cloud/", "scripts/ci/")


def violations(root: Path):
    for top in SCANNED:
        for folder, folders, files in os.walk(root / top):
            folders[:] = [name for name in folders if name not in SKIP_DIRS]
            for name in files:
                path = Path(folder) / name
                relative = path.relative_to(root).as_posix()
                if path.suffix not in SUFFIXES or relative.startswith(ALLOWED):
                    continue
                text = path.read_text(encoding="utf-8", errors="replace")
                if path.suffix == ".rs":
                    text = text.split("#[cfg(test)]", 1)[0]
                for number, line in enumerate(text.splitlines(), 1):
                    if HOST.search(line):
                        yield f"{relative}:{number}"


def main() -> int:
    root = Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve()
    found = list(violations(root))
    for place in found:
        print(f"{place}: names an Imperium Cloud host; use imperium_api::cloud_host", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
