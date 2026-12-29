import { createServer, type Server, type ServerResponse } from 'node:http'
import type { AddressInfo } from 'node:net'
import { expect, test, type BrowserContext, type Page } from '@playwright/test'
import type { Entry, EntryPage } from '../src/api.generated'
import { openFeedPlugins, openPluginSettings } from './layout'
import { tailscale } from './fixture'
import { pluginLists, score } from './pluginLists'
import { endpoint, hn, valuePage } from './values'

// A small library behind a real event stream, shared by every page of the context.
class Library {
  entries = Array.from({ length: 100 }, (_, i) => this.entry(100 - i))
  definitions?: EntryPage['field_definitions']
  feed = { id: 1, source: 'feed', title: 'Journal', url: 'https://example.org', folder_id: null as number | null, last_error: null as string | null }
  text = '<p>Article text</p>'.repeat(80)
  streams = new Set<ServerResponse>()
  connections = 0
  down = false
  status = 200
  requests: string[] = []
  // Delays the answers, which are already computed, of matching requests.
  hold?: (url: URL) => Promise<void> | undefined
  server!: Server

  entry(id: number) {
    return { id, fields: undefined as Entry['fields'], tag_ids: [] as number[], title: 'Story ' + id, feed_id: 1, read: false, starred: false, fetched_at: 1700000000 }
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
      const target = new URL(request.url())
      const { pathname, searchParams: params } = target
      this.requests.push(pathname + target.search)
      if (this.down) return route.abort()
      if (this.status !== 200) return route.fulfill({ status: this.status })
      if (pathname === '/api/entries' && params.has('sort') && !this.definitions?.['hn.points']) {
        return route.fulfill({ status: 400, json: { code: 'invalid_request' } })
      }
      if (pathname === '/api/events') return route.continue({ url })
      const json = structuredClone(this.answer(pathname.slice(5), params, request.postDataJSON()))
      await this.hold?.(target)
      // The page may have given up on a delayed request.
      await route.fulfill({ json }).catch(() => {})
    })
  }

  answer(path: string, params: URLSearchParams, body: { ids: number[], read?: boolean, starred?: boolean }) {
    switch (path) {
      case 'health': return {}
      case 'feeds': return [{ ...this.feed, unread: this.entries.filter(e => !e.read).length }]
      case 'tags': return []
      case 'retention': return { current: 'forever', default_policy: 'forever', count: 0, examples: [], token: '', saved: false }
      case 'tailscale': return tailscale.off
      case 'folders': return [{ id: 2, name: 'Science', unread: 0 }]
      case 'entries': {
        const snapshot = Number(params.get('snapshot') ?? this.entries[0].id)
        const before = Number(params.get('before') ?? Infinity)
        const limit = Number(params.get('limit') ?? 50)
        const ranked = params.has('q')
        const found = this.entries.filter(e => e.id <= snapshot && (ranked || e.id < before)
          && e.id > Number(params.get('after') ?? 0)
          && (!params.has('folder_id') || this.feed.folder_id === Number(params.get('folder_id')))
          && !(params.has('unread') && e.read) && !(params.has('starred') && !e.starred))
        if (params.has('sort')) {
          expect(JSON.parse(params.get('sort')!)).toEqual({ key: 'hn.points', type: 'number', descending: true })
          expect(params.has('before')).toBe(false)
          const points = (e: typeof found[number]) => Number(e.fields?.['hn.points'])
          const matches = found.sort((a, b) => points(b) - points(a))
            .filter(e => !params.has('cursor') || points(e) < Number(params.get('cursor')!.slice(1)))
          const entries = matches.slice(0, limit)
          return { entries, snapshot, field_definitions: this.definitions, next_before: null,
            next_cursor: matches.length > limit ? '+' + points(entries.at(-1)!) : undefined }
        }
        if (ranked) {
          // Even IDs first, then odd, with a fractional cursor unlike the ID.
          const score = (id: number) => (id % 2) - id / 1000
          if (params.has('before')) {
            expect(params.get('score')).toBe(String(score(before)))
            expect(params.get('snapshot')).toBe(String(snapshot))
          }
          const matches = found.sort((a, b) => score(a.id) - score(b.id))
            .filter(e => !params.has('before') || score(e.id) > score(before))
          const entries = matches.slice(0, limit).map(e => ({ ...e, excerpt: ['A ', 'railway', ' story'] }))
          const last = entries.at(-1)!
          return { entries, snapshot, next_before: matches.length > limit ? last.id : null,
            next_score: matches.length > limit ? score(last.id) : undefined }
        }
        const entries = found.slice(0, limit)
        return { entries, snapshot, field_definitions: params.has('feed_id') ? this.definitions : undefined,
          next_before: found.length > limit ? entries.at(-1)!.id : null }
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

test('a transforms event alone refreshes a feed’s field catalog', async ({ page }) => {
  await page.goto('/#feed-1/unread')
  await expect(row(page, 100)).toBeVisible()
  const columns = page.getByRole('button', { name: 'Columns' })
  await expect(columns).toHaveCount(0)
  library.definitions = { 'hn.points': { label: 'Points', type: 'number' } }
  library.send({ type: 'transforms' })
  await expect(columns).toBeVisible()
  library.definitions = {}
  library.send({ type: 'transforms' })
  await expect(columns).toHaveCount(0)
})

test('a live file change keeps focus in plugin settings when a focused row disappears', async ({ page }) => {
  const state = await pluginLists(page, [score])
  await openPluginSettings(page)
  await page.getByRole('button', { name: 'Remove…' }).focus()
  state.plugins = []
  library.send({ type: 'transforms' })
  await expect(page.getByText('No plugins installed.')).toBeVisible()
  await expect(page.getByRole('region', { name: 'Manage plugins' })).toBeFocused()

  state.plugins = [score]
  library.send({ type: 'transforms' })
  await page.getByRole('button', { name: 'Remove…' }).click()
  state.plugins = []
  library.send({ type: 'transforms' })
  await expect(page.getByText('No plugins installed.')).toBeVisible()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  // Astryx may restore focus to a nearby action if the opener is gone.
  await expect(page.getByRole('dialog', { name: 'Manage plugins' }).locator(':focus')).toHaveCount(1)
})

test('a live file change invalidates the open removal confirmation', async ({ page }) => {
  const state = await pluginLists(page, [score])
  await openPluginSettings(page)
  await page.getByRole('button', { name: 'Remove…' }).click()
  state.plugins = [{ ...score, version: 'different', description: 'New file' }]
  library.send({ type: 'transforms' })
  await expect(page.getByRole('region', { name: 'score' })).toContainText('New file')
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove' }).click()
  await expect(page.getByText(/The plugin or its uses changed/)).toBeVisible()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  expect(library.requests).not.toContain('/api/plugins/remove')
})

test('a live assignment change invalidates confirmation even if the plugin becomes unused again', async ({ page }) => {
  const state = await pluginLists(page, [score])
  await openPluginSettings(page)
  const remove = page.getByRole('button', { name: 'Remove…' })
  await remove.click()
  state.plugins = [{ ...score, feeds: [{ global: true, id: null, hook: 'transform', url: null }] }]
  library.send({ type: 'transforms' })
  await expect(page.getByText('In use', { exact: true })).toBeVisible()
  state.plugins = [score]
  library.send({ type: 'transforms' })
  await expect(remove).toBeVisible()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove' }).click()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  expect(library.requests).not.toContain('/api/plugins/remove')
  await expect(page.getByText(/The plugin or its uses changed/)).toBeVisible()
})

test('plugins for every feed retain the draft and its revision across a live edit', async ({ page }) => {
  const state = await pluginLists(page, [score], [], [{ name: 'score', config: { tag: 'before' } }])
  await openPluginSettings(page)
  await page.getByRole('button', { name: 'Plugins for every feed…' }).click()
  const tag = page.getByRole('textbox', { name: 'tag', exact: true })
  await tag.fill('my edit')
  state.globals = [{ name: 'score', config: { tag: 'theirs' } }]
  state.revision++
  library.send({ type: 'transforms' })
  await expect(page.getByText('The plugin list changed')).toBeVisible()
  await expect(tag).toHaveValue('my edit')
  await expect(page.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Reload and compare' }).click()
  await expect(page.getByText('tag = "theirs"')).toBeVisible()
  await page.getByRole('button', { name: 'Replace saved list' }).click()
  await expect(page.getByText('Plugins saved')).toBeVisible()
  expect(state.writes).toEqual(['2'])
  expect(state.globals).toEqual([{ name: 'score', config: { tag: 'my edit' } }])
})

test('live removal cancels a preview and reassignment cannot revive it', async ({ page }) => {
  const state = await pluginLists(page, [hn], [{ name: 'hn' }])
  const bodies: unknown[] = []
  await page.route(endpoint, route => {
    bodies.push(route.request().postDataJSON())
    return route.fulfill({ json: valuePage(true, ['updated']) })
  })
  await openFeedPlugins(page, 'Journal')
  const preview = page.getByRole('button', { name: 'Preview values…' })
  await preview.click()
  const apply = page.getByRole('button', { name: 'Fill in values' })
  await expect(apply).toBeVisible()
  state.steps = []
  state.revision++
  library.send({ type: 'transforms' })
  const dialog = page.getByRole('dialog', { name: 'Fill in values' })
  await expect(dialog).toContainText('turned off for this feed')
  await expect(dialog).not.toContainText('1 updated')
  await expect(apply).toHaveCount(0)
  state.steps = [{ name: 'hn' }]
  state.revision++
  library.send({ type: 'transforms' })
  await expect(dialog).toContainText('assignment changed')
  await expect(apply).toHaveCount(0)
  await page.keyboard.press('Escape')
  await preview.click()
  await expect(apply).toBeVisible()
  expect(bodies).toEqual([{ plugin: 'hn' }, { plugin: 'hn' }])
})

test('later plugin saves preserve the finished result with the column picker closed and open', async ({ page }) => {
  const state = await pluginLists(page, [hn], [{ name: 'hn' }])
  library.definitions = hn.fields
  await page.route(endpoint, route => route.fulfill({
    json: valuePage(!route.request().postDataJSON().apply, ['updated', 'updated']),
  }))
  await openFeedPlugins(page, 'Journal')
  await page.getByRole('button', { name: 'Preview values…' }).click()
  await page.getByRole('button', { name: 'Fill in values' }).click()
  const dialog = page.getByRole('dialog', { name: 'Fill in values' })
  const result = 'Finished · 2 articles checked'
  await expect(dialog).toContainText(result)
  // Wait for the underlying editor to render the new revision before asserting.
  async function addOtherPlugin(name: string) {
    state.steps.push({ name })
    state.revision++
    library.send({ type: 'transforms' })
    await expect(page.locator('[data-assignment]').last()).toContainText(name)
  }
  await addOtherPlugin('first')
  await expect(dialog).toContainText(result)
  await dialog.getByRole('button', { name: 'Choose columns…' }).click()
  const points = page.getByRole('checkbox', { name: 'Points' })
  await points.check()
  await addOtherPlugin('second')
  await expect(points).toBeChecked()
  await page.keyboard.press('Escape')
  await expect(dialog).toContainText(result)
  await expect(dialog).toContainText('2 updated')
  await expect(dialog.getByRole('button', { name: 'Choose columns…' })).toBeFocused()
})

test('the open result picker follows field changes for the managed feed', async ({ page }) => {
  const state = await pluginLists(page, [hn], [{ name: 'hn' }])
  library.definitions = hn.fields
  await page.route(endpoint, route => route.fulfill({ json: valuePage(!route.request().postDataJSON().apply, ['updated']) }))
  await openFeedPlugins(page, 'Journal')
  await page.getByRole('button', { name: 'Preview values…' }).click()
  await page.getByRole('button', { name: 'Fill in values' }).click()
  await page.getByRole('button', { name: 'Choose columns…' }).click()
  const points = page.getByRole('checkbox', { name: 'Points' })
  await points.check()
  library.definitions = { 'hn.comments': hn.fields['hn.comments'] }
  state.plugins = [{ ...hn, version: 'new', fields: library.definitions }]
  state.revision++
  library.send({ type: 'transforms' })
  await expect(points).toHaveCount(0)
  await expect(page.getByRole('checkbox', { name: 'Comments' })).toBeFocused()
  expect(await page.evaluate(() => localStorage.getItem('columns:1'))).toBe('["hn.points"]')
})

test('a later plugin save leaves a stopped run and its totals alone', async ({ page }) => {
  const state = await pluginLists(page, [hn], [{ name: 'hn' }])
  let resume!: () => void
  const hold = new Promise<void>(resolve => { resume = resolve })
  await page.route(endpoint, async route => {
    const body = route.request().postDataJSON()
    if (body.before) await hold
    await route.fulfill({ json: valuePage(!body.apply, ['updated'], 20, !body.before) }).catch(() => {})
  })
  await openFeedPlugins(page, 'Journal')
  await page.getByRole('button', { name: 'Preview values…' }).click()
  await page.getByRole('button', { name: 'Fill in values' }).click()
  const dialog = page.getByRole('dialog', { name: 'Fill in values' })
  await expect(dialog).toContainText('1 updated')
  await dialog.getByRole('button', { name: 'Stop' }).click()
  resume()
  state.steps.push({ name: 'another' })
  state.revision++
  library.send({ type: 'transforms' })
  await expect(page.locator('[data-assignment]').last()).toContainText('another')
  await expect(dialog).toContainText('Stopped · 1 article checked')
  await expect(dialog).toContainText('1 updated')
  await expect(dialog).not.toContainText('out of date')
})

test('retrying a failed preview waits for refreshed lists and uses the current plugin', async ({ page }) => {
  const state = await pluginLists(page, [hn], [{ name: 'hn' }])
  let attempts = 0
  await page.route(endpoint, route => {
    if (++attempts === 2) return route.fulfill({ json: valuePage(true, ['updated']) })
    return route.fulfill({ status: 409, json: { code: 'busy' } })
  })
  await openFeedPlugins(page, 'Journal')
  const preview = page.getByRole('button', { name: 'Preview values…' })
  await preview.click()
  const retry = page.getByRole('button', { name: 'Try again' })
  await expect(retry).toBeEnabled()
  let resume!: () => void
  const hold = new Promise<void>(resolve => { resume = resolve })
  await page.route('**/api/feeds/1/transforms', async route => {
    await hold
    await route.fallback()
  }, { times: 1 })
  state.plugins = [{ ...hn, version: 'new', fields: { 'hn.points': { type: 'number', label: 'Rating' } } }]
  state.revision++
  library.send({ type: 'transforms' })
  await expect(retry).toBeDisabled()
  resume()
  await retry.click()
  await expect(page.getByRole('dialog', { name: 'Fill in values' })).toContainText('Rating · 42')
  await page.keyboard.press('Escape')
  await preview.click()
  await expect(retry).toBeEnabled()
  state.steps = []
  state.revision++
  library.send({ type: 'transforms' })
  await expect(page.getByText(/turned off for this feed/)).toBeVisible()
  await expect(retry).toHaveCount(0)
  expect(attempts).toBe(3)
})

test('feed plugins warn about fields added by a refresh during editing', async ({ page }) => {
  const state = await pluginLists(page, [score], [{ name: 'score', config: { tag: 'old' } }])
  await openFeedPlugins(page, 'Journal')
  await page.getByRole('button', { name: 'Remove', exact: true }).click()
  library.definitions = { 'score.points': { label: 'Points', type: 'number' } }
  library.entries[0].fields = { 'score.points': 42 }
  library.requests = []
  library.send({ type: 'entries', added: 0 })
  await expect.poll(() => library.requests.some(path => path.startsWith('/api/entries?'))).toBe(true)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('alertdialog')).toContainText('Turning off score')
  expect(state.writes).toHaveLength(0)
})

test('feed plugins do not redirect keyboard input to another assignment after a live reorder', async ({ page }) => {
  const steps = ['first', 'second'].map(tag => ({ name: 'score', config: { tag } }))
  const state = await pluginLists(page, [score], steps)
  await openFeedPlugins(page, 'Journal')
  const tag = page.getByRole('textbox', { name: 'tag', exact: true }).first()
  await tag.focus()
  state.steps = steps.slice().reverse()
  state.revision++
  library.send({ type: 'transforms' })
  await expect(tag).toHaveValue('second')
  await expect(page.getByRole('region', { name: '1. score' })).toBeFocused()

  await tag.fill('my edit')
  state.steps = steps
  state.revision++
  library.send({ type: 'transforms' })
  await expect(page.getByText('The plugin list changed')).toBeVisible()
  await expect(tag).toHaveValue('my edit')
  await expect(tag).toBeFocused()
})

test('field edits refresh the catalog and retained read rows without an arrival', async ({ page }) => {
  library.definitions = { 'hn.points': { label: 'Points', type: 'number' } }
  library.entries[0].fields = { 'hn.points': 99 }
  await page.goto('/#feed-1/unread')
  const columns = page.getByRole('button', { name: 'Columns' })
  await columns.click()
  await page.getByRole('checkbox', { name: 'Points' }).check()
  await page.keyboard.press('Escape')
  const story = row(page, 100)
  await expect(story).toHaveAccessibleName(/Points 99/)
  await story.focus()
  // The unread page no longer includes this story. Lookup replaces its values.
  library.entries[0].read = true
  library.entries[0].fields = { 'hn.points': 186 }
  library.definitions['hn.points'].label = 'Votes'
  library.send({ type: 'entries', added: 0 })
  await expect(story).toHaveAccessibleName(/Read.*Votes 186/)
  await expect(story).toBeFocused()
  library.entries[0].fields = undefined
  library.send({ type: 'entries', added: 0 })
  await expect(story).toHaveAccessibleName(/Votes Missing/)
  await columns.click()
  await expect(page.getByRole('checkbox', { name: 'Votes' })).toBeChecked()
  library.definitions = {}
  library.send({ type: 'entries', added: 0 })
  await expect(columns).toHaveCount(0)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Unread', exact: true })).toBeFocused()
  await expect(story).not.toHaveAccessibleName(/Votes/)
})

test('removing the focused column choice or button keeps keyboard focus in the reader', async ({ page }) => {
  library.definitions = {
    'one.points': { label: 'Points', type: 'number' },
    'one.score': { label: 'Score', type: 'number' },
  }
  await page.goto('/#feed-1/all')
  const columns = page.getByRole('button', { name: 'Columns' })
  await columns.press('Enter')
  await page.getByRole('checkbox', { name: 'Points' }).focus()
  delete library.definitions['one.points']
  library.send({ type: 'entries', added: 0 })
  await expect(page.getByRole('checkbox', { name: 'Score' })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(columns).toBeFocused()
  library.definitions = {}
  library.send({ type: 'entries', added: 0 })
  await expect(columns).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'All', exact: true })).toBeFocused()
})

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
  const paragraph = page.getByRole('article').getByText('Article text').first()
  const before = await paragraph.boundingBox()
  library.text = '<p>Corrected</p>'
  library.send({ type: 'entries', added: 0 })
  const update = page.getByRole('button', { name: 'Show updated article' })
  await expect(update).toBeInViewport({ ratio: 1 })
  expect(await paragraph.boundingBox()).toEqual(before)
  await update.click()
  await expect(page.getByRole('article')).toHaveText('Corrected')
  await expect(update).toHaveCount(0)
})

