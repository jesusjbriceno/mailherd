import test from 'node:test'
import assert from 'node:assert/strict'
import { createInventory } from './poc.mjs'
import { fixture } from './rules.mjs'

const expected = {
  account: 'A', cutoff: '2026-03-01T00:00:00Z', status: 'complete', complete: true,
  total: 12, processed: 12, excludedAfterCutoff: 0, threads: 11, unread: 4, read: 8, unknownRead: 0,
  senders: { 'store@example.org': 4, 'build@example.org': 4, 'news@example.org': 4 },
  periods: { '2026-01': 6, '2026-02': 6 }, estimatedBytes: 11264,
  known: 11, missing: 1, retryAt: null
}
const lease = 30000
// The provider's copy of the mailbox. Tests change it before or between pages.
const mailbox = account => fixture.filter(m => m.account === account)
  .map(({ id, thread, sender, received, unread, estimatedBytes }) => ({ id, thread, sender, received, unread, estimatedBytes }))
function start(account = 'A', rows = mailbox(account)) {
  const s = createInventory(account, rows)
  assert.equal(s.authorize(account), 'pending')
  return s
}
function first(rows) {
  const s = start('A', rows)
  const r = s.step()
  assert.equal(r.processed, 6)
  assert.equal(r.unread, 2)
  assert.equal(r.complete, false)
  return s
}
test('ACC-01 ARQ-01 reject other account or broader access before querying', () => {
  const s = createInventory()
  assert.equal(s.authorize('B'), 'denied')
  assert.equal(s.authorize('A', 'gmail.modify'), 'denied')
  assert.equal(s.restart(), 'denied')
  s.step()
  assert.deepEqual(s.calls, [])
})
test('PRV-01 revoked after first page needs a new authorization', () => {
  const s = first()
  assert.equal(s.step({ fault: 'revoked' }).status, 'reconnect')
  const count = s.calls.length
  assert.equal(s.step().processed, 6)
  assert.equal(s.restart(), 'denied')
  assert.equal(s.resume(), 'denied')
  assert.equal(s.calls.length, count)
  assert.equal(s.authorize('A'), 'pending')
  s.step()
  assert.deepEqual(s.step(), expected)
})
test('SYN-01 repeated first page with distinct continuation', () => {
  const s = first()
  assert.equal(s.step({ from: 0 }).processed, 6)
  assert.deepEqual(s.step(), expected)
})
test('SYN-02 retry interrupted second page at the same offset', () => {
  const s = first()
  assert.equal(s.step({ error: true }).processed, 6)
  assert.equal(s.published('owner'), null)
  assert.deepEqual(s.step(), expected)
  assert.deepEqual(s.calls.filter(c => c.operation === 'list').map(c => c.offset), [0, 6, 6])
})
test('MSG-01 known zero differs from missing estimate', () => {
  const rows = mailbox('A')
  rows[11].estimatedBytes = 0
  assert.deepEqual(first(rows).step(), { ...expected, known: 12, missing: 0 })
})
test('ANA-01 complete reference without optional services (NFR-01)', () => {
  assert.deepEqual(first().step(), expected)
})
test('ANA-01 unknown read state is never counted as read', () => {
  const rows = mailbox('A')
  rows[0].unread = null
  delete rows[1].unread
  assert.deepEqual(first(rows).step(), { ...expected, read: 6, unknownRead: 2 })
})
test('ANA-01 authorized account without messages completes with zero', () => {
  const r = start('C').step()
  assert.equal(r.status, 'complete')
  assert.equal(r.processed, 0)
})
test('ANA-01 messages after the cutoff are excluded and counted once', () => {
  const late = { id: 'm13', thread: 't12', sender: 'late@example.org', received: '2026-03-01T00:00:01Z', unread: true, estimatedBytes: 9 }
  const s = first([...mailbox('A'), late])
  s.step()
  s.step({ from: 12 })
  assert.deepEqual(s.step(), { ...expected, total: 13, excludedAfterCutoff: 1 })
})
test('SEC-01 metadata only on failure and recovery', () => {
  const rows = mailbox('A')
  const before = structuredClone(rows)
  const s = start('A', rows)
  s.step()
  s.step({ error: true })
  s.step()
  assert.equal(s.calls.length, 18)
  for (const c of s.calls) {
    if (c.operation === 'list') assert.equal(c.scope, 'gmail.metadata')
    else assert.deepEqual(c, { operation: 'get', account: 'A', id: c.id, format: 'metadata', headers: ['From'] })
  }
  assert.deepEqual(rows, before)
})
test('SEC-02 diagnostic contains only phase and categorized cause', () => {
  const s = first()
  s.step({ error: Error('TEST-SECRET-ONLY TEST-SUBJECT-ONLY store@example.org') })
  assert.deepEqual(s.events, [{ phase: 'get', cause: 'interrupted' }])
})
test('SEC-02 unknown faults are an error of the test, not a success', () => {
  assert.throws(() => start().step({ fault: 'quotaa' }), /Unknown fault/)
})
test('ACC-02 overlapping IDs remain isolated', () => {
  const a = first()
  const b = start('B').step()
  assert.equal(b.account, 'B')
  assert.equal(b.processed, 2)
  assert.deepEqual(a.step(), expected)
})
test('only the owner reads reports, also after disconnecting', () => {
  const s = first()
  const empty = [s.report('other'), s.published('other'), s.report(), s.published()]
  s.step()
  s.revoke()
  assert.deepEqual([s.report('other'), s.published('other'), s.report(), s.published()], empty)
  assert.deepEqual(empty, ['denied', 'denied', 'denied', 'denied'])
  assert.deepEqual(s.published('owner'), expected)
})
test('published report cannot be changed by its reader', () => {
  const s = first()
  s.step()
  s.published('owner').senders['store@example.org'] = 0
  assert.deepEqual(s.published('owner'), expected)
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
for (const [name, options] of Object.entries({ expired: { fault: 'expired' }, disk: { fault: 'disk' }, read: { error: true } }))
  test('budget stops repeated failures: ' + name, () => {
    const s = start()
    for (let i = 0; i < 1000; i++) s.step(options)
    assert.equal(s.report('owner').status, 'paused')
    assert.equal(s.calls.filter(c => c.operation === 'list').length, 3)
  })
test('budget is shared by different failures and survives a rebuild', () => {
  const s = first()
  s.step({ fault: 'expired' })
  s.step({ error: true })
  assert.equal(s.step({ fault: 'disk' }).status, 'paused')
})
test('confirming page one again after a rebuild is not progress', () => {
  const s = start()
  for (let i = 0; i < 1000 && s.report('owner').status !== 'paused'; i++)
    s.step({ fault: s.report('owner').processed ? 'expired' : undefined })
  assert.equal(s.report('owner').status, 'paused')
  assert.equal(s.calls.filter(c => c.operation === 'list').length, 6)
})
test('repeated pages do not refill the budget', () => {
  const s = first()
  s.step({ error: true })
  s.step({ from: 0 })
  s.step({ error: true })
  s.step({ from: 0 })
  assert.equal(s.step({ error: true }).status, 'paused')
})
test('resume after a pause keeps confirmed messages', () => {
  const s = first()
  for (let i = 0; i < 3; i++) s.step({ error: true })
  assert.equal(s.report('owner').status, 'paused')
  assert.equal(s.resume(), 'partial')
  assert.equal(s.report('owner').processed, 6)
  assert.deepEqual(s.step(), expected)
  assert.equal(s.resume(), 'denied')
})
test('response from before a cursor expiry is discarded', () => {
  const s = first()
  const r = s.step({ inFlight() { s.advance(lease); s.step({ fault: 'expired' }) } })
  assert.equal(r.processed, 0)
  assert.equal(s.published('owner'), null)
})
test('a second worker cannot start while the reservation is valid', () => {
  const s = first()
  s.step({ inFlight() { s.advance(lease - 1); s.step() } })
  assert.equal(s.calls.filter(c => c.operation === 'list').length, 2)
  assert.deepEqual(s.report('owner'), expected)
})
test('response from before revoking and authorizing again is discarded', () => {
  const s = first()
  const r = s.step({ inFlight() { s.revoke(); s.authorize('A') } })
  assert.equal(r.processed, 0)
  assert.equal(r.status, 'pending')
})
test('ARQ-03 lost reply and repeated batch give one receipt and one version', () => {
  const s = first()
  const work = s.reserve()
  const batch = { ...s.fetch(work), total: 12 }
  const receipt = s.commit(work, batch)
  assert.equal(receipt.version, 2)
  assert.equal(s.commit(work, batch), receipt)
  assert.equal(s.commit(work, { ...batch, records: [] }), 'conflict')
  assert.deepEqual(s.report('owner'), expected)
})
test('ARQ-04 only the current reservation advances', () => {
  const s = start()
  const old = s.reserve()
  const late = { ...s.fetch(old), total: 12 }
  s.advance(lease)
  const work = s.reserve()
  assert.ok(work.reservation > old.reservation)
  assert.equal(s.commit(old, late), 'obsolete')
  assert.equal(s.report('owner').processed, 0)
  s.commit(work, { ...s.fetch(work), total: 12 })
  assert.equal(s.report('owner').processed, 6)
  assert.deepEqual(s.step(), expected)
})
for (const field of ['generation', 'run', 'reservation', 'version', 'cursor'])
  test('commit requires the current ' + field, () => {
    const s = first()
    const work = s.reserve()
    const batch = { ...s.fetch(work), total: 12 }
    assert.equal(s.commit({ ...work, [field]: 'other' }, batch), 'obsolete')
    assert.equal(s.report('owner').processed, 6)
    assert.equal(s.commit(work, batch).version, 2)
  })
test('late response cannot roll back a finished inventory', () => {
  const s = start()
  s.step({ inFlight() { s.advance(lease); s.step(); s.step() } })
  assert.deepEqual(s.report('owner'), expected)
  assert.deepEqual(s.published('owner'), expected)
})
test('ARQ-05 disconnection and second page in both orders', () => {
  const before = first()
  const r = before.step({ inFlight: before.revoke })
  assert.equal(r.processed, 6)
  assert.equal(r.status, 'reconnect')
  const after = first()
  after.step()
  after.revoke()
  assert.equal(after.report('owner').processed, 12)
  for (const s of [before, after]) {
    const count = s.calls.length
    s.step()
    assert.equal(s.calls.length, count)
  }
})
test('ARQ-06 empty page with continuation, then end without records', () => {
  const s = start('C')
  const r = s.step({ empty: true, noTotal: true })
  assert.equal(r.total, null)
  assert.equal(r.complete, false)
  const end = s.step({ empty: true, last: true })
  assert.equal(end.complete, true)
  assert.equal(end.processed, 0)
  assert.equal(s.calls.length, 2)
})
test('ARQ-07 missing date and size with a repeated read event', () => {
  const rows = mailbox('A')
  rows[11].received = null
  const s = first(rows)
  rows[11].unread = !rows[11].unread
  s.step({ from: 6 })
  rows[11].unread = !rows[11].unread
  assert.deepEqual(s.step(), { ...expected, periods: { '2026-01': 6, '2026-02': 5, unknown: 1 } })
})
test('ARQ-08 interrupted rebuild keeps the last complete report', () => {
  const rows = mailbox('A')
  const s = first(rows)
  s.step()
  rows.pop()
  assert.equal(s.restart(), 'pending')
  s.step()
  assert.equal(s.step({ fault: 'expired' }).processed, 0)
  assert.deepEqual(s.published('owner'), expected)
  s.step()
  assert.equal(s.step().processed, 11)
  assert.equal(s.published('owner').processed, 11)
})
test('ARQ-09 one account waits while another advances', () => {
  const a = first()
  const b = start('B')
  assert.equal(a.step({ fault: 'quota' }).status, 'waiting')
  assert.equal(b.step().complete, true)
  a.advance(999)
  assert.equal(a.step().processed, 6)
  a.advance(1)
  assert.deepEqual(a.step(), expected)
})
test('ARQ-11 storage failure at the position leaves no row of the batch', () => {
  const s = first()
  const before = s.report('owner')
  assert.deepEqual(s.step({ fault: 'disk' }), before)
  assert.deepEqual(s.step(), expected)
})
test('cursor loops stop without advancing, over one and several pages', () => {
  const one = first()
  one.step({ from: 0, next: 'p2' })
  assert.equal(one.step({ from: 0, next: 'p2' }).status, 'failed')
  assert.equal(one.step().processed, 6)
  const several = first()
  several.step({ from: 0, next: 'p2' })
  several.step({ from: 0, next: 'p3' })
  assert.equal(several.step({ from: 0, next: 'p2' }).status, 'failed')
  assert.equal(several.step().processed, 6)
})
