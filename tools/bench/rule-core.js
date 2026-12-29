// Shared by the offline prototype and Node's synthetic laboratory.
'use strict'
function createRuleEngine(assert) {
  const targeted = ['classify', 'label', 'move']
  const actions = [...targeted, 'archive', 'quarantine', 'protect', 'reviewSubscription']
  const text = value => typeof value === 'string' && value.trim() !== '' && value.length <= 160
  const numeric = ['ageDays', 'estimatedBytes']
  const flags = ['unread', 'starred', 'listHeader']
  const codes = ['ready', 'temporary', 'unknown', 'unsupported', 'denied']

  function shape(obj, keys) {
    assert(obj && typeof obj === 'object' && !Array.isArray(obj))
    assert(Object.keys(obj).every(k => keys.includes(k)))
  }

  function validate(book) {
    shape(book, ['schema', 'revision', 'rules'])
    assert(book.schema === 1 && Number.isSafeInteger(book.revision) && book.revision > 0)
    assert(Array.isArray(book.rules) && book.rules.length > 0 && book.rules.length <= 100)
    let nodes = 0
    function check(expr, depth = 1) {
      assert(depth <= 8 && ++nodes <= 1000)
      if (Object.hasOwn(expr, 'not')) {
        shape(expr, ['not'])
        return check(expr.not, depth + 1)
      }
      for (const op of ['all', 'any']) {
        if (!Object.hasOwn(expr, op)) continue
        shape(expr, [op])
        assert(Array.isArray(expr[op]) && expr[op].length)
        return expr[op].forEach(child => check(child, depth + 1))
      }
      const f = expr.field
      const op = Object.keys(expr).find(k => k !== 'field')
      shape(expr, ['field', op])
      if (numeric.includes(f)) {
        assert(['eq', 'gte', 'lt'].includes(op) && Number.isSafeInteger(expr[op]) && expr[op] >= 0)
      } else if (flags.includes(f)) assert(op === 'eq' && typeof expr.eq === 'boolean')
      else if (f === 'label') assert(op === 'has' && text(expr.has))
      else assert(['sender', 'domain', 'kind'].includes(f) && op === 'eq' && text(expr.eq))
    }
    const ids = new Set()
    for (const rule of book.rules) {
      shape(rule, ['id', 'when', 'except', 'action', 'target'])
      assert(text(rule.id) && /^[a-z0-9-]+$/.test(rule.id) && !ids.has(rule.id))
      ids.add(rule.id)
      assert(actions.includes(rule.action))
      assert(targeted.includes(rule.action) ? text(rule.target) : !Object.hasOwn(rule, 'target'))
      check(rule.when)
      if (Object.hasOwn(rule, 'except')) check(rule.except)
    }
  }

  // null denotes insufficient evidence, including under negation.
  const invert = v => v === null ? null : !v
  const every = xs => xs.includes(false) ? false : xs.includes(null) ? null : true
  function evaluate(expr, fields, missing, checks, path) {
    const child = (node, key) => evaluate(node, fields, missing, checks, path + '.' + key)
    if (expr.not) return invert(child(expr.not, 'not'))
    if (expr.all) return every(expr.all.map((x, i) => child(x, 'all.' + i)))
    if (expr.any) return invert(every(expr.any.map((x, i) => invert(child(x, 'any.' + i)))))
    const result = compare(expr, fields)
    if (result === null) missing.add(expr.field)
    checks.push({ path, field: expr.field, result })
    return result
  }

  function compare(expr, fields) {
    const f = expr.field
    const value = fields[f]
    const valid = numeric.includes(f) ? Number.isSafeInteger(value) && value >= 0
      : flags.includes(f) ? typeof value === 'boolean'
      : f === 'label' ? Array.isArray(value) && value.every(text) : text(value)
    if (!valid) return null
    if ('gte' in expr) return value >= expr.gte
    if ('lt' in expr) return value < expr.lt
    if ('has' in expr) return value.includes(expr.has)
    return value === expr.eq
  }

  function simulate(book, messages, ctx) {
    assert(ctx.simulation === 'ready' && text(ctx.account) && text(ctx.revision))
    validate(book)
    const cutoff = Date.parse(ctx.cutoff)
    assert(Number.isFinite(cutoff))
    return messages.filter(m => m.account === ctx.account).map(m => {
      const fields = { ...m, domain: m.sender?.split('@')[1]?.toLowerCase(),
        ageDays: Math.floor((cutoff - Date.parse(m.received)) / 86400000) }
      const trace = book.rules.map(rule => {
        const missing = new Set()
        const checks = []
        const match = evaluate(rule.when, fields, missing, checks, 'when')
        const except = rule.except ? evaluate(rule.except, fields, missing, checks, 'except') : false
        return { rule: rule.id, action: rule.action, target: rule.target, match, except,
          applies: every([match, invert(except)]), missing: [...missing], checks }
      })
      const base = { account: ctx.account, id: m.id, inventory: ctx.revision,
        rules: book.revision, cutoff: ctx.cutoff, trace }
      const stop = reason => ({ ...base, reason, proposals: [] })
      const hits = trace.filter(r => r.applies === true)
      if (m.starred === true || hits.some(r => r.action === 'protect')) return stop('protected')
      if (m.starred !== false || trace.some(r => r.action === 'protect' && r.applies === null))
        return stop('protection-unknown')
      const unique = new Map()
      for (const { action, target } of hits) unique.set(JSON.stringify([action, target]), { action, target })
      const effects = [...unique.values()]
      if (!effects.length) return stop(trace.some(r => r.applies === null) ? 'incomplete' : 'no-match')
      const location = r => ['move', 'quarantine', 'archive'].includes(r.action)
      if (effects.filter(location).length > 1) return stop('conflict')
      if (effects.some(location) && trace.some(r => location(r) && r.applies === null))
        return stop('location-unknown')
      const proposals = effects.map(effect => {
        const status = ctx.capability(effect, m)
        return { ...effect, status: codes.includes(status) ? status : 'unknown' }
      })
      return { ...base, reason: 'simulation', proposals }
    })
  }

  return { validate, simulate }
}

if (typeof module !== 'undefined') module.exports = createRuleEngine
