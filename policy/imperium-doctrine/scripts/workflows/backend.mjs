import { execFile } from 'node:child_process'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { promisify } from 'node:util'
import { tryResult } from '../orchestrations/runtime.mjs'
import { isStrictReply, replyProblems } from '../orchestrations/schema.mjs'

const exec = promisify(execFile)

// Codex structured outputs require closed objects with all fields present.
function strict(schema) {
  if (schema.items) return { ...schema, items: strict(schema.items) }
  if (!schema.properties) return schema
  const properties = Object.fromEntries(Object.entries(schema.properties).map(([k, v]) => [k, strict(v)]))
  return { ...schema, properties, required: Object.keys(properties), additionalProperties: false }
}

/** Build shell-free argv for a validated backend and model. A dry run substitutes a directory placeholder. */
export function command(backend, { model, effort, prompt, schema }, directory = '<private>') {
  if (isStrictReply(schema) && backend !== 'antigravity') {
    throw new Error(backend + ' cannot forward strict reply schemas')
  }
  const selection = model && model !== 'inherit' ? ['--model', model] : []
  if (backend === 'codex') {
    const config = effort ? ['-c', 'model_reasoning_effort=' + JSON.stringify(effort)] : []
    return ['codex', 'exec', '--json', '--sandbox', 'workspace-write', ...selection, ...config,
      '--output-schema', join(directory, 'schema.json'), '-o', join(directory, 'result.json'), '-']
  }
  if (backend === 'antigravity') {
    return ['agy', ...selection, '--output-format', 'json', '--json-schema', JSON.stringify(schema), '-p', prompt]
  }
  return ['gemini', ...selection, '--output-format', 'json', '-p', prompt]
}

async function execute(backend, call, cwd) {
  const directory = await mkdtemp(join(tmpdir(), 'doctrine-run-'))
  try {
    const [program, ...argv] = command(backend, call, directory)
    if (backend === 'codex') {
      await writeFile(join(directory, 'schema.json'), JSON.stringify(strict(call.schema)), { mode: 0o600 })
    }
    const job = exec(program, argv, { cwd, timeout: 1800000, maxBuffer: 8388608, windowsHide: true })
    job.child.stdin.on('error', () => {}) // Early exit is reported by the process status.
    job.child.stdin.end(backend === 'codex' ? call.prompt : '')
    const { stdout } = await job
    return backend === 'codex' ? await readFile(join(directory, 'result.json'), 'utf8') : stdout
  } catch (error) {
    throw new Error(backend + ' execution failed (' + (error.code ?? error.signal ?? 'unknown') + ')')
  } finally {
    await rm(directory, { recursive: true, force: true })
  }
}

function denied(value) {
  return value?.error || value?.denied || value?.is_error || value?.success === false ||
    /denied|disallowed|blocked|refused|failed/i.test(value?.status ?? '') ||
    (typeof value === 'string' && /permission denied|not approved|access denied/i.test(value))
}

/** Run a CLI and validate the payload. Only Gemini retries a malformed response, once. */
export async function invoke(backend, call, cwd, run = execute) {
  if (isStrictReply(call.schema) && backend !== 'antigravity') {
    throw new Error(backend + ' cannot forward strict reply schemas')
  }
  const attempts = backend === 'gemini-cli' ? 2 : 1
  for (let i = 0; i < attempts; i++) {
    const raw = await run(backend, call, cwd)
    const envelope = tryResult(() => JSON.parse(raw))
    if (!envelope.ok) continue
    const message = envelope.value
    if (denied(message)) throw new Error(backend + ' refused or failed')
    const body = backend === 'codex' ? message : message?.response ?? message?.result ?? message
    if (denied(body)) throw new Error(backend + ' refused or failed')
    const decoded = tryResult(() => typeof body === 'string' ? JSON.parse(body) : body)
    if (!decoded.ok) continue
    if (denied(decoded.value)) throw new Error(backend + ' refused or failed')
    if (!replyProblems(call.schema, decoded.value).length) return decoded.value
  }
  throw new Error(backend + ' returned invalid JSON or schema')
}
