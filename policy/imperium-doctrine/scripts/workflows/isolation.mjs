import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { basename, isAbsolute, join, relative } from 'node:path'
import { promisify } from 'node:util'
import { withoutGitLocation } from '../hooks/lib/hook-io.mjs'

const exec = promisify(execFile)
async function git(cwd, ...args) {
  const { stdout } = await exec('git', args, { cwd, env: withoutGitLocation(), windowsHide: true, maxBuffer: 8388608 })
  return stdout.trimEnd()
}

/** Create an isolated branch from an explicit local tracking ref. Never alter the caller's checkout. */
export async function openTree(cwd, storage, base = 'origin/main') {
  if (!storage || !isAbsolute(storage)) throw new Error('Set DOCTRINE_WORKTREE_ROOT to an absolute storage root')
  if (!/^[a-zA-Z0-9._-]+\/[a-zA-Z0-9._/-]+$/.test(base) || base.includes('..')) throw new Error('Invalid base')
  const repo = await git(cwd, 'rev-parse', '--show-toplevel')
  const sha = await git(cwd, 'rev-parse', '--verify', 'refs/remotes/' + base + '^{commit}')
  const branch = 'feat/doctrine-' + randomUUID()
  const path = join(storage, 'Git-Worktrees', basename(repo), branch)
  const rel = relative(repo, path)
  if (!isAbsolute(rel) && !rel.startsWith('..')) throw new Error('Storage must be outside the checkout')
  await git(cwd, 'worktree', 'add', '-b', branch, path, sha)
  return { path, branch, sha }
}

/** Snapshot the full tracked diff plus status and untracked filenames for independent reviewers. */
export async function inspectTree(tree, execute = git) {
  const status = await execute(tree.path, 'status', '--porcelain', '--untracked-files=all', '--ignored')
  const head = await execute(tree.path, 'rev-parse', 'HEAD')
  const diff = await execute(tree.path, 'diff', '--no-ext-diff', '--no-textconv', tree.sha)
  const untracked = status.split('\n').filter(line => line.startsWith('?? ')).map(line => line.slice(3))
  return { ...tree, status, head, diff, untracked }
}

/** Retain dirty or advanced trees for root, including those with ignored build output. */
export async function finishTree(cwd, tree, execute = git) {
  const snapshot = await inspectTree(tree, execute)
  const retained = Boolean(snapshot.status || snapshot.head !== tree.sha)
  if (!retained) await execute(cwd, 'worktree', 'remove', tree.path)
  return { ...snapshot, retained }
}
