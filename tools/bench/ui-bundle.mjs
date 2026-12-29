// Build an offline copy for review outside the clone. No network dependencies.
import { readFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { createHash } from 'node:crypto'
import './ui-data.mjs'
const root = new URL('../../', import.meta.url)
const ui = new URL('docs/09-interface/', root)
const read = path => readFileSync(new URL(path, ui), 'utf8').replaceAll('\r\n', '\n')
const svg = name => 'data:image/svg+xml;base64,' + Buffer.from(read('../../assets/brand/' + name + '.svg')).toString('base64')
const scripts = []
const html = read('index.html')
  .replace('../../assets/brand/favicon.svg', svg('favicon'))
  .replace(/<link rel="stylesheet" href="([^"]+)">/g, (_, file) => '<style>' + read(file) + '</style>')
  .replace(/<script defer src="([^"]+)"><\/script>/g, (_, file) => {
    const source = read(file)
      .replaceAll("assets+'mailherd.svg", "'" + svg('mailherd'))
      .replaceAll("assets+'mailherd-dark.svg", "'" + svg('mailherd-dark'))
      .replaceAll("assets+'argos.svg", "'" + svg('argos'))
      .replaceAll("assets+'favicon.svg", "'" + svg('favicon'))
      .replaceAll('../../assets/brand/argos.svg', svg('argos'))
    scripts.push(source)
    return ''
  })
  .replace("script-src 'self'", () => 'script-src ' + scripts.map(source =>
    "'sha256-" + createHash('sha256').update(source).digest('base64') + "'").join(' '))
  .replace('</body>', () => scripts.map(s => '<script>' + s + '</script>').join('\n') + '</body>')
export { html }
if (import.meta.main) {
  mkdirSync(new URL('.local/', root), {recursive: true})
  writeFileSync(new URL('.local/MailHerd.html', root), html)
}
