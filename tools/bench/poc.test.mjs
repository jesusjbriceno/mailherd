import test from 'node:test'
import assert from 'node:assert/strict'
import { createInventory } from './poc.mjs'

const expected = {
  account: 'A', cutoff: '2026-03-01T00:00:00Z', status: 'complete', complete: true,
  total: 12, processed: 12, threads: 11, unread: 4, read: 8,
  senders: { 'store@example.org': 4, 'build@example.org': 4, 'news@example.org': 4 },
  periods: { '2026-01': 6, '2026-02': 6 }, estimatedBytes: 11264,
  known: 11, missing: 1, retryAt: null
}
function start(account = 'A') {
  const s = createInventory(account)
  assert.equal(s.connect(account), 'pending')
  return s
}
function first() {
  const s = start()
  const r = s.step()
  assert.equal(r.processed, 6)
  assert.equal(r.unread, 2)
  assert.equal(r.complete, false)
  return s
}
test('ACC-01 reject other account or broader access before querying', () => {
  const s = createInventory()
  assert.equal(s.connect('B'), 'denied')
  assert.equal(s.connect('A', 'gmail.modify'), 'denied')
  s.step()
  assert.deepEqual(s.calls, [])
})
test('PRV-01 revoked after first page', () => {
  const s = first()
  assert.equal(s.step({ fault: 'revoked' }).status, 'reconnect')
  const count = s.calls.length
  assert.equal(s.step().processed, 6)
  assert.equal(s.calls.length, count)
})
test('SYN-01 repeated first page with distinct continuation', () => {
  const s = first()
  assert.equal(s.step({ repeat: true }).processed, 6)
  assert.deepEqual(s.step(), expected)
})
test('SYN-02 retry interrupted second page at the same offset', () => {
  const s = first()
  assert.equal(s.step({ error: Error('stop') }).processed, 6)
  assert.equal(s.published(), null)
  assert.deepEqual(s.step(), expected)
  assert.deepEqual(s.calls.filter(c => c.operation === 'list').map(c => c.offset), [0, 6, 6])
})
test('MSG-01 known zero differs from missing estimate', () => {
  const s = first()
  s.rows[11].estimatedBytes = 0
  assert.deepEqual(s.step(), { ...expected, known: 12, missing: 0 })
})
test('ANA-01 complete reference without optional services (NFR-01)', () => {
  assert.deepEqual(first().step(), expected)
})
test('SEC-01 metadata only on failure and recovery', () => {
  const s = start()
  const before = structuredClone(s.rows)
  s.step()
  s.step({ error: Error('stop') })
  s.step()
  assert.equal(s.calls.length, 18)
  for (const c of s.calls) {
    if (c.operation === 'list') assert.equal(c.scope, 'gmail.metadata')
    else assert.deepEqual(c, { operation: 'get', account: 'A', id: c.id, format: 'metadata', headers: ['From'] })
  }
  assert.deepEqual(s.rows, before)
})
test('SEC-02 diagnostic contains only phase and categorized cause', () => {
  const s = first()
  s.step({ error: Error('TEST-SECRET-ONLY TEST-SUBJECT-ONLY store@example.org') })
  assert.deepEqual(s.events, [{ phase: 'get', cause: 'interrupted' }])
})
test('ACC-02 overlapping IDs remain isolated', () => {
  const a = first()
  const b = start('B').step()
  assert.equal(b.account, 'B')
  assert.equal(b.processed, 2)
  assert.deepEqual(a.step(), expected)
})
test('quota waits with a bounded retry budget', () => {
  const s = start()
  const quota = { fault: 'quota' }
  assert.equal(s.step(quota).status, 'waiting')
  s.advance(999)
  s.step()
  assert.equal(s.calls.length, 1)
  s.advance(1)
  s.step(quota)
  s.advance(2000)
  assert.equal(s.step(quota).status, 'paused')
  s.step()
  assert.equal(s.calls.length, 3)
})
test('expired cursor rebuild preserves last published report', () => {
  const s = first()
  s.step()
  s.connect('A')
  s.step()
  assert.equal(s.step({ fault: 'expired' }).processed, 0)
  assert.deepEqual(s.published(), expected)
  s.step()
  assert.deepEqual(s.step(), expected)
})
test('ARQ-05 late response after disconnection', () => {
  const s = first()
  const r = s.step({ inFlight: s.revoke })
  assert.equal(r.processed, 6)
  assert.equal(r.status, 'reconnect')
})
test('ARQ-06 empty page with continuation and unknown total', () => {
  const s = start()
  const r = s.step({ empty: true, noTotal: true })
  assert.equal(r.total, null)
  assert.equal(r.complete, false)
  s.step()
  assert.deepEqual(s.step(), expected)
})
test('ARQ-07 incomplete temporal coverage', () => {
  const s = first()
  s.rows[11].received = null
  assert.deepEqual(s.step().periods, { '2026-01': 6, '2026-02': 5, unknown: 1 })
})
test('ARQ-11 storage failure leaves previous page intact', () => {
  const s = first()
  const before = s.report()
  assert.deepEqual(s.step({ fault: 'disk' }), before)
  assert.deepEqual(s.step(), expected)
})
test('cursor loop terminates without advancing', () => {
  const s = first()
  assert.equal(s.step({ cycle: true }).status, 'failed')
  assert.equal(s.step().processed, 6)
})
