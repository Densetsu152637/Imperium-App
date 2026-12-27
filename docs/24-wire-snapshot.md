# Wire snapshots and replay

`imperium_core::wire_snapshot` is the one way a project leaves this computer as git objects, and
the one way another computer's commits come back. It has no dependency on the machine pool; the
pool and session move are its callers.

## Taking a snapshot

`take(&Request)` writes a git bundle and returns a `Snapshot`.

- Wire commits carry none of the repository's history. The first holds HEAD's files; with
  `Source::WorkingTree` a second one holds the uncommitted and untracked files. Ignored files are
  never included. Author, committer and dates are fixed, so the same input gives the same ids.
- `previous` names an earlier wire commit the receiver holds; the bundle then needs it.
- `namespace` (under `refs/imperium/` or `refs/pool/`) and `message` are the caller's. The head is
  `<namespace>/head`. The message leaves the computer.
- Left out, each with a reason: credential files by name and the caller's `guarded` paths, files
  and names with a certain secret or known value, files that only look as if they hold one,
  binary files, links leading out, unsafe names, submodules and files over the size limit. `keep`
  adds back only the "looks like a secret" and binary ones.
- `known` answers whether bytes hold a stored secret. A daemon caller passes the session export's
  final-scan known set.
- The written bundle is scanned again whole (`pack_scan::scan_bundle`). A hit, or a bundle over
  the limit, deletes the bundle and fails.

## Replaying what comes back

`replay(&ReplayRequest)` applies each returned commit's own changes onto `Snapshot::base`, so
left-out files keep their contents. Pass the snapshot's commit, base and left-out paths. The whole
bundle is refused, with nothing written, for a merge, a change to a left-out path, an unsafe name,
an outward link or a file that differs from what was sent. Changes to `.gitattributes`,
`.lfsconfig` or `.gitmodules` return `Replayed::Held` until the user accepts them. The result is
kept at `<namespace>/result`; no branch is moved.

With `Source::WorkingTree`, replay applies to HEAD, so a returned change to a file that had
uncommitted edits is refused.

A folder that is not a git repository is not handled here.

## Pool snapshots

`pool/snapshot.rs` builds what a task takes to a paired computer. A git project goes through
the snapshot above into a bundle whose head is under `refs/pool/`; a second one is made on the
wire commit the worker says it holds. A plain folder is committed to a throwaway repository,
goes through the same filters and scans and leaves as a tar of at most 200 MiB, without its
links. A folder inside a git repository is refused. The record of what each worker was sent is
in `<data>/pool/snapshots/`.

### On the worker

`pool/cache.rs` answers `pool.snapshot_have`, `pool.snapshot_put` and `pool.forget` from
`<data>/pool/cache/<peer>/`; a computer reaches only its own. Uploads come in order, in pieces
that fit one 256 KiB chunk, and are refused over `pool.worker.max_upload_mb` or while the computer
takes no work. Over `pool.worker.cache_max_mb` the sender's oldest project is evicted. A bundle is
unpacked with object checks in a repository of its own first: only files and links with names that
are safe on every system are taken. A tar may hold only plain files and folders with such names.

A checkout goes into an empty folder the caller names. A commit's task git folder is
`<data>/pool/git/<task>`, borrows the cache's objects, and is driven in git's pool mode: no system
or user configuration, no hooks, no fsmonitor, links written as plain files, bytes not converted.