test.describe('by touch', () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })

  test('the end of an edited article stays in reach', async ({ page }) => {
    library.text += '<p><a href="#library/all">A link as wide as the text</a></p>'
    await row(page, 100).click()
    const link = page.getByRole('article').getByRole('link')
    await link.scrollIntoViewIfNeeded()
    library.text += '<p>Corrected</p>'
    library.send({ type: 'entries', added: 0 })
    const update = page.getByRole('button', { name: 'Show updated article' })
    await expect(update).toBeInViewport({ ratio: 1 })
    await page.getByRole('group', { name: 'Article' }).evaluate(el => el.scrollTo(0, el.scrollHeight))
    await expect(link).toBeInViewport({ ratio: 1 })
    // Clicking would scroll to a free place if something covered it.
    expect(await link.evaluate(el => {
      const { x, y, width, height } = el.getBoundingClientRect()
      return el.contains(document.elementFromPoint(x + width / 2, y + height / 2))
    })).toBe(true)
    await link.tap()
    await expect(page).toHaveURL(/#library\/all$/)
  })
})

for (const width of [1280, 320]) {
  test(`new entries and a failing feed move nothing at ${width} pixels`, async ({ page }) => {
    await page.setViewportSize({ width, height: 700 })
    await page.goto('/#feed-1/unread')
    await expect(page.getByRole('heading', { name: 'Journal' })).toBeVisible()
    const before = await row(page, 100).boundingBox()
    library.arrive(120)
    library.send({ type: 'entries', added: 120 })
    const notice = page.getByRole('button', { name: '50+ new entries' })
    await expect(notice).toBeInViewport({ ratio: 1 })
    Object.assign(library.feed, { last_error: 'temporary HTTP failure: 404 Not Found', problem: 'not_found' })
    library.send({ type: 'refresh', completed: 1, failed: 1 })
    const problem = page.getByRole('button', { name: 'There’s nothing at this address' })
    await expect(problem).toBeInViewport({ ratio: 1 })
    expect(await row(page, 100).boundingBox()).toEqual(before)

    // Closing the explanation returns to its button.
    await problem.click()
    await expect(page.getByRole('dialog')).toContainText('404')
    await page.keyboard.press('Escape')
    await expect(problem).toBeFocused()
    // It explains a problem only while there is one.
    Object.assign(library.feed, { last_error: null, problem: null })
    library.send({ type: 'refresh', completed: 1, failed: 0 })
    await expect(problem).toHaveCount(0)
    expect(await row(page, 100).boundingBox()).toEqual(before)
    await notice.click()
    await expect(row(page, 220)).toBeInViewport()
    await expect(page.getByRole('button', { name: 'Unread', exact: true })).toBeFocused()
  })
}

