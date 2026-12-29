// MH-P12. In-memory, fixed synthetic snapshots. No external tools or transport.
import { demo, example, fixture, simulate, validate } from './rules.mjs'

const denied = () => ({ status: 'denied' })
const operations = new Set(['report.read', 'rules.simulate', 'rules.propose'])
const templates = new Map([
  ['protect-offers', { id: 'proteger-ofertas', when: { field: 'kind', eq: 'offer' }, action: 'protect' }],
  ['protect-news', { id: 'proteger-boletines', when: { field: 'kind', eq: 'newsletter' }, action: 'protect' }]
])

// resolve and read are injected by the trusted host, never by the caller.
export function laboratory(resolve, read, clock) {
  return function request(session, input) {
    try {
      if (!input || typeof input !== 'object' || Array.isArray(input)) return denied()
      const { operation, account } = input
      if (!operations.has(operation) || !['A', 'B'].includes(account)) return denied()
      const proposal = operation === 'rules.propose'
      const keys = proposal ? ['operation', 'account', 'template'] : ['operation', 'account']
      if (Object.keys(input).length !== keys.length || !keys.every(k => Object.hasOwn(input, k))) return denied()
      const grant = resolve(session)
      const now = clock()
      if (!grant || grant.account !== account || !Number.isFinite(now) ||
          !Number.isFinite(grant.until) || now >= grant.until ||
          !Array.isArray(grant.permissions) || !grant.permissions.includes(operation)) return denied()
      if (proposal) {
        const rule = templates.get(input.template)
        if (!rule) return denied()
        validate({ schema: 1, revision: 1, rules: [rule] })
        return { status: 'draft', active: false, rule: structuredClone(rule) }
      }
      const messages = read(account)
      if (!Array.isArray(messages) || messages.some(m => m.account !== account)) return denied()
      const base = { status: 'ok', account, inventory: demo.revision, cutoff: demo.cutoff }
      if (operation === 'report.read') {
        return { ...base, total: messages.length, unread: messages.filter(m => m.unread).length }
      }
      const results = simulate(example, messages, { ...demo, account })
      return { ...base, rules: example.revision,
        protected: results.filter(r => r.reason === 'protected').length,
        proposed: results.filter(r => r.proposals.length).length }
    } catch {
      return { status: 'unavailable' }
    }
  }
}

if (import.meta.main) {
  const permissions = [...operations]
  const ask = laboratory(() => ({ account: 'A', permissions, until: 10 }),
    account => fixture.filter(m => m.account === account), () => 1)
  for (const input of [
    { account: 'A', operation: 'report.read' },
    { account: 'A', operation: 'rules.simulate' },
    { account: 'A', operation: 'rules.propose', template: 'protect-offers' },
    { account: 'B', operation: 'report.read' },
    { account: 'A', operation: 'message.archive' }
  ]) console.log(JSON.stringify({ input, output: ask('demo', input) }))
}
