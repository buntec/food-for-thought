import { createServer, type Server, type ServerResponse } from 'node:http'
import type { AddressInfo } from 'node:net'
import { expect, test, type BrowserContext, type Page } from '@playwright/test'

// A small library behind a real event stream, shared by every page of the context.
class Library {
  entries = Array.from({ length: 100 }, (_, i) => this.entry(100 - i))
  feed = { id: 1, title: 'Journal', url: 'https://example.org', folder_id: null, last_error: null as string | null }
  text = '<p>Article text</p>'.repeat(80)
  streams = new Set<ServerResponse>()
  connections = 0
  down = false
  status = 200
  server!: Server

  entry(id: number) {
    return { id, title: 'Story ' + id, feed_id: 1, read: false, starred: false, fetched_at: 1700000000 }
  }

  async start(context: BrowserContext) {
    this.server = createServer((_, response) => {
      this.connections++
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      response.write('retry: 100\ndata: {"type":"reload"}\n\n')
      this.streams.add(response)
      response.on('close', () => this.streams.delete(response))
    })
    await new Promise<void>(resolve => this.server.listen(0, '127.0.0.1', resolve))
    const url = `http://127.0.0.1:${(this.server.address() as AddressInfo).port}/`
    await context.route('**/api/**', async route => {
      const request = route.request()
      const { pathname, searchParams: params } = new URL(request.url())
      if (this.down) return route.abort()
      if (this.status !== 200) return route.fulfill({ status: this.status })
      if (pathname === '/api/events') return route.continue({ url })
      await route.fulfill({ json: this.answer(pathname.slice(5), params, request.postDataJSON()) })
    })
  }

  answer(path: string, params: URLSearchParams, body: { ids: number[], read?: boolean, starred?: boolean }) {
    switch (path) {
      case 'health': return {}
      case 'feeds': return [{ ...this.feed, unread: this.entries.filter(e => !e.read).length }]
      case 'folders': return []
      case 'entries': {
        const snapshot = Number(params.get('snapshot') ?? this.entries[0].id)
        const before = Number(params.get('before') ?? Infinity)
        const limit = Number(params.get('limit') ?? 50)
        const found = this.entries.filter(e => e.id <= snapshot && e.id < before
          && !(params.has('unread') && e.read) && !(params.has('starred') && !e.starred))
        const entries = found.slice(0, limit)
        return { entries, snapshot, next_before: found.length > limit ? entries.at(-1)!.id : null }
      }
      case 'entries/lookup': return this.entries.filter(e => body.ids.includes(e.id))
      case 'entries/state': {
        const { ids, ...patch } = body
        this.entries.filter(e => ids.includes(e.id)).forEach(e => Object.assign(e, patch))
        this.send({ type: 'state' })
        return { updated: ids.length }
      }
      default: return { entry: this.entries.find(e => 'entries/' + e.id === path), content_html: this.text }
    }
  }

  send(event: object) {
    this.streams.forEach(stream => stream.write(`data: ${JSON.stringify(event)}\n\n`))
  }

  arrive(count: number) {
    for (let i = 0; i < count; i++) this.entries.unshift(this.entry(this.entries[0].id + 1))
  }

  set(id: number, patch: { read?: boolean, starred?: boolean }) {
    Object.assign(this.entries.find(e => e.id === id)!, patch)
  }

  disconnect() {
    this.streams.forEach(stream => stream.destroy())
  }

  stop() {
    this.disconnect()
    this.server.close()
  }
}

let library: Library

test.beforeEach(async ({ context, page }) => {
  library = new Library()
  await library.start(context)
  await page.goto('/')
  await expect(page.getByText('Story 100', { exact: true })).toBeVisible()
  await expect.poll(() => library.streams.size).toBe(1)
})

test.afterEach(() => library.stop())

const region = (page: Page) => page.getByRole('region', { name: 'Entries' })
const row = (page: Page, id: number) => region(page).getByRole('link', { name: new RegExp(`Story ${id} `) })
const top = (page: Page, id: number) => row(page, id).evaluate(el => el.getBoundingClientRect().top)

async function hide(page: Page, hidden: boolean) {
  await page.evaluate(state => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: state })
    document.dispatchEvent(new Event('visibilitychange'))
  }, hidden ? 'hidden' : 'visible')
}

test('new entries while reading leave the list and article in place', async ({ page }) => {
  await region(page).evaluate(el => el.parentElement!.scrollTop = 900)
  await row(page, 83).click()
  const article = page.getByRole('article')
  await expect(article).toBeVisible()
  await expect(page.getByRole('link', { name: 'All feeds 99' })).toBeVisible()
  const paragraph = article.getByText('Article text').nth(40)
  await paragraph.evaluate(el => el.scrollIntoView())
  const position = () => paragraph.evaluate(el => el.getBoundingClientRect().top)
  const before = [await top(page, 83), await position()]

  library.arrive(3)
  library.send({ type: 'entries', added: 3 })
  const notice = page.getByRole('button', { name: '3 new entries' })
  await expect(notice).toBeVisible()
  await expect(page.getByRole('link', { name: 'All feeds 102' })).toBeVisible()
  expect([await top(page, 83), await position()]).toEqual(before)
  await expect(row(page, 103)).toHaveCount(0)

  await notice.click()
  await expect(row(page, 103)).toBeInViewport()
  await expect(notice).toHaveCount(0)
  expect(await position()).toBe(before[1])
})

