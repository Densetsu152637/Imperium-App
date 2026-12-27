#!/usr/bin/env node
import { readdir, readFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'
import { checkOrchestration, listOrchestrations, loadOrchestration } from '../orchestrations/contracts.mjs'
import { settle } from '../orchestrations/runtime.mjs'
import { settings } from './profiles.mjs'
import { runPortable, script } from './runner.mjs'

const root = fileURLToPath(new URL('../../', import.meta.url))
const usage = `node scripts/workflows/run.mjs <name> --host <id> --args <json> [--budget N] [--print-plan]
Backends: codex, antigravity, gemini-cli (Antigravity tiers), procedure, fake.
Use --backend fake --all to check goldens and load every trusted script offline.
Set "replyFormat":"ratio-strict-v1" in --args for a mirrored workflow.
Strict replies are available with --backend fake or --backend antigravity.
Use --print-plan to preview argv along the fixture path without launching children.
Live runs use host credentials and may spend money. No resume or progress UI.
DOCTRINE_TIERS overrides ~/.config/doctrine/tiers.json. Isolation needs DOCTRINE_WORKTREE_ROOT.`

async function checkAll(options) {
  const contracts = listOrchestrations(root)
  const checked = []
  for (const file of await readdir(new URL('../../workflows/', import.meta.url))) {
    if (!file.endsWith('.js')) continue
    const name = file.slice(0, -3)
    const source = await script(root, name)
    if (!contracts.includes(name)) {
      checked.push({ name, loaded: true })
      continue
    }
    const { problems } = await checkOrchestration(root, name)
    if (problems.length) throw new Error(name + ' ' + problems.join(', '))
    const { contract, fixture } = loadOrchestration(root, name)
    for (const tier of contract.tiers) {
      const args = { ...fixture.args, tier }
      const run = await runPortable(name, args, options)
      if (run.error) throw new Error(name + ' ' + run.error)
      if (source.includes('// doctrine:reply-schemas:begin')) {
        const strict = await runPortable(name, { ...args, replyFormat: 'ratio-strict-v1' }, options)
        if (strict.error) throw new Error(name + ' strict replies: ' + strict.error)
      }
    }
    checked.push({ name, golden: true })
  }
  return { checked }
}

async function fakeHost() {
  const lock = await readFile(new URL('../../generated.lock', import.meta.url), 'utf8').catch(error => {
    if (error.code === 'ENOENT') return null
    throw error
  })
  return lock === null ? 'generic' : JSON.parse(lock).host
}

async function main() {
  const string = { type: 'string' }
  const flag = { type: 'boolean' }
  const { values, positionals } = parseArgs({ allowPositionals: true, options: {
    host: string, args: string, budget: string, backend: string, 'print-plan': flag, all: flag, help: flag,
  } })
  if (values.help) return usage
  const host = values.host ?? (values.backend === 'fake' ? await fakeHost() : undefined)
  if (!host) throw new Error('Specify --host or --backend fake')
  const backend = values.backend ?? (['codex', 'antigravity'].includes(host) ? host : 'procedure')
  if (!['fake', 'procedure', 'codex', 'antigravity', 'gemini-cli'].includes(backend)) throw new Error('Unknown backend')
  if (!['fake', 'procedure'].includes(backend) && host !== (backend === 'gemini-cli' ? 'antigravity' : backend)) {
    throw new Error('Backend does not match host')
  }
  const config = await settings(root, host, process.env.DOCTRINE_TIERS)
  const limit = Number(values.budget ?? 100)
  if (!Number.isSafeInteger(limit) || limit < 1) throw new Error('Expected a positive call budget')
  const mode = backend === 'fake' ? 'fake' : values['print-plan'] ? 'plan' : 'live'
  const options = { config, backend, mode, limit, cwd: process.cwd(), storage: process.env.DOCTRINE_WORKTREE_ROOT }
  if (values.all && backend === 'fake' && !positionals.length) return checkAll(options)
  if (values.all || positionals.length !== 1) throw new Error(usage)
  const [name] = positionals
  if (backend === 'procedure') {
    await script(root, name)
    const { phases, roles } = loadOrchestration(root, name).contract
    return { name, phases, roles }
  }
  if (mode === 'live' && !values.args) throw new Error('Live runs require --args')
  return runPortable(name, values.args ? JSON.parse(values.args) : undefined, options)
}

const outcome = await settle(main)
const result = outcome.ok ? outcome.value : { error: outcome.problem }
console.log(typeof result === 'string' ? result : JSON.stringify(result, null, 2))
if (result.error) process.exitCode = 1