test('changes elsewhere update rows, the open article and feed status', async ({ page }) => {
  await row(page, 100).click()
  await expect(page.getByRole('button', { name: 'Mark unread' })).toBeVisible()
  library.set(100, { read: false, starred: true })
  library.set(99, { read: true })
  library.send({ type: 'state' })
  await expect(row(page, 100)).toHaveAccessibleName(/Starred Story 100 Unread/)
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
  await expect(page.getByLabel('Has a problem')).toBeVisible()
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
  await expect(row(other, 100)).toHaveAccessibleName(/Starred Story 100 Read/)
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

// Holds matching requests that start before `pass`, until `release`. React's
// development mode can send the first request of a view twice.
function holdRequests(matches: (url: URL) => boolean) {
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  const held = { count: 0, release, pass() { library.hold = undefined } }
  library.hold = url => {
    if (!matches(url)) return
    held.count++
    return gate
  }
  return held
}

test('a reconnect is not held up by an earlier request that never finished', async ({ page }) => {
  const held = holdRequests(url => url.searchParams.has('snapshot'))
  library.set(99, { starred: true })
  library.send({ type: 'state' })
  await expect.poll(() => held.count).toBeGreaterThan(0)
  held.pass()
  library.set(99, { starred: false })
  library.set(98, { starred: true })
  library.arrive(1)
  library.disconnect()
  await expect(row(page, 98)).toHaveAccessibleName(/Starred Story 98/)
  await expect(page.getByRole('button', { name: '1 new entry' })).toBeVisible()
  held.release()
  await page.waitForTimeout(200)
  await expect(row(page, 98)).toHaveAccessibleName(/Starred Story 98/)
  await expect(row(page, 99)).toHaveAccessibleName(/^Story 99/)
})

test('a reconnect replaces a first page that never arrived', async ({ page }) => {
  const held = holdRequests(url => url.pathname === '/api/entries' && !url.searchParams.has('unread'))
  await page.getByRole('button', { name: 'All', exact: true }).click()
  await expect.poll(() => held.count).toBeGreaterThan(0)
  held.pass()
  await expect(page.getByRole('heading', { name: 'Loading entries…' })).toBeVisible()
  library.disconnect()
  await expect(row(page, 100)).toBeVisible()
})

test('an article that loads during a remote change gets the new flags', async ({ page }) => {
  // Let the first catch-up finish, as it also loads open articles again.
  await page.waitForTimeout(300)
  const held = holdRequests(url => url.pathname === '/api/entries/100')
  await row(page, 100).click()
  await expect.poll(() => held.count).toBeGreaterThan(0)
  held.pass()
  library.set(100, { read: true, starred: true })
  library.requests = []
  library.send({ type: 'state' })
  await expect(row(page, 100)).toHaveAccessibleName(/Starred Story 100 Read/)
  held.release()
  await expect(page.getByRole('button', { name: 'Unstar' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Mark unread' })).toBeVisible()
  expect(library.requests).not.toContain('/api/entries/state')
})

test('a delayed fresh queue does not undo a newer change', async ({ page }) => {
  library.arrive(1)
  library.send({ type: 'entries', added: 1 })
  const notice = page.getByRole('button', { name: '1 new entry' })
  await expect(notice).toBeVisible()
  const held = holdRequests(url => url.pathname === '/api/entries' && !url.searchParams.has('snapshot'))
  await notice.click()
  await expect.poll(() => held.count).toBeGreaterThan(0)
  held.pass()
  library.set(100, { starred: true })
  library.send({ type: 'state' })
  await expect(row(page, 100)).toHaveAccessibleName(/Starred Story 100/)
  held.release()
  await expect(row(page, 101)).toBeVisible()
  await expect(row(page, 100)).toHaveAccessibleName(/Starred Story 100/)
})

const scans = () => library.requests.filter(url => url.includes('snapshot='))

test('a large feed moved into an open empty folder loads page by page', async ({ page }) => {
  library.entries = Array.from({ length: 2000 }, (_, i) => library.entry(2000 - i))
  await page.goto('/#folder-2/unread')
  await page.reload()
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await page.waitForTimeout(300)
  library.requests = []
  library.feed.folder_id = 2
  library.send({ type: 'feeds' })
  await expect(row(page, 2000)).toBeVisible()
  library.send({ type: 'state' })
  await page.waitForTimeout(300)
  expect(scans().length).toBeLessThanOrEqual(3)
  await region(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(row(page, 1945)).toBeAttached()
  expect(scans().length).toBeLessThanOrEqual(6)
})

test('many new matches above shown rows keep those rows and fill in on scrolling', async ({ page }) => {
  for (const id of [3, 2, 1]) library.set(id, { starred: true })
  library.entries.unshift(...Array.from({ length: 300 }, (_, i) => library.entry(400 - i)))
  await page.goto('/#library/starred')
  await page.reload()
  await expect(row(page, 1)).toBeVisible()
  library.requests = []
  for (let id = 4; id <= 400; id++) library.set(id, { starred: true })
  library.send({ type: 'state' })
  await expect(page.getByRole('link', { name: /Story 400 / }).or(row(page, 348))).not.toHaveCount(0)
  await expect(row(page, 1)).toBeInViewport()
  await page.waitForTimeout(300)
  expect(scans().length).toBeLessThanOrEqual(4)

  // Walk down the whole list. Every entry appears once and in order.
  const list = region(page)
  await list.evaluate(el => el.parentElement!.scrollTop = 0)
  await expect(row(page, 400)).toBeInViewport()
  const seen = new Set<number>()
  await expect.poll(async () => {
    const ids = await list.getByRole('link').evaluateAll(links =>
      links.map(link => Number(/Story (\d+)/.exec(link.textContent!)![1])))
    expect(ids).toEqual([...new Set(ids)].sort((a, b) => b - a))
    ids.forEach(id => seen.add(id))
    await list.evaluate(el => el.parentElement!.scrollTop += 300)
    return seen.size
  }, { intervals: [60], timeout: 20_000 }).toBe(400)
})

test('showing new entries in one list leaves the position of another', async ({ page }) => {
  await page.goto('/#library/all')
  await expect(page.getByRole('button', { name: 'All', exact: true })).toBeVisible()
  await expect(row(page, 100)).toBeVisible()
  const scrollTop = () => region(page).evaluate(el => el.parentElement!.scrollTop)
  await region(page).evaluate(el => el.parentElement!.scrollTop = 900)
  await expect(row(page, 80)).toBeInViewport()
  const before = await top(page, 80)
  await page.getByRole('button', { name: 'Unread', exact: true }).click()
  await expect.poll(scrollTop).toBe(0)
  library.arrive(2)
  library.send({ type: 'entries', added: 2 })
  await page.getByRole('button', { name: '2 new entries' }).click()
  await expect(row(page, 102)).toBeInViewport()
  library.requests = []
  await page.goBack()
  // The list loads again on return and now includes the new entries.
  await expect.poll(() => library.requests.filter(url => url === '/api/entries').length).toBeGreaterThan(0)
  await page.waitForTimeout(300)
  expect(Math.abs(await top(page, 80) - before)).toBeLessThan(1)
})

test('a fresh queue that fails to load offers a retry', async ({ page }) => {
  library.arrive(1)
  library.send({ type: 'entries', added: 1 })
  const notice = page.getByRole('button', { name: '1 new entry' })
  await expect(notice).toBeVisible()
  await page.waitForTimeout(300)
  library.status = 503
  await notice.click()
  const retry = page.getByRole('button', { name: 'Retry loading new entries' })
  await expect(retry).toBeVisible()
  library.status = 200
  await retry.click()
  await expect(row(page, 101)).toBeInViewport()
  await expect(retry).toHaveCount(0)
})

test('a refused stream says that live updates stopped', async ({ page }) => {
  library.status = 403
  library.disconnect()
  await expect(page.getByText('Live updates stopped.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Reload' })).toBeVisible()
  await expect(page.getByText('Reconnecting…')).toHaveCount(0)
})

test('shortcuts step through a gap that a live update left above shown rows', async ({ page }) => {
  for (const id of [3, 2, 1]) library.set(id, { starred: true })
  library.entries.unshift(...Array.from({ length: 300 }, (_, i) => library.entry(400 - i)))
  await page.goto('/#library/starred/3')
  await page.reload()
  await expect(row(page, 1)).toBeVisible()
  await expect(page.getByRole('article')).toBeVisible()
  for (let id = 4; id <= 400; id++) library.set(id, { starred: true })
  library.send({ type: 'state' })
  await expect(page.getByRole('link', { name: /Story 400 / }).or(row(page, 348))).not.toHaveCount(0)
  // Entry 4 is not loaded yet, unlike the ones around the gap.
  await page.keyboard.press('k')
  await expect(page).toHaveURL(/\/starred\/4$/)
  await expect(row(page, 4)).toBeFocused()
  await page.keyboard.press('j')
  await expect(page).toHaveURL(/\/starred\/3$/)
})

test('. shows live arrivals and reading continues from the top', async ({ page }) => {
  await page.keyboard.press('n')
  await expect(row(page, 100)).toBeFocused()
  library.arrive(2)
  library.send({ type: 'entries', added: 2 })
  await expect(page.getByRole('button', { name: '2 new entries' })).toBeVisible()
  await expect(row(page, 100)).toBeFocused()
  await page.keyboard.press('.')
  await expect(row(page, 102)).toBeInViewport()
  await expect(page.getByRole('button', { name: 'Unread', exact: true })).toBeFocused()
  await page.keyboard.press('j')
  await expect(page).toHaveURL(/\/unread\/102$/)
})

test('the selection moves on when another tab deletes its row', async ({ page }) => {
  await page.keyboard.press('n')
  await page.keyboard.press('n')
  await expect(row(page, 99)).toBeFocused()
  library.entries = library.entries.filter(entry => entry.id !== 99)
  library.send({ type: 'entries', added: 0 })
  await expect(row(page, 99)).toHaveCount(0)
  await expect(row(page, 98)).toBeFocused()
})

test('a delayed tag save does not close the next editor', async ({ page }) => {
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/api/tags', async route => {
    if (route.request().method() !== 'PATCH') return route.fulfill({ json: [] })
    await gate
    await route.fulfill({ status: 204 })
  })
  await row(page, 100).click()
  const edit = page.getByRole('button', { name: 'Edit tags' })
  await edit.click()
  const input = page.getByLabel('Tag name')
  await input.fill('First')
  const sent = page.waitForRequest(request => request.method() === 'PATCH' && request.url().endsWith('/api/tags'))
  await input.press('Enter')
  await sent
  await page.keyboard.press('Escape')
  await edit.click()
  await input.fill('Second')
  const synced = page.waitForResponse(response => response.request().method() === 'GET' && response.url().endsWith('/api/tags'))
  release()
  await synced
  await expect(input).toHaveValue('Second')
})

test('an open tag editor follows assignments made elsewhere', async ({ page }) => {
  await page.route('**/api/tags', route => route.fulfill({ json: [{ id: 7, name: 'Local', count: 1 }] }))
  await row(page, 100).click()
  await page.getByRole('button', { name: 'Edit tags' }).click()
  const editor = page.getByRole('dialog', { name: 'Edit tags' })
  await expect(editor.getByText('No tags yet')).toBeVisible()
  await page.getByLabel('Tag name').fill('Draft')
  library.entries[0].tag_ids = [7]
  library.send({ type: 'entries', added: 0 })
  await expect(editor.getByText('Local', { exact: true }).filter({ visible: true })).toBeVisible()
  library.entries[0].tag_ids = []
  library.send({ type: 'entries', added: 0 })
  await expect(editor.getByText('No tags yet')).toBeVisible()
  await expect(page.getByLabel('Tag name')).toHaveValue('Draft')
  library.entries.shift()
  library.send({ type: 'entries', added: 0 })
  await expect(editor.getByRole('alert')).toHaveText('This entry no longer exists.')
  await expect(editor.getByRole('button', { name: 'Add tag' })).toBeDisabled()
})

test('an opened unread search result keeps its position and excerpt after lookup', async ({ page }) => {
  await page.goto('/#library/unread/best/railway')
  const second = region(page).locator('[data-index="1"]')
  await expect(second).toContainText('Story 98')
  library.entries.find(e => e.id === 100)!.title = 'Updated first result'
  await second.getByRole('link').click()
  await expect(region(page).getByText('Updated first result')).toBeVisible()
  await expect(second).toContainText('Read')
  await expect(second.locator('mark')).toHaveText('railway')
  await expect(second).toContainText('Story 98')
})

test('ranked paging and live reload both use the score and ID cursor', async ({ page }) => {
  await page.goto('/#library/all/best/railway')
  await expect(region(page).locator('[data-index="1"]')).toContainText('Story 98')
  await region(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  const firstOnSecondPage = region(page).locator('[data-index="50"]')
  await expect(firstOnSecondPage).toContainText('Story 99')
  library.entries.find(e => e.id === 99)!.title = 'Revised story'
  library.send({ type: 'entries', added: 0 })
  await expect(firstOnSecondPage).toContainText('Revised story')
})

test('field edits keep rows steady and recheck the boundary before continuing or refreshing', async ({ page }) => {
  library.definitions = { 'hn.points': { label: 'Points', type: 'number' } }
  for (const entry of library.entries) entry.fields = { 'hn.points': 101 - entry.id }
  await page.evaluate(() => {
    localStorage.setItem('columns:1', '["hn.points"]')
    localStorage.setItem('sort:1', JSON.stringify({ key: 'hn.points', type: 'number', descending: true }))
  })
  await page.goto('/#feed-1/all')
  const first = row(page, 1)
  await expect(first).toHaveAccessibleName(/Points 100/)
  await first.focus()
  // An unseen article now leads, and the first one has crossed in the other direction.
  library.entries[0].fields = { 'hn.points': 200 }
  library.entries[99].fields = { 'hn.points': 0 }
  library.send({ type: 'entries', added: 0 })
  const update = page.getByRole('button', { name: 'Update results' })
  await expect(update).toBeVisible()
  await expect(first).toHaveAccessibleName(/Points 0/)
  await expect(first).toBeFocused()
  const at = (index: number) => region(page).locator(`[data-index="${index}"] a`)
  await expect(at(0)).toContainText('Story 1')
  await region(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(at(50)).toContainText('Story 100')
  await expect(at(51)).toContainText('Story 51')
  await region(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(at(99)).toContainText('Story 99')
  await expect(at(99).locator('..')).toHaveAttribute('aria-setsize', '100')
  await update.click()
  await expect(update).toHaveCount(0)
  await expect(at(0)).toBeInViewport()
  await expect(at(0)).toContainText('Story 100')
  library.arrive(1)
  library.entries[0].fields = { 'hn.points': 250 }
  library.send({ type: 'entries', added: 1 })
  const show = page.getByRole('button', { name: 'Show new entries' })
  await expect(show).toBeVisible()
  await expect(at(0)).toContainText('Story 100')
  await expect(row(page, 101)).toHaveCount(0)
  await expect.poll(async () => {
    await region(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
    return at(99).count()
  }).toBe(1)
  await expect(at(99).locator('..')).toHaveAttribute('aria-setsize', '100')
  await expect(at(99)).toContainText('Story 1')
  await show.click()
  await expect(at(0)).toContainText('Story 101')
})

test('removing the active sort keeps focus in the reader and restoring it reloads results', async ({ page }) => {
  const points = { label: 'Points', type: 'number' } as const
  library.definitions = { 'hn.points': points, 'hn.comments': { label: 'Comments', type: 'number' } }
  for (const entry of library.entries) entry.fields = { 'hn.points': 101 - entry.id }
  await page.evaluate(() => localStorage.setItem('sort:1', JSON.stringify({ key: 'hn.points', type: 'number', descending: true })))
  await page.goto('/#feed-1/all')
  await expect(row(page, 1)).toBeVisible()
  await page.getByRole('button', { name: 'Sort and filter' }).focus()
  delete library.definitions['hn.points']
  library.send({ type: 'entries', added: 0 })
  await expect(page.getByRole('button', { name: 'Reset sort and filters' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Columns' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'All', exact: true })).toBeFocused()
  await page.getByRole('button', { name: 'Reset sort and filters' }).focus()
  library.definitions['hn.points'] = points
  library.send({ type: 'entries', added: 0 })
  await expect(row(page, 1)).toBeVisible()
  await expect(page.getByRole('button', { name: 'All', exact: true })).toBeFocused()
  await expect(page.getByRole('button', { name: 'Mark all read' })).toBeEnabled()
})

test('a live catalog edit cannot silently switch a draft to a different filter', async ({ page }) => {
  library.definitions = { 'hn.points': { label: 'Points', type: 'number' }, 'hn.comments': { label: 'Comments', type: 'number' } }
  await page.goto('/#feed-1/all')
  await page.getByRole('button', { name: 'Sort and filter' }).press('Enter')
  await page.getByRole('textbox', { name: 'Value' }).fill('100')
  delete library.definitions['hn.points']
  library.send({ type: 'entries', added: 0 })
  const field = page.getByRole('combobox', { name: /Filter by/ })
  await expect(field).toBeFocused()
  const warning = page.getByRole('dialog').getByRole('alert')
  await expect(warning).toContainText('Points')
  await expect(page.getByRole('button', { name: 'Add filter' })).toHaveCount(0)
  await field.press('Enter')
  await page.getByRole('option', { name: 'Comments' }).click()
  await expect(page.getByRole('textbox', { name: 'Value' })).toHaveValue('')
  library.definitions['hn.comments'].type = 'boolean'
  library.send({ type: 'entries', added: 0 })
  await expect(warning).toContainText('Comments')
  await expect(page.getByRole('button', { name: 'Add filter' })).toHaveCount(0)
})
