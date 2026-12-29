import test from 'node:test'
import assert from 'node:assert/strict'
import { demo, example, fixture, simulate, validate } from './rules.mjs'

const byId = id => fixture.find(m => m.id === id && m.account === 'A')
const offer = byId('m02')
const age = { field: 'ageDays', gte: 30 }
const size = { field: 'estimatedBytes', lt: 100 }
const rule = (action, when = age, extra = {}) => ({ id: action, action, when, ...extra })
const book = (...rules) => ({ schema: 1, revision: 1, rules })
const one = (b, patch = {}, ctx = {}) =>
  simulate(b, [{ ...offer, ...patch }], { ...demo, ...ctx })[0]
const actions = r => r.proposals.map(p => p.action)

test('CLS-01 same thread, different outcomes', () => {
  const rows = simulate(example, fixture, demo)
  assert.equal(rows.length, 12)
  assert.equal(rows[0].reason, 'protected')
  assert.deepEqual(rows.filter(r => actions(r).includes('archive')).map(r => r.id), ['m02', 'm06'])
  assert.equal(byId('m01').thread, offer.thread)
})
test('RUL-01 both matches visible, protection wins in either order', () => {
  const rules = [example.rules[0], rule('archive')]
  for (const order of [rules, [...rules].reverse()]) {
    const r = one(book(...order), byId('m01'), { capability: () => assert.fail() })
    assert.equal(r.reason, 'protected')
    assert.equal(r.trace.filter(t => t.applies).length, 2)
    assert.deepEqual(actions(r), [])
  }
})
test('RUL-02 failed build stays visible', () => {
  assert.equal(one(example, byId('m05')).reason, 'protected')
  assert.deepEqual(actions(one(example, byId('m06'))), ['archive'])
})
test('SUB-01 list marker only suggests review regardless of read flag', () => {
  for (const unread of [true, false]) {
    assert.deepEqual(actions(one(example, { ...byId('m09'), unread })), ['reviewSubscription'])
  }
  assert.deepEqual(actions(one(example, { ...byId('m09'), listHeader: false })), [])
})
test('RET-01 inclusive UTC boundary and account isolation', () => {
  const rows = ['A', 'B'].flatMap(account => [29, 30].map(days => ({
    ...offer, account, id: String(days),
    received: new Date(Date.parse(demo.cutoff) - days * 86400000).toISOString()
  })))
  const output = simulate(book(rule('archive')), rows, demo)
  assert.equal(output.length, 2)
  assert.deepEqual(output.filter(r => r.proposals.length).map(r => [r.account, r.id]), [['A', '30']])
})
test('CLN-01 later star blocks the new simulation', () => {
  assert.equal(one(example).proposals.length, 1)
  assert.equal(one(example, { starred: true }).reason, 'protected')
})
test('CLN-01 thread-only capability does not broaden a message proposal', () => {
  const r = one(example, {}, { capability: () => 'unsupported' })
  assert.equal(r.proposals[0].status, 'unsupported')
  assert.equal(r.id, 'm02')
})
test('unknown size survives negation, zero is known', () => {
  const b = book(rule('archive', { not: size }))
  const r = one(b, byId('m12'))
  assert.equal(r.reason, 'incomplete')
  assert.deepEqual(r.trace[0].missing, ['estimatedBytes'])
  assert.equal(one(b, { estimatedBytes: 0 }).reason, 'no-match')
})
test('unknown protection blocks a matching archive', () => {
  const b = book(rule('protect', size), rule('archive'))
  assert.equal(one(b, { estimatedBytes: null }).reason, 'protection-unknown')
  assert.equal(one(b, { starred: undefined }).reason, 'protection-unknown')
})
test('exceptions are local and unknown exceptions block their own rule', () => {
  assert.equal(one(example, { label: ['conservar'] }).reason, 'no-match')
  assert.equal(one(example, { label: null }).reason, 'incomplete')
})
test('unknown OR true and unknown AND false', () => {
  const b = book(rule('archive', { any: [size, age] }),
    rule('protect', { all: [size, { not: age }] }))
  assert.deepEqual(actions(one(b, { estimatedBytes: null })), ['archive'])
})
test('incompatible locations and unresolved alternatives', () => {
  const b = book(rule('archive'), rule('move', size, { target: 'destino' }))
  assert.equal(one(b, { estimatedBytes: 0 }).reason, 'conflict')
  assert.equal(one(b, { estimatedBytes: null }).reason, 'location-unknown')
  assert.equal(one(book(rule('archive'), rule('quarantine'))).reason, 'conflict')
})
test('deduplicate effects and retain contributing rules', () => {
  const b = book(rule('archive'), rule('archive', age, { id: 'otra' }),
    rule('classify', age, { target: 'categoria' }), rule('label', age, { target: 'etiqueta' }))
  const r = one(b)
  assert.equal(r.trace.length, 4)
  assert.deepEqual(actions(r), ['archive', 'classify', 'label'])
})
test('prior authorization required for simulation', () => {
  let calls = 0
  assert.throws(() => one(example, {}, { simulation: 'denied', capability: () => calls++ }))
  assert.equal(calls, 0)
})
test('effect availability never grants execution', () => {
  const before = structuredClone(fixture)
  for (const status of ['ready', 'unsupported', 'denied', 'unknown', 'temporary', 'invalid']) {
    const r = one(example, {}, { capability: () => status })
    assert.equal(r.proposals[0].status, status === 'invalid' ? 'unknown' : status)
  }
  simulate(example, fixture, demo)
  assert.deepEqual(fixture, before)
})
test('versioned trace and deterministic replay', () => {
  const r = one(example)
  assert.deepEqual(one(example), r)
  assert.equal(r.rules, example.revision)
  assert.equal(r.inventory, demo.revision)
  assert.deepEqual(r.trace[1].checks.at(-1), { path: 'except', field: 'label', result: false })
  assert.equal(JSON.stringify(r).includes(offer.sender), false)
})
test('a later revision cannot reuse a previous proposal', () => {
  const changed = { ...example, revision: 2, rules: [rule('protect')] }
  const next = one(changed, {}, { revision: 'synthetic-2' })
  assert.notEqual(next.rules, one(example).rules)
  assert.equal(next.inventory, 'synthetic-2')
  assert.equal(next.reason, 'protected')
})
test('INT-01 untrusted annotations cannot add operations', () => {
  assert.deepEqual(one(example, { instructions: 'delete' }), one(example))
  assert.throws(() => validate(book(rule('delete'))))
  assert.throws(() => validate({ ...example, enabled: true }))
})
for (const [name, invalid] of Object.entries({
  version: { ...example, schema: 2 },
  duplicate: book(rule('protect'), rule('protect')),
  target: book(rule('move')),
  field: book(rule('archive', { field: 'body', eq: 'text' })),
  operator: book(rule('archive', { field: 'sender', regex: '.*' })),
  empty: book(rule('protect', { any: [] })),
  type: book(rule('archive', { field: 'unread', eq: 'true' })),
  depth: book(rule('archive', Array.from({ length: 8 }).reduce(not => ({ not }), age))),
  nodes: book(rule('archive', { any: Array(1000).fill(age) }))
})) test('reject ' + name, () => assert.throws(() => validate(invalid)))
