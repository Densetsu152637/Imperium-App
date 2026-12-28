import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { isMain } from '../hooks/lib/hook-io.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url))
const begin = '// doctrine:tiers:begin'
const end = '// doctrine:tiers:end'

/** Check or regenerate the import-free Claude fallback in every workflow. Return drifted file names. */
export function syncBlocks(mode) {
  const map = JSON.parse(readFileSync(join(root, 'hosts/claude-code/host.json'), 'utf8')).tiers.map
  const block = [begin, "const TIERS = (typeof tiers !== 'undefined' && tiers) || " + JSON.stringify(map), end].join('\n')
  const dir = join(root, 'workflows')
  return readdirSync(dir).filter(file => file.endsWith('.js')).filter(file => {
    const path = join(dir, file)
    const source = readFileSync(path, 'utf8').replaceAll('\r\n', '\n')
    const next = source.includes(begin)
      ? source.replace(/\/\/ doctrine:tiers:begin[\s\S]*?\/\/ doctrine:tiers:end/, block)
      : source.replace(/^}\s*$/m, '}\n\n' + block + '\n')
    if (next !== source && mode === '--write') writeFileSync(path, next)
    return next !== source || next.split(begin).length !== 2 || next.split(end).length !== 2 || !next.includes(block)
  })
}

if (isMain(import.meta.url)) {
  const mode = process.argv[2]
  const drift = syncBlocks(mode)
  if (!['--check', '--write'].includes(mode) || (mode === '--write' ? syncBlocks('--check') : drift).length) {
    console.error('Expected --write or --check with current tier blocks', drift)
    process.exitCode = 1
  }
}
