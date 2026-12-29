// MH-P07. Local synthetic storage experiment, not an application connector.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmdirSync, statSync, unlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { DatabaseSync } from 'node:sqlite'

const mib = 1024 ** 2
const csv = new URL('../../docs/01-product/inventario.csv', import.meta.url)
const rows = readFileSync(csv, 'utf8').trim().split(/\r?\n/).slice(1)
  .map(line => line.split(',')).filter(row => row[0] === 'A')
assert.equal(rows.length, 12)
const page = 100

function measure(file, count, replay) {
  const size = () => existsSync(file) ? statSync(file).size : 0
  const before = size()
  assert.equal(before > 0, replay)
  const start = performance.now()
  const db = new DatabaseSync(file)
  assert.equal(db.prepare('PRAGMA journal_mode=WAL').get().journal_mode, 'wal')
  db.exec('PRAGMA synchronous=FULL')
  if (!replay) db.exec(`
    CREATE TABLE mail(provider TEXT, account TEXT, id TEXT, thread TEXT,
      sender TEXT, received TEXT, unread INTEGER, bytes INTEGER,
      PRIMARY KEY(provider,account,id)) WITHOUT ROWID;
    CREATE TABLE progress(provider TEXT, account TEXT, position INTEGER,
      PRIMARY KEY(provider,account)) WITHOUT ROWID;
  `)
  const put = db.prepare(`INSERT INTO mail VALUES ('mock','A',?,?,?,?,?,?)
    ON CONFLICT(provider,account,id) DO NOTHING`)
  const save = db.prepare(`INSERT INTO progress VALUES ('mock','A',?)
    ON CONFLICT(provider,account) DO UPDATE SET position=excluded.position`)
  const cursor = db.prepare("SELECT position FROM progress WHERE provider='mock' AND account='A'")
  const total = db.prepare("SELECT count(*) n FROM mail WHERE provider='mock' AND account='A'")
  let inserted = 0
  let cancelOnce = !replay
  for (let base = 0; base < count;) {
    db.exec('BEGIN IMMEDIATE')
    for (let i = base; i < base + page; i++) {
      const [, id, thread, sender, received, unread, bytes] = rows[i % rows.length]
      const suffix = '-' + Math.floor(i / rows.length)
      inserted += put.run(id + suffix, thread + suffix, sender, received,
        Number(unread), bytes === '' ? null : Number(bytes)).changes
    }
    save.run(base + page)
    if (cancelOnce) {
      // Simulate cancellation before commit, then repeat the same page.
      db.exec('ROLLBACK')
      assert.equal(cursor.get(), undefined)
      assert.equal(total.get().n, 0)
      inserted = 0
      cancelOnce = false
    } else {
      db.exec('COMMIT')
      base += page
    }
  }
  assert.equal(cursor.get().position, count)
  assert.equal(total.get().n, count)
  assert.equal(inserted, replay ? 0 : count)
  db.close()
  console.log(JSON.stringify({ count, replay, seconds: (performance.now() - start) / 1000,
    rssMiB: process.resourceUsage().maxRSS / 1024, diskMiB: (size() - before) / mib,
    inserted, errors: 0 }))
}

if (process.argv[2] === '--sample') {
  assert.ok([100000, 500000].includes(Number(process.argv[4])))
  assert.ok(['clean', 'repeat'].includes(process.argv[5]))
  measure(process.argv[3], Number(process.argv[4]), process.argv[5] === 'repeat')
} else {
  console.log(process.version, process.versions.sqlite, process.platform, process.arch)
  for (const count of [100000, 500000]) {
    const clean = []
    for (let run = 1; run <= 3; run++) {
      const dir = mkdtempSync(join(tmpdir(), 'mailherd-'))
      const file = join(dir, 'sample.db')
      try {
        for (const mode of run === 3 ? ['clean', 'repeat'] : ['clean']) {
          const child = spawnSync(process.execPath, [fileURLToPath(import.meta.url),
            '--sample', file, String(count), mode], { encoding: 'utf8' })
          assert.equal(child.status, 0, child.stderr)
          const result = JSON.parse(child.stdout)
          console.log(JSON.stringify({ run, ...result }))
          if (mode === 'clean') clean.push(result)
        }
      } finally {
        for (const suffix of ['', '-wal', '-shm', '-journal']) {
          if (existsSync(file + suffix)) unlinkSync(file + suffix)
        }
        rmdirSync(dir)
      }
    }
    const median = key => clean.map(r => r[key]).sort((a, b) => a - b)[1]
    console.log(JSON.stringify({ count, median: ['seconds', 'rssMiB', 'diskMiB'].map(median) }))
  }
}
