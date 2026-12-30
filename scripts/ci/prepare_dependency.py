"""Prepare an App pin update from the latest stable upstream GitHub release."""

import argparse
import os
import re
import subprocess
import tempfile
import tomllib
from pathlib import Path

REPOS = {"ratio": "Densetsu152637/Ratio", "doctrine": "Densetsu152637/Imperium-Doctrine"}
# This one App snapshot came from a side branch. Its sole unmerged patch was
# cherry-picked as 551bbd935cd7d23938326cc08075eaa7bf8af503 before Doctrine v0.25.1.
LEGACY_DOCTRINE_PIN = "2e09070d04a1d44a86f6749c51515a44e64c3062"
DOCTRINE_0251 = "2432e68a408e3e436311261e9894af2303ae8a54"
SNAPSHOT = Path("policy/imperium-doctrine")
REV = Path("harnesses/RATIO_REV")
ENGINE = Path("crates/imperium-engine/Cargo.toml")
DRIVER = Path("harnesses/driver/Cargo.toml")
LICTOR = Path("extensions/lictor/profile/Cargo.toml")
LOCKS = (Path("Cargo.lock"), DRIVER.with_name("Cargo.lock"), LICTOR.parents[1] / "Cargo.lock")
RATIO_FILES = (REV, ENGINE, DRIVER, LICTOR, *LOCKS)
RATIO_URL = f"https://github.com/{REPOS['ratio']}"


def output(*args: str) -> str:
    """Read one command's output and propagate failures."""
    return subprocess.check_output(args, text=True).strip()


def sha(value: str) -> str:
    """Reject abbreviated or symbolic revisions."""
    if not re.fullmatch("[a-f0-9]{40}", value):
        raise ValueError("Expected a full commit SHA")
    return value


def version(tag: str) -> tuple[int, ...]:
    """Allow only stable release tags."""
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("Expected a stable vX.Y.Z release")
    return tuple(map(int, tag[1:].split(".")))


def release(repo: str) -> tuple[str, str]:
    """Resolve the published tag to a commit, including annotated tags."""
    tag = output("gh", "api", f"repos/{repo}/releases/latest", "--jq", ".tag_name")
    version(tag)
    ref = f"refs/tags/{tag}"
    peeled = ref + "^{}"
    refs = output("git", "ls-remote", f"https://github.com/{repo}", ref, peeled)
    targets = {name: commit for commit, name in (line.split() for line in refs.splitlines())}
    return tag, sha(targets.get(peeled, targets[ref]))


def should_advance(repo: str, current: str, target: str) -> bool:
    """Never replace an experimental pin with an older or divergent release."""
    if current == target:
        return False
    if repo == REPOS["doctrine"] and current == LEGACY_DOCTRINE_PIN:
        if target == DOCTRINE_0251:
            return True
        current = DOCTRINE_0251
    comparison = f"repos/{repo}/compare/{sha(current)}...{sha(target)}"
    status = output("gh", "api", comparison, "--jq", ".status")
    if status == "behind":
        print("Current pin is ahead of the latest release.")
        return False
    if status != "ahead":
        raise ValueError("Release does not descend from the current pin. Review manually.")
    return True


def rewrite_manifest(path: Path, current: str, tag: str, target: str) -> None:
    """Advance only known Ratio records, preserving the rest of the manifest."""
    original = path.read_text()
    expected = 2 if path == ENGINE else 1
    pattern = re.escape(f'git = "{RATIO_URL}", ') + r'(tag|rev) = "([^"]+)"'
    pins = re.findall(pattern, original)
    if len(pins) != expected or len(set(pins)) != 1:
        raise ValueError(f"Unexpected Ratio dependency records in {path}")
    kind, value = pins[0]
    if kind == "rev" and value != current:
        raise ValueError(f"Independent Ratio revision in {path} requires review")
    if kind == "tag" and (path != ENGINE or version(tag) <= version(value)):
        raise ValueError(f"Refusing non-advancing Ratio tag in {path}")
    pin = f'tag = "{tag}"' if path == ENGINE else f'rev = "{target}"'
    path.write_text(re.sub(pattern, f'git = "{RATIO_URL}", {pin}', original))


def verify_lock(lock: Path, tag: str, target: str) -> None:
    """Check the source of every Ratio package including the separate Lictor workspace."""
    query = f"tag={tag}" if lock == LOCKS[0] else f"rev={target}"
    expected = f"git+{RATIO_URL}?{query}#{target}"
    packages = tomllib.loads(lock.read_text())["package"]
    sources = {p["source"] for p in packages if p["name"].startswith("ratio-")}
    if sources != {expected}:
        raise ValueError(f"Unexpected Ratio sources in {lock}")


def prepare_ratio(current: str, tag: str, target: str) -> None:
    """Resolve the three workspaces without building dependency code."""
    for lock in LOCKS:
        sources = tomllib.loads(lock.read_text())["package"]
        revisions = {p["source"].split("#")[-1] for p in sources if p["name"].startswith("ratio-")}
        if revisions != {current}:
            raise ValueError(f"Independent Ratio revision in {lock} requires review")
    for manifest in (ENGINE, DRIVER, LICTOR):
        rewrite_manifest(manifest, current, tag, target)
    REV.write_text(target + "\n")
    for lock in LOCKS:
        manifest = str(lock.with_name("Cargo.toml"))
        subprocess.run(["cargo", "update", "--workspace", "--manifest-path", manifest], check=True)
        verify_lock(lock, tag, target)
    subprocess.run(["bash", "scripts/ci/check-ratio-pin.sh"], check=True)
    subprocess.run(["git", "add", "--", *RATIO_FILES], check=True)


def prepare_doctrine(target: str) -> None:
    """Reproduce the existing snapshot and bundle gate from the immutable commit."""
    with tempfile.TemporaryDirectory() as source:
        url = f"https://github.com/{REPOS['doctrine']}"
        subprocess.run(["git", "init", "-q", source], check=True)
        subprocess.run(["git", "-C", source, "fetch", "--depth=1", url, target], check=True)
        subprocess.run(["bash", "scripts/pin-doctrine.sh", source, target], check=True)
        subprocess.run(["git", "add", "--force", "--all", "--", SNAPSHOT], check=True)
        subprocess.run(["bash", "scripts/ci/check-doctrine-pack.sh", source], check=True)


def prepare(dep: str, directory: Path) -> None:
    """Produce a patch for a clean publication job, or an explicit no-op."""
    directory.mkdir()
    repo = REPOS[dep]
    tag, target = release(repo)
    path = REV if dep == "ratio" else SNAPSHOT / "PINNED"
    current = sha(path.read_text().splitlines()[0])
    print(f"{repo}: {current} -> {tag} ({target})")
    if not should_advance(repo, current, target):
        (directory / "unchanged").touch()
        return
    if dep == "ratio":
        prepare_ratio(current, tag, target)
    else:
        prepare_doctrine(target)
    fragment = Path(f"changelog.d/sync-{dep}.md")
    with fragment.open("a") as stream:
        if stream.tell() == 0:
            stream.write("---\nsection: Changed\n---\n\n")
        stream.write(f"- Updated {repo.split('/')[1]} to {tag}.\n")
    subprocess.run(["git", "add", "--", fragment], check=True)
    patch = subprocess.check_output(["git", "diff", "--cached", "--binary", "--full-index"])
    (directory / "update.patch").write_bytes(patch)
    (directory / "release").write_text(f"{tag}\n{target}\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dependency", choices=REPOS)
    args = parser.parse_args()
    prepare(args.dependency, Path(os.environ["RUNNER_TEMP"]) / "update")