test('an edited article waits for the reader', async ({ page }) => {
  await row(page, 100).click()
  await expect(page.getByRole('article')).toContainText('Article text')
  library.text = '<p>Corrected</p>'
  library.send({ type: 'entries', added: 0 })
  const update = page.getByRole('button', { name: 'Show updated article' })
  await expect(update).toBeVisible()
  await expect(page.getByRole('article')).toContainText('Article text')
  await update.click()
  await expect(page.getByRole('article')).toHaveText('Corrected')
  await expect(update).toHaveCount(0)
})

test('changes elsewhere update rows, the open article and feed status', async ({ page }) => {
  await row(page, 100).click()
  await expect(page.getByRole('button', { name: 'Mark unread' })).toBeVisible()
  library.set(100, { read: false, starred: true })
  library.set(99, { read: true })
  library.send({ type: 'state' })
  await expect(row(page, 100)).toHaveAccessibleName(/★ Story 100 Unread/)
  await expect(row(page, 99)).toHaveAccessibleName(/Story 99 Read/)
  await expect(page.getByRole('button', { name: 'Unstar' })).toBeVisible()
  // The open article must not mark itself read again.
  await expect(page.getByRole('button', { name: 'Mark read', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'All feeds 99' })).toBeVisible()

  library.send({ type: 'fetch', feed_id: 1, active: true })
  await expect(page.getByLabel('Refreshing')).toBeVisible()
  library.feed.last_error = 'Timed out'
  library.send({ type: 'fetch', feed_id: 1, active: false })
  library.send({ type: 'refresh', completed: 1, failed: 1 })
  await expect(page.getByLabel('Refresh failed')).toBeVisible()
  await expect(page.getByLabel('Refreshing')).toHaveCount(0)
})

test('rows that start to match or disappear above do not move the visible ones', async ({ page }) => {
  library.set(98, { read: true })
  await page.reload()
  await expect(row(page, 99)).toBeVisible()
  await expect(row(page, 98)).toHaveCount(0)
  await region(page).evaluate(el => el.parentElement!.scrollTop = 900)
  await expect(row(page, 80)).toBeInViewport()
  const before = await top(page, 80)
  library.set(98, { read: false })
  library.send({ type: 'state' })
  await expect(page.getByRole('link', { name: 'All feeds 100' })).toBeVisible()
  await expect.poll(() => region(page).evaluate(el => el.parentElement!.scrollTop)).toBeGreaterThan(900)
  expect(Math.abs(await top(page, 80) - before)).toBeLessThan(1)
  library.entries = library.entries.filter(e => e.id < 97)
  library.send({ type: 'entries', added: 0 })
  await expect(page.getByRole('link', { name: 'All feeds 96' })).toBeVisible()
  await expect.poll(() => region(page).evaluate(el => el.parentElement!.scrollTop)).toBeLessThan(900)
  expect(Math.abs(await top(page, 80) - before)).toBeLessThan(1)
})

test('reconnects after an outage and catches up without a reload', async ({ page }) => {
  await page.evaluate(() => { document.body.dataset.kept = 'yes' })
  library.down = true
  library.disconnect()
  await expect(page.getByText('Reconnecting…')).toBeVisible()
  library.arrive(2)
  library.set(100, { read: true })
  library.down = false
  await expect(page.getByRole('button', { name: '2 new entries' })).toBeVisible()
  await expect(row(page, 100)).toHaveAccessibleName(/Story 100 Read/)
  await expect(page.getByRole('link', { name: 'All feeds 101' })).toBeVisible()
  await expect(page.getByText('Reconnecting…')).toHaveCount(0)
  expect(await page.evaluate(() => document.body.dataset.kept)).toBe('yes')
})

test('replaces a connection that went silent during sleep', async ({ page }) => {
  await page.clock.install()
  await page.reload()
  await expect(row(page, 100)).toBeVisible()
  await expect.poll(() => library.streams.size).toBe(1)
  const { connections } = library
  library.arrive(1)
  await page.clock.fastForward('10:00')
  await expect.poll(() => library.connections).toBe(connections + 1)
  await page.clock.runFor(1000)
  await expect(page.getByRole('button', { name: '1 new entry' })).toBeVisible()
})

test('an expired session on the stream returns to sign-in', async ({ page }) => {
  library.status = 401
  library.disconnect()
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
})

test('tabs follow each other and hidden tabs hold no connection', async ({ context, page }) => {
  const other = await context.newPage()
  await other.goto('/')
  await expect(row(other, 100)).toBeVisible()
  await expect.poll(() => library.streams.size).toBe(2)
  await row(page, 100).click()
  await page.getByRole('button', { name: 'Star', exact: true }).click()
  await expect(row(other, 100)).toHaveAccessibleName(/★ Story 100 Read/)
  await expect(other.getByRole('link', { name: 'All feeds 99' })).toBeVisible()

  await hide(other, true)
  await expect.poll(() => library.streams.size).toBe(1)
  await row(page, 99).click()
  await expect(page.getByRole('link', { name: 'All feeds 98' })).toBeVisible()
  await expect(other.getByRole('link', { name: 'All feeds 99' })).toBeVisible()
  await hide(other, false)
  await expect(row(other, 99)).toHaveAccessibleName(/Story 99 Read/)
  await expect(other.getByRole('link', { name: 'All feeds 98' })).toBeVisible()
})
