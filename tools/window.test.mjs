// The rule form and its result, with the real window script and a minimal page.
import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import vm from 'node:vm'

const source = readFileSync(new URL('../apps/desktop/ui/app.js', import.meta.url), 'utf8')
const mebibyte = 1024 * 1024

/** An element that remembers what is found inside it. */
function element() {
  const found = new Map()
  return {
    dataset: {}, style: {}, children: [], value: '', textContent: '', innerHTML: '', listeners: {},
    // What `required min` mean in a browser for a number.
    get validity() { return { valid: this.number ? Number(this.value) >= 0.001 : true } },
    querySelector(selector) {
      if (!found.has(selector)) found.set(selector, element())
      return found.get(selector)
    },
    querySelectorAll: () => [], closest: () => null, setAttribute() {}, removeAttribute() {}, insertAdjacentHTML() {},
    addEventListener(type, listener) { this.listeners[type] = listener },
    focus() { this.focused = true }
  }
}
function openWindow(answer) {
  const calls = []
  const document = Object.assign(element(), { documentElement: element(), hidden: false })
  const invoke = async (command, args) => {
    if (command === 'overview') return { items: [], authorizing: false, outlookAvailable: false }
    calls.push({ command, args: structuredClone(args) })
    return answer
  }
  const context = vm.createContext({
    window: { __TAURI__: { core: { invoke } } }, document, setInterval() {}, setTimeout, clearTimeout, crypto,
    matchMedia: () => ({ matches: false, addEventListener() {} })
  })
  vm.runInContext(source, context)
  vm.runInContext("rulesOpen = { account: 'A', attempt: 0, created: 1, busy: false }", context)
  const rule = element()
  document.querySelector('#rules-list').children.push(rule)
  rule.querySelector('[data-field=action]').value = 'archive'
  const field = (name, part = 'when') => rule.querySelector('[data-part=' + part + ']').querySelector('[data-field=' + name + ']')
  for (const part of ['when', 'except']) field('size', part).number = true
  field('days').value = field('days', 'except').value = ''
  const submit = () => document.querySelector('#rules-form').listeners.submit({ preventDefault() {} })
  return { calls, context, document, field, submit, run: code => vm.runInContext(code, context) }
}
const answer = (outcomes = {}, extra = {}) => {
  const names = ['protected', 'protectionUnknown', 'archive', 'reviewNeeded', 'incomplete', 'noMatch']
  return {
    account: 'A', complete: true, fromPublished: false, starredKnown: false, cutoff: 1772323200000, total: 3,
    outcomes: { ...Object.fromEntries(names.map(n => [n, 0])), ...outcomes },
    examples: Object.fromEntries(names.map(n => [n, []])),
    rules: [{ id: 'regla-1', action: 'archive', matched: 0, exempted: 0, applied: 0, unknown: 0, missing: {} }], ...extra
  }
}
const settled = () => new Promise(resolve => setTimeout(resolve))

for (const part of ['when', 'except']) {
  test('a chosen size comparison without a limit is asked for, not ignored: ' + part, async () => {
    const page = openWindow(answer())
    page.field('unread').value = 'false'
    page.field('limit', part).value = 'max'
    page.submit()
    await settled()
    assert.deepEqual(page.calls, [])
    assert.equal(page.field('size', part).focused, true)
    assert.match(page.document.querySelector('#rules-error').textContent, /escribe el límite de tamaño/)
  })
}
test('the size starts off and its limit is required once it is on', () => {
  const html = openWindow(answer()).run("conditionFields('x-', '')")
  assert.match(html, /data-field="limit"><option value="">Cualquiera</)
  assert.match(html, /data-field="size"[^>]* required disabled>/)
})
test('a size in MiB keeps its exact meaning in whole bytes', async () => {
  for (const [comparison, size, name, matches] of [
    ['min', '0.2', 'minBytes', (bytes, limit) => bytes >= limit],
    ['max', '1.04', 'maxBytesExclusive', (bytes, limit) => bytes < limit],
    ['min', '1.5', 'minBytes', (bytes, limit) => bytes >= limit],
    ['max', '2', 'maxBytesExclusive', (bytes, limit) => bytes < limit]
  ]) {
    const page = openWindow(answer())
    page.field('limit').value = comparison
    page.field('size').value = size
    page.submit()
    await settled()
    const [{ command, args }] = page.calls
    assert.equal(command, 'simulate_rules')
    const limit = args.rules[0].when[0][name]
    for (const bytes of [Math.floor(size * mebibyte) - 1, Math.floor(size * mebibyte), Math.ceil(size * mebibyte), Math.ceil(size * mebibyte) + 1]) {
      assert.equal(matches(bytes, limit), matches(bytes, size * mebibyte), comparison + ' ' + size + ': ' + bytes)
    }
  }
})
test('the result says that stars are unknown even when nothing would be archived', () => {
  const page = openWindow(answer())
  const shown = data => {
    page.context.data = data
    return page.run("simulationHtml(data, [{ id: 'regla-1', action: 'protect', when: [{ unread: true }], except: [] }])")
  }
  const warning = /no sabe qué mensajes tienes destacados/
  assert.match(shown(answer({ protected: 3 })), warning)
  assert.match(shown(answer({ archive: 3 })), warning)
  assert.doesNotMatch(shown(answer({ archive: 3 }, { starredKnown: true })), warning)
})
test('the size is described as it was typed and its range is explained', async () => {
  const page = openWindow(answer())
  for (const [bytes, text] of [[209716, 'de menos de 0,2 MiB'], [1090520, 'de menos de 1,04 MiB'], [1049, 'de menos de 0,001 MiB']]) {
    assert.equal(page.run('conditionText({ maxBytesExclusive: ' + bytes + ' })'), text)
  }
  page.field('limit').value = 'max'
  page.field('size').value = '0.0005'
  page.submit()
  await settled()
  assert.deepEqual(page.calls, [])
  assert.match(page.document.querySelector('#rules-error').textContent, /entre 0,001 y 1\.048\.576 MiB/)
})
test('senders and rule texts are shown as text', () => {
  const page = openWindow(answer())
  const hostile = '<img src=x onerror=alert(1)>'
  const data = answer({ archive: 1 })
  data.examples.archive = [{ sender: hostile, received: null, unread: null, estimatedBytes: null, appliedRules: ['regla-1'], unknownRules: [] }]
  Object.assign(page.context, { data, rules: [{ id: 'regla-1', action: 'archive', when: [{ sender: hostile }], except: [{ domain: hostile }] }] })
  const html = page.run('simulationHtml(data, rules)')
  assert.doesNotMatch(html, /<img/)
  assert.equal(html.split('&#60;img').length, 4)
})
