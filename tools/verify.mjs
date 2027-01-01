import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { dirname, posix } from 'node:path'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'
process.chdir(dirname(fileURLToPath(new URL('../package.json', import.meta.url))))
const read = file => readFileSync(file, 'utf8').replaceAll('\r\n', '\n')
const expected = read('.nvmrc').trim()
assert.equal(process.versions.node, expected, 'Use Node ' + expected)
const pkg = JSON.parse(read('package.json'))
assert.equal(pkg.engines.node, expected)
const run = (...args) => execFileSync(process.execPath, args, { stdio: 'inherit' })
const files = new Set(execFileSync('git', ['ls-files', '-co', '--exclude-standard', '-z'],
  { encoding: 'utf8' }).split('\0').filter(Boolean))
let links = 0
let graphics = 0
for (const file of files) {
  if (!/^(docs\/|assets\/brand\/|tools\/|\.github\/|[^/]+$)/.test(file)) continue
  if (/\.[cm]?js$/.test(file)) run('--check', file)
  if (file.endsWith('.json')) JSON.parse(read(file))
  if (file.endsWith('.svg')) {
    const svg = read(file)
    assert.match(svg, /<svg\b[^>]*\bviewBox="[^"]+"/, file)
    assert.match(svg, /<\/svg>\s*$/, file)
    assert.doesNotMatch(svg, /<script\b|<foreignObject\b|\bon\w+\s*=|\bhref\s*=|url\(\s*[^#]/i, file)
    graphics++
  }
  if (!/\.(md|html)$/.test(file)) continue
  for (const [, ref] of read(file).matchAll(/\]\(([^)]+)\)|\b(?:src|srcset|href)="([^"]+)"/g)
    .map(m => [m[0], m[1] ?? m[2]])) {
    if (/^(https?:|mailto:|data:)/i.test(ref)) continue
    const [path, fragment] = ref.split('#')
    const target = path ? posix.join(posix.dirname(file), decodeURIComponent(path)) : file
    assert(files.has(target), file + ' -> ' + ref)
    const content = read(target)
    if (fragment) {
      const headings = [...content.matchAll(/^#+ (.+)$/gm)].map(m =>
        m[1].toLowerCase().replace(/[^\p{L}\p{N} _-]/gu, '').replaceAll(' ', '-'))
      assert(headings.includes(fragment) || content.includes('id="' + fragment + '"'), file + ' -> ' + ref)
    }
    links++
  }
}
console.log({ node: expected, links, graphics })
const { html } = await import('./bench/ui-bundle.mjs')
assert(html.includes('data:image/svg+xml;base64,'))
assert.doesNotMatch(html, /<script[^>]+src=|rel="stylesheet"|assets\/brand\/[^'"]+\.svg/)
assert.equal(html.match(/<script>/g)?.length, 3)
run('--test', '--test-isolation=none', 'tools/bench/capabilities.mjs',
  'tools/bench/rules.test.mjs', 'tools/bench/agents.test.mjs', 'tools/bench/poc.test.mjs', 'tools/window.test.mjs')
