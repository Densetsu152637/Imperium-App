# push-watch

A Git hook that writes down what strict push rules would have decided for each push made by a program that Claude started. It refuses nothing, and this version has no setting that could make it refuse. Its log is the evidence for the owner's later decision whether to enforce. The [Git guard](../../hooks/README.md), which reads command text, works as before.

Nothing installs it by itself. The owner, or root on the owner's word, runs the setup command from the plugin root:

| Command | Effect |
| --- | --- |
| `node scripts/push-watch.mjs show` | prints exactly what install would change; changes nothing |
| `node scripts/push-watch.mjs install` | copies the hook and adds one entry to the global Git configuration |
| `node scripts/push-watch.mjs status` | installed, active, Git version, number of logged pushes |
| `node scripts/push-watch.mjs report [--all]` | counts, the pushes that strict rules would have refused, and the passes that are uncertain |
| `node scripts/push-watch.mjs undo` | takes the entry out and removes the hook files; the log stays |

## What install changes

One entry at the end of the file that `git config --global` writes to. In short:

```ini
[hook "doctrine-push-watch"]
	command = "<if CLAUDECODE is set and launch.sh exists: run it, discard its output; then end with success>"
	event = pre-push
```

`show` prints the full command. The entry is the whole definition and refers to no second configuration file, so Git reads its configuration as before when the watch's own files are missing, damaged or closed to the current user. The command names `push-watch/hook/launch.sh` in the plugin's data folder. Deleting that folder switches the hook off and breaks nothing.

The hook files are copies in the data folder, whose path does not contain a version: a plugin update neither moves nor changes them. After an update, `status` says when they differ from the plugin's, and `install` renews them without touching the configuration again.

The configuration is replaced the way Git does it, through a lock file and a rename. Before that, Git reads the new content, and the change is dropped if any other setting would differ. Undo restores the earlier bytes; settings that others added since stay. Without Node, `git config --global --remove-section hook.doctrine-push-watch` takes the entry out.

The data folder comes from `DOCTRINE_DATA_DIR` or `CLAUDE_PLUGIN_DATA`, else from the home folder. When Git still reads a definition of this hook that belongs to another data folder, `undo` and `status` name its file and path, say how to take it out, and end with exit code 1. `install` then adds nothing.

## What happens on a push

- **Git 2.54 or newer is needed**, the first version that runs hooks from its configuration. Install stops on an older one. An older Git beside it reads the entry, ignores the hook and works as before, unlogged.
- **Outside Claude** the hook ends at once: it tests `CLAUDECODE` and starts no program of its own.
- **The repository's own hooks still run**, after this one, with their own copy of the input, and their refusal counts. That covers `.git/hooks`, `core.hooksPath`, husky and Git LFS.
- **The push never fails because of the watch.** A missing Node or data folder, a full disk, a crash, or a hook file that is damaged or may not be read costs at most the log line. Other Git commands never start the hook. The Git queries share 4 seconds, contact no remote and fetch nothing; a judge that hangs is ended after 6 seconds. On the development computer a push took about 0.3 seconds longer inside Claude and 0.03 outside.

## The log

`push-watch/log/push.jsonl` in the plugin data folder, one JSON line per push. A full file is set aside and the newest few are kept, about 2.5 MB together.

| Field | Meaning |
| --- | --- |
| `time`, `repository` | when, and the name of the repository's main folder without its path |
| `remote` | the URL without user, password and query; a local folder keeps only its last name |
| `strict` | `pass` or `refuse`: what strict rules would have decided for the whole push |
| `grant` | `not-needed`, `matched` or `missing` |
| `refs` | up to 20 refs, refused and uncertain ones first, each with `ref`, `kind`, `strict` and `reason` |
| `refCount`, `refusedCount` | all refs of the push |

The kinds are `create`, `fast-forward`, `rewrite`, `delete`, `tag`, and `unknown` when the history could not be compared. A dry run is logged like a real push, because Git tells the hook no difference.

## The strict rules

A push passes when every ref creates or fast-forwards an ordinary branch. These would be refused:

| Reason | Refused |
| --- | --- |
| `protected-branch` | `main`, `master`, `experimental`, the remote's default branch, the branch in `init.defaultBranch` and those in `DOCTRINE_INTEGRATION_BRANCH`, in any letter case |
| `tag`, `deletes-a-ref`, `not-a-branch` | tags, deletions, and refs that are neither branch nor tag |
| `not-a-fast-forward`, `old-commit-missing` | rewritten history, and an old remote commit this copy does not have |
| `default-branch-unknown` | an update of an existing branch while the remote's default is unknown, except the branch the checkout follows (see below) |
| `history-not-compared` | the comparison failed, ran out of time, or came after the first 50 |

The branch the checkout follows passes while the remote's default is unknown, but it may be that default. Such a ref has the reason `followed-branch-default-unknown` instead of `ordinary-branch`, and `report` counts and lists these pushes apart from the refused ones. A branch that the push creates counts as ordinary, also when it is the first one of an empty remote.

A grant is a single-use file, valid for at most two minutes, that names session, remote, ref and commit. The log says whether grants would have covered every refused ref. **This version has nothing that writes grants**, so `missing` is expected everywhere, for root's own pushes to `main` too.

The rules are meant against mistakes. They are no defence against a program that sets out to avoid them.

## Tests

`node --test tests/push-watch` uses throwaway repositories, a throwaway home and configuration, and local remotes. Tests that need configured hooks are skipped, with the reason, on a Git older than 2.54.
