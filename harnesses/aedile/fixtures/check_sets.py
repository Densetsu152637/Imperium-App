#!/usr/bin/env python3
"""Check the Aedile set: at least 10 well-formed tasks, each check failing as given and passing
with the reference solution. Runs only the code committed in this folder."""

import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent / "scripts"))
import worker_eval  # noqa: E402


def check(path):
    task = worker_eval.load_task(path, "aedile")
    test = worker_eval.check_file(task)
    solution = task["expect"]["solution"]
    if set(solution) - set(task["files"]) or set(solution) & set(task["expect"]["files_unchanged"]):
        return "the solution must change only the task's own non-test files"
    for name, files, passes in (("as given", task["files"], False), ("solved", {**task["files"], **solution}, True)):
        with tempfile.TemporaryDirectory() as folder:
            workspace = Path(folder) / "workspace"
            worker_eval.build_workspace(workspace, files)
            if worker_eval.run_check(workspace, test) is not passes:
                return f"the check {'fails' if passes else 'passes'} {name}"
    return None


def main():
    paths = sorted(HERE.glob("*.json"))
    errors = [] if len(paths) >= 10 else [f"only {len(paths)} tasks, the set needs at least 10"]
    for path in paths:
        try:
            problem = check(path)
        except Exception as error:  # report every bad task, not only the first
            problem = f"{type(error).__name__}: {error}"
        if problem:
            errors.append(f"{path.name}: {problem}")
    for error in errors:
        print(error, file=sys.stderr)
    print(f"aedile set: {len(paths)} tasks, {len(errors)} errors")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
