// MH-P10: pure simulation over synthetic records. No provider or execution API.
import { readFileSync } from 'node:fs'
import createRuleEngine from './rule-core.js'
import assert from 'node:assert/strict'

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8')
export const example = JSON.parse(read('../../docs/08-rules/ejemplo.json'))
export const fixture = read('../../docs/01-product/inventario.csv').trim().split(/\r?\n/)
  .slice(1).map(row => {
    const [account, id, thread, sender, received, unread, size, kind] = row.split(',')
    return { account, id, thread, sender, received, unread: unread === '1', kind,
      estimatedBytes: size === '' ? null : Number(size),
      starred: false, label: [], listHeader: account === 'A' && id === 'm09' }
  })

export const { validate, simulate } = createRuleEngine(assert)

export const demo = {
  account: 'A', revision: 'synthetic-1', simulation: 'ready', cutoff: '2026-03-01T00:00:00Z',
  capability: effect => effect.action === 'reviewSubscription' ? 'ready' : 'unsupported'
}

if (import.meta.main) {
  const results = simulate(example, fixture, demo)
  if (process.argv.includes('--json')) console.log(JSON.stringify(results, null, 2))
  else console.table(results.map(r => ({ account: r.account, id: r.id, reason: r.reason,
    matches: r.trace.filter(t => t.applies).map(t => t.rule).join(', '),
    proposals: r.proposals.map(p => p.action + ' (' + p.status + ')').join(', ') })))
}
