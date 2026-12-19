// Takes the screenshots in docs/images from the sample feeds, with a library of its own.
// Run `just screenshots`, which builds fft first.
import { spawn, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium, devices } from '@playwright/test'

const root = fileURLToPath(new URL('../..', import.meta.url))
const samples = join(root, 'examples/feeds')
const images = join(root, 'docs/images')
const fft = join(root, 'target/release/fft')
const origin = 'http://127.0.0.1:4180'
// Shortly after the newest sample article.
const now = new Date('2026-12-18T12:00:00Z')

const types = { '.html': 'text/html', '.svg': 'image/svg+xml', '.xml': 'application/atom+xml' }
const site = createServer(async (request, response) => {
  const path = normalize(new URL(request.url, 'http://localhost').pathname)
  const file = join(samples, path.endsWith('/') ? path + 'index.html' : path)
  try {
    const body = await readFile(file)
    response.writeHead(200, { 'content-type': types[extname(file)] ?? 'text/plain' }).end(body)
  } catch {
    response.writeHead(404).end()
  }
})
// The sample feeds have this port in their addresses.
site.listen(8000, '127.0.0.1')
await once(site, 'listening')

const home = await mkdtemp(join(tmpdir(), 'fft-screenshots-'))
const env = { ...process.env, FFT_CONFIG_DIR: join(home, 'config'), FFT_DATA_DIR: join(home, 'data') }
const run = (...args) => JSON.parse(execFileSync(fft, ['--json', ...args], { env }))
let server, browser
try {
  run('import', join(samples, 'subscriptions.opml'))
  server = spawn(fft, ['serve', '--port', new URL(origin).port], { env, stdio: 'ignore' })
  const api = (path, body) => fetch(origin + '/api/' + path, body && {
    method: 'PATCH', headers: { origin, 'content-type': 'application/json' }, body: JSON.stringify(body),
  })
  /** Waits until a list in the API has what the screenshots need. */
  async function until(path, isReady) {
    for (let attempt = 0; attempt < 120; attempt++) {
      const answer = await api(path).then(response => response.json()).catch(() => null)
      if (answer && isReady(answer)) return answer
      await new Promise(resolve => setTimeout(resolve, 500))
    }
    throw new Error(`${path} didn't get ready`)
  }
  await until('feeds', feeds => feeds.length === 5 && feeds.every(feed => feed.last_success_at && feed.icon))
  const entries = run('entries', '--limit', '100')
  const find = title => entries.find(entry => entry.title.includes(title)).id
  for (const [patch, titles] of [
    [{ read: true }, ['Winter timetable', 'toast', 'satellite', 'Boots', 'Naming', 'minus 400']],
    [{ starred: true }, ['lighthouse', 'rye loaf', 'four moons']],
  ]) {
    const response = await api('entries/state', { ids: titles.map(find), ...patch })
    if (!response.ok) throw new Error(`entries/state: ${response.status}`)
  }
  run('tag', 'add', 'Weekend', String(find('lighthouse')), String(find('rye loaf')), String(find('ridge')))

  browser = await chromium.launch()
  async function shoot(device, steps) {
    const context = await browser.newContext({
      ...device, baseURL: origin, colorScheme: 'light', reducedMotion: 'reduce', locale: 'en-GB', timezoneId: 'UTC',
    })
    const page = await context.newPage()
    await page.clock.setFixedTime(now)
    await page.goto('/')
    await steps(page, async name => {
      await page.waitForLoadState('load')
      await page.evaluate(() => Promise.all([
        document.fonts.ready, ...[...document.images].filter(image => image.loading !== 'lazy').map(image => image.decode()),
      ]))
      await page.screenshot({ path: join(images, name + '.png'), animations: 'disabled', caret: 'hide' })
    })
    await context.close()
  }
  const open = page => page.getByText('The lighthouse opens its doors').first().click()
  const shown = page => page.getByRole('img', { name: /A lighthouse on a cliff/ }).waitFor()
  // First, while the article is still unread.
  await shoot(devices['Pixel 7'], async (page, save) => {
    await page.getByText('The lighthouse opens its doors').first().waitFor()
    await save('phone-list')
    await open(page)
    await shown(page)
    await save('phone-article')
  })
  await shoot({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2 }, async (page, save) => {
    await page.getByRole('button', { name: 'All', exact: true }).click()
    await open(page)
    await shown(page)
    await save('reader')
  })
} finally {
  await browser?.close()
  if (server && server.exitCode === null) {
    server.kill()
    await once(server, 'exit')
  }
  site.close()
  await rm(home, { recursive: true, force: true })
}
