// MH-P14. Deterministic reference model, synthetic transport only.
import { fixture, demo } from './rules.mjs'

export function createInventory(account = 'A') {
  const rows = fixture.filter(m => m.account === account).map(m => ({
    id: m.id, thread: m.thread, sender: m.sender, received: m.received,
    unread: m.unread, estimatedBytes: m.estimatedBytes
  }))
  const calls = []
  const events = []
  let now = Date.parse(demo.cutoff)
  let generation = 1
  let connected = false
  let published = null
  const initial = () => ({ records: new Map(), cursor: 'start', offset: 0, seen: new Set(),
    status: 'pending', retries: 0, retryAt: null, total: null })
  let state = initial()

  function report() {
    const list = [...state.records.values()]
    const sizes = list.filter(m => m.estimatedBytes != null)
    const counts = key => Object.fromEntries(Object.entries(Object.groupBy(list, key))
      .map(([k, group]) => [k, group.length]))
    return {
      account, cutoff: demo.cutoff, status: state.status, complete: state.status === 'complete',
      total: state.total, processed: list.length, threads: new Set(list.map(m => m.thread)).size,
      unread: list.filter(m => m.unread).length, read: list.filter(m => !m.unread).length,
      senders: counts(m => m.sender), periods: counts(m => m.received?.slice(0, 7) ?? 'unknown'),
      estimatedBytes: sizes.reduce((n, m) => n + m.estimatedBytes, 0),
      known: sizes.length, missing: list.length - sizes.length, retryAt: state.retryAt
    }
  }
  function stop(status, phase, cause) {
    events.push({ phase, cause })
    state.status = status
    return report()
  }
  function revoke() {
    connected = false
    generation++
    state.retryAt = null
    return stop('reconnect', 'authorization', 'revoked')
  }
  function step(options = {}) {
    if (!connected || !['pending', 'partial', 'waiting'].includes(state.status)) return report()
    if (state.retryAt > now) return report()
    state.retryAt = null
    const version = generation
    const { offset, cursor } = state
    calls.push({ operation: 'list', account, offset, scope: 'gmail.metadata' })
    if (options.fault === 'revoked') return revoke()
    if (options.fault === 'quota') {
      if (++state.retries > 2) return stop('paused', 'list', 'retry-limit')
      state.retryAt = now + 1000 * state.retries
      return stop('waiting', 'list', 'quota')
    }
    if (options.fault === 'expired') {
      state = initial()
      return stop('partial', 'list', 'cursor-expired')
    }
    const from = options.repeat ? 0 : offset
    const page = options.empty ? [] : rows.slice(from, from + 6)
    const end = options.repeat || options.empty ? offset : from + page.length
    const next = options.cycle ? cursor : end >= rows.length ? null : 'page-' + state.seen.size
    if (next !== null && (state.seen.has(next) || next === cursor))
      return stop('failed', 'list', 'cursor-cycle')
    const records = new Map(state.records)
    for (const [i, row] of page.entries()) {
      calls.push({ operation: 'get', account, id: row.id, format: 'metadata', headers: ['From'] })
      if (i === 2 && options.error) return stop('partial', 'get', 'interrupted')
      records.set(row.id, { ...row })
    }
    if (options.inFlight) options.inFlight()
    if (generation !== version || !connected) return report()
    if (options.fault === 'disk') return stop('partial', 'commit', 'storage')
    state = { records, offset: end, cursor: next, seen: new Set([...state.seen, cursor]),
      status: next === null ? 'complete' : 'partial', retries: 0, retryAt: null,
      total: options.noTotal ? null : rows.length }
    if (next === null) published = report()
    return report()
  }
  return {
    rows, calls, events, step, report, revoke,
    published: () => structuredClone(published),
    advance(ms) { now += ms },
    connect(requested, scope = 'gmail.metadata') {
      if (!rows.length || requested !== account || scope !== 'gmail.metadata') return 'denied'
      generation++
      connected = true
      state = initial()
      return 'pending'
    }
  }
}
