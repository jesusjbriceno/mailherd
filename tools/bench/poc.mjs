// MH-P14. Deterministic reference model, synthetic transport only.
import { fixture, demo } from './rules.mjs'

const scope = 'gmail.metadata'
const maxRetries = 2
const lease = 30_000
const faults = ['revoked', 'quota', 'expired', 'disk', undefined]
const project = m => ({ id: m.id, thread: m.thread, sender: m.sender, received: m.received,
  unread: m.unread, estimatedBytes: m.estimatedBytes })

export function createInventory(account = 'A', rows = fixture.filter(m => m.account === account).map(project)) {
  const calls = []
  const events = []
  let now = Date.parse(demo.cutoff)
  let generation = 0
  let runs = 0
  let reservations = 0
  let authorized = false
  let published = null
  const fresh = (status, retries = 0) => ({ run: ++runs, version: 0, records: new Map(), excluded: new Set(),
    receipts: new Map(), cursor: 'start', offset: 0, seen: new Set(), held: null,
    status, retries, best: 0, retryAt: null, total: null })
  let state = fresh('reconnect')

  function summary() {
    const list = [...state.records.values()]
    const sizes = list.filter(m => m.estimatedBytes != null)
    const counts = key => Object.fromEntries(Object.entries(Object.groupBy(list, key))
      .map(([k, group]) => [k, group.length]))
    return {
      account, cutoff: demo.cutoff, status: state.status, complete: state.status === 'complete',
      total: state.total, processed: list.length, excludedAfterCutoff: state.excluded.size,
      threads: new Set(list.map(m => m.thread)).size,
      unread: list.filter(m => m.unread === true).length, read: list.filter(m => m.unread === false).length,
      unknownRead: list.filter(m => typeof m.unread !== 'boolean').length,
      senders: counts(m => m.sender), periods: counts(m => m.received?.slice(0, 7) ?? 'unknown'),
      estimatedBytes: sizes.reduce((n, m) => n + m.estimatedBytes, 0),
      known: sizes.length, missing: list.length - sizes.length, retryAt: state.retryAt
    }
  }
  function stop(status, phase, cause) {
    events.push({ phase, cause })
    state.status = status
    state.held = null
  }
  function revoke() {
    authorized = false
    generation++
    state.retryAt = null
    stop('reconnect', 'authorization', 'revoked')
  }
  const current = work => authorized && work.generation === generation && work.run === state.run &&
    work.reservation === state.held?.number && work.version === state.version && work.cursor === state.cursor

  // One worker at a time. An expired reservation can be taken over with a higher number.
  function reserve() {
    if (!authorized || !['pending', 'partial', 'waiting'].includes(state.status)) return null
    if (state.retryAt > now || state.held?.until > now) return null
    state.retryAt = null
    state.held = { number: ++reservations, until: now + lease }
    return { generation, run: state.run, reservation: reservations, version: state.version,
      cursor: state.cursor, offset: state.offset }
  }
  function fetch(work, { fault, error, from, empty, last, next } = {}) {
    if (!faults.includes(fault)) throw Error('Unknown fault')
    calls.push({ operation: 'list', account, offset: work.offset, scope })
    if (['revoked', 'quota', 'expired'].includes(fault)) return { failure: fault }
    const page = empty ? [] : rows.slice(from ?? work.offset, (from ?? work.offset) + 6)
    const records = []
    for (const [i, row] of page.entries()) {
      calls.push({ operation: 'get', account, id: row.id, format: 'metadata', headers: ['From'] })
      if (i === 2 && error) return { failure: 'interrupted' }
      records.push({ ...row })
    }
    const offset = empty || from != null ? work.offset : work.offset + page.length
    const done = last || (!empty && from == null && offset >= rows.length)
    return { records, offset, next: done ? null : next ?? 'page-' + offset + '-' + work.version }
  }
  // The budget belongs to the inventory: a rebuild keeps it and only going past the best count resets it.
  function fail(work, failure) {
    if (!current(work)) return 'obsolete'
    if (failure === 'revoked') return revoke()
    const [phase, cause] = { quota: ['list', 'quota'], expired: ['list', 'cursor-expired'],
      interrupted: ['get', 'interrupted'], storage: ['commit', 'storage'] }[failure]
    const retries = state.retries + 1
    if (failure === 'expired') state = { ...fresh('partial'), best: state.best }
    state.retries = retries
    if (retries > maxRetries) return stop('paused', phase, 'retry-limit')
    if (failure === 'quota') state.retryAt = now + 1000 * retries
    stop(failure === 'quota' ? 'waiting' : 'partial', phase, cause)
  }
  function commit(work, batch, { fault } = {}) {
    if (!authorized || work.generation !== generation || work.run !== state.run) return 'obsolete'
    const digest = JSON.stringify(batch)
    const receipt = state.receipts.get(work.version)
    if (receipt) return receipt.digest === digest ? receipt : 'conflict'
    if (!current(work)) return 'obsolete'
    if (batch.next !== null && (state.seen.has(batch.next) || batch.next === state.cursor))
      return stop('failed', 'list', 'cursor-cycle')
    const draft = { ...state, records: new Map(state.records), excluded: new Set(state.excluded),
      receipts: new Map(state.receipts), seen: new Set([...state.seen, state.cursor]) }
    for (const m of batch.records) {
      if (m.received > demo.cutoff) draft.excluded.add(m.id)
      else draft.records.set(m.id, m)
    }
    if (fault === 'disk') return fail(work, 'storage')
    const confirmed = draft.records.size + draft.excluded.size
    const saved = { version: state.version + 1, digest }
    draft.receipts.set(work.version, saved)
    state = { ...draft, version: saved.version, cursor: batch.next, offset: batch.offset, held: null,
      status: batch.next === null ? 'complete' : 'partial', retries: confirmed > state.best ? 0 : state.retries,
      best: Math.max(confirmed, state.best),
      retryAt: null, total: batch.total }
    if (batch.next === null) published = summary()
    return saved
  }
  function step(options = {}) {
    const work = reserve()
    if (!work) return summary()
    const batch = fetch(work, options)
    options.inFlight?.()
    if (batch.failure) fail(work, batch.failure)
    else commit(work, { ...batch, total: options.noTotal ? null : rows.length }, options)
    return summary()
  }
  const read = value => actor => actor === 'owner' ? structuredClone(value()) : 'denied'
  return {
    calls, events, step, reserve, fetch, commit, revoke,
    // Local reading survives disconnection. A refusal never says whether there is a report.
    report: read(summary), published: read(() => published),
    advance(ms) { now += ms },
    authorize(requested, granted = scope) {
      if (requested !== account || granted !== scope) return 'denied'
      generation++
      authorized = true
      state = fresh('pending')
      return 'pending'
    },
    restart() {
      if (!authorized) return 'denied'
      state = fresh('pending')
      return 'pending'
    },
    resume() {
      if (!authorized || state.status !== 'paused') return 'denied'
      Object.assign(state, { status: 'partial', retries: 0, retryAt: null })
      return 'partial'
    }
  }
}
