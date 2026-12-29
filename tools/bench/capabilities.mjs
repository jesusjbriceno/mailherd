// MH-P09. Synthetic decision table only. No transport or credentials.
import assert from 'node:assert/strict'
import test from 'node:test'

const now = Date.parse('2026-03-01T00:00:00Z')
const inventory = 'inventory.read'
const label = 'message.label'
const report = 'report.read'
const request = { account: 'A', provider: 'mock', scope: 'inbox', operation: inventory }
const context = {
  actorAccount: 'A', provider: 'mock', scope: 'inbox',
  permissions: [inventory, report], enabled: [inventory, report],
  allowed: true, connected: true, generation: 3, grant: true, adapterVersion: 2
}
const sample = {
  ...request, generation: 3, adapterVersion: 2, source: 'simulator',
  observedAt: now - 1000, expiresAt: now + 1000,
  providerSupport: true, accountSupport: true, available: true
}

function decide(q, c, observe) {
  if (!q.account || q.account !== c.actorAccount ||
      !q.provider || q.provider !== c.provider || !q.scope || q.scope !== c.scope ||
      !c.permissions?.includes(q.operation) || c.allowed !== true) return 'denied'
  if (!c.enabled?.includes(q.operation)) return 'unsupported'
  if (q.operation === report) return 'ready'
  if (![inventory, label].includes(q.operation)) return 'unsupported'
  if (c.connected !== true || c.grant !== true) return 'denied'
  const e = observe()
  const keys = ['account', 'provider', 'scope', 'operation']
  if (!e || keys.some(k => !q[k] || e[k] !== q[k]) ||
      !Number.isInteger(c.generation) || e.generation !== c.generation ||
      !Number.isInteger(c.adapterVersion) || e.adapterVersion !== c.adapterVersion ||
      e.source !== 'simulator' || !Number.isFinite(e.observedAt) ||
      !Number.isFinite(e.expiresAt) || e.observedAt > now || now >= e.expiresAt)
    return 'unknown'
  if (e.providerSupport === false || e.accountSupport === false) return 'unsupported'
  if (e.providerSupport !== true || e.accountSupport !== true) return 'unknown'
  if (e.available === false) return 'temporary'
  return e.available === true ? 'ready' : 'unknown'
}

// Each row changes one input layer. Expected reads refer to the local observation.
const rows = [
  ['CAP-01', 'ready', 1, {}, {}, {}],
  ['CAP-02', 'denied', 0, { account: 'B' }, {}, {}],
  ['CAP-03', 'denied', 0, {}, { permissions: [] }, { available: false }],
  ['CAP-04', 'denied', 0, {}, { allowed: false }, {}],
  ['CAP-05', 'denied', 0, {}, { grant: false }, {}],
  ['CAP-06', 'unsupported', 0, { operation: label }, { permissions: [label] }, {}],
  ['CAP-07', 'unsupported', 1, {}, {}, { providerSupport: false }],
  ['CAP-08', 'unsupported', 1, {}, {}, { accountSupport: false }],
  ['CAP-09', 'unknown', 1, {}, {}, { accountSupport: null }],
  ['CAP-10', 'unknown', 1, {}, {}, { expiresAt: now }],
  ['CAP-11', 'unknown', 1, {}, { generation: 4 }, {}],
  ['CAP-12', 'temporary', 1, {}, {}, { available: false }],
  ['CAP-13', 'unknown', 1, {}, {}, { scope: 'archive' }],
  ['CAP-14', 'unknown', 1, {}, {}, { account: 'B' }],
  ['CAP-15', 'unknown', 1, {}, {}, { source: 'documentation' }],
  ['CAP-16', 'ready', 0, { operation: report }, { connected: false }, {}],
  ['CAP-17', 'denied', 0, {}, { connected: false }, {}],
  ['CAP-18', 'unknown', 1, {}, {}, { operation: label }],
  ['CAP-19', 'unknown', 1, {}, {}, { provider: 'other' }],
  ['CAP-20', 'unknown', 1, {}, { adapterVersion: 3 }, {}],
  ['CAP-21', 'unknown', 1, {}, {}, { observedAt: now + 1 }],
  ['CAP-22', 'unknown', 1, {}, {}, { available: null }],
  ['CAP-23', 'denied', 0, { operation: report }, { permissions: [inventory] }, {}],
  ['CAP-24', 'unknown', 1, {}, {}, null],
  ['CAP-25', 'denied', 0, { scope: 'archive' }, {}, {}],
  ['CAP-26', 'denied', 0, { provider: 'other' }, {}, {}]
]

for (const [id, expected, reads, q, c, e] of rows) {
  test(id + ' ' + expected, () => {
    let calls = 0
    const result = decide({ ...request, ...q }, { ...context, ...c }, () => {
      calls++
      return e && { ...sample, ...e }
    })
    assert.equal(result, expected)
    assert.equal(calls, reads)
  })
}

test('CAP-27 independent decisions and revalidation', () => {
  const evaluate = (account, allowed) => decide({ ...request, account },
    { ...context, actorAccount: account, allowed },
    () => ({ ...sample, account, available: account === 'A' }))
  assert.deepEqual(['A', 'B'].map(a => evaluate(a, true)), ['ready', 'temporary'])
  assert.equal(evaluate('A', false), 'denied')
})
