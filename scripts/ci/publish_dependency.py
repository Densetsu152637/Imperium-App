"""Publish a reviewed-path patch from the read-only dependency job."""

import argparse
import os
import re
import subprocess
from pathlib import Path

from prepare_dependency import RATIO_FILES, REPOS, REV, SNAPSHOT, output, release, sha, version

APP = "Densetsu152637/Imperium-App"


def ensure_security(number: int) -> None:
    """Add the security label without replacing labels or approving the PR."""
    read = ("gh", "api", f"repos/{APP}/pulls/{number}", "--jq", ".labels[].name")
    if "security" in output(*read).splitlines():
        return
    output(
        "gh", "api", "--method", "POST", f"repos/{APP}/issues/{number}/labels",
        "-F", "labels[]=security", "--silent",
    )
    if "security" not in output(*read).splitlines():
        raise ValueError(f"PR #{number} still lacks security. Keep it in draft and rerun.")


def existing_request(dep: str, branch: str) -> bool:
    """Repair interrupted labeling before considering any new or declined release."""
    pulls = f"repos/{APP}/pulls"
    heads = output(
        "gh", "api", "--paginate", f"{pulls}?state=open&base=experimental&per_page=100",
        "--jq", '.[] | select(.head.repo.full_name == "Densetsu152637/Imperium-App") '
        '| [.head.ref, .number] | @tsv',
    )
    for record in heads.splitlines():
        ref, number = record.split("\t")
        if re.fullmatch(f"chore/sync-{dep}-[a-f0-9]{{40}}", ref):
            ensure_security(int(number))
            return True
    return bool(int(output(
        "gh", "api", f"{pulls}?state=all&head=Densetsu152637:{branch}", "--jq", "length"
    )))


def check_paths(dep: str, paths: set[Path]) -> None:
    """Refuse incomplete updates or edits outside this dependency's files."""
    fragment = Path(f"changelog.d/sync-{dep}.md")
    if dep == "ratio":
        valid = paths == {*RATIO_FILES, fragment}
    else:
        valid = {SNAPSHOT / "PINNED", fragment} <= paths and all(
            p == fragment or SNAPSHOT in p.parents for p in paths
        )
    if not valid:
        raise ValueError("Unexpected dependency patch paths")


def stage_patch(dep: str, directory: Path, target: str) -> None:
    """Keep upstream content out of the publishing runner's working files."""
    subprocess.run(
        ["git", "apply", "--cached", "--whitespace=nowarn", directory / "update.patch"],
        check=True,
    )
    diff = subprocess.check_output(["git", "diff", "--cached", "--no-renames", "--name-only", "-z"])
    check_paths(dep, {Path(name.decode()) for name in diff.split(b"\0") if name})
    modes = output("git", "diff", "--cached", "--no-renames", "--raw")
    if any(row.split()[1] not in {"100644", "100755", "000000"} for row in modes.splitlines()):
        raise ValueError("Dependency updates cannot add links or submodules")
    pin = REV if dep == "ratio" else SNAPSHOT / "PINNED"
    if output("git", "show", f":{pin}").splitlines()[0] != target:
        raise ValueError("Patch does not match the requested release")


def publish(dep: str, directory: Path) -> None:
    """Create a release branch without force and request human review."""
    if (directory / "unchanged").is_file():
        print(f"{dep}: no newer release.")
        return
    tag, target = (directory / "release").read_text().splitlines()
    version(tag)
    sha(target)
    branch = f"chore/sync-{dep}-{target}"
    if existing_request(dep, branch):
        print(f"{dep}: proposal exists or was already considered.")
        return
    repo = REPOS[dep]
    if release(repo) != (tag, target):
        raise ValueError("Upstream release changed during preparation")
    if output("gh", "api", f"repos/{APP}/commits/experimental", "--jq", ".sha") != output(
        "git", "rev-parse", "HEAD"
    ):
        raise ValueError("experimental moved. Rerun from its latest commit.")
    stage_patch(dep, directory, target)
    title = f"chore(deps): update {repo.split('/')[1]} to {tag}"
    # Same tree + same base gives the same object on retry if PR creation failed.
    date = output("git", "show", "-s", "--format=%cI", "HEAD")
    commit = subprocess.check_output(
        ["git", "commit-tree", output("git", "write-tree"), "-p", "HEAD"],
        text=True, input=title + "\n",
        env={**os.environ, "GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date},
    ).strip()
    subprocess.run(["gh", "auth", "setup-git", "--hostname", "github.com"], check=True)
    subprocess.run(["git", "push", "origin", f"{sha(commit)}:refs/heads/{branch}"], check=True)
    open_request(dep, tag, target, title, branch)


def open_request(dep: str, tag: str, target: str, title: str, branch: str) -> None:
    """Leave full CI to a human ready-for-review event after checking the label."""
    repo = REPOS[dep]
    notice = ""
    if dep == "ratio":
        notice = (
            "**Draft: refresh stop_review evidence before review.** "
            "The old baseline does not cover this Ratio revision. "
            "Reconsider the cases, refresh baseline.json (ratio_version and ratio_revision), "
            "and verify outcomes.json including baseline_sha256 with a fresh hosted replay. "
            "Keep original evidence in history. Do not relabel an old run. "
            f"[Replay guide](https://github.com/{APP}/blob/experimental/"
            "crates/imperium-engine/tests/it/stop_review/README.md)\n\n"
        )
    body = notice + (
        "**Verify the security label before manually marking this draft ready.** "
        "Require hosted Windows and Linux checks on the latest commit. "
        "If labeling failed, leave the draft open and rerun the sync.\n\n"
        f"## Summary\n\nUpdate [{repo} {tag}](https://github.com/{repo}/releases/tag/{tag}) "
        f"at `{target}`.\n\n## Behaviour\n\nRefresh the coordinated {dep} pins.\n\n"
        "## Validation\n\nGeneration checks completed. Require hosted CI and human review before merge. "
        "Approve pending workflow runs when prompted.\n\n## Documentation\n\nChangelog updated.\n\n"
        "## Remaining work and risks\n\nInspect compatibility and any policy changes.\n\n"
        "Rollback by closing this draft or reverting the complete update through a PR.\n\n"
        "## Defect classes\n\nPin drift, dependency regressions and supply chain changes."
    )
    url = subprocess.check_output(
        ["gh", "pr", "create", "--repo", APP, "--base", "experimental", "--head", branch,
         "--title", title, "--body-file", "-", "--draft"],
        input=body, text=True,
    ).strip()
    print(url)
    match = re.fullmatch(rf"https://github\.com/{APP}/pull/([0-9]+)", url)
    if not match:
        raise ValueError("Unexpected PR URL. Verify the draft before marking it ready.")
    ensure_security(int(match[1]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dependency", choices=REPOS)
    args = parser.parse_args()
    publish(args.dependency, Path(os.environ["RUNNER_TEMP"]) / "update")
