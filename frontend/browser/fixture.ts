import type { Page } from '@playwright/test'
import type { CssPreview, Entry, Feed, Health, ImportReport, Preview, RefreshResult, Subscription, TailscaleStatus } from '../src/api.generated'

// Black and white on a transparent background, each invisible in one color scheme without some help.
const icons = { black: '#000', white: '#fff' }

export const longTitle = 'An exceptionally long headline about the Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichen '
  + 'and everything that followed, in two parts, with an appendix'

/** Tailscale access in each state, as the server describes it. The QR code is one that fft made for this address. */
export const tailscale = {
  off: { state: 'off', url: null, qr: null, logins: [], problem: null },
  starting: { state: 'starting', url: null, qr: null, logins: [], problem: null },
  on: {
    state: 'on', url: 'https://laptop.tail1234.ts.net', logins: ['owner@example.com', 'partner@example.com'], problem: null,
    qr: [
      '11111110001110011011101111111',
      '10000010110001010100101000001',
      '10111010101100111000101011101',
      '10111010010000000101101011101',
      '10111010010000001011001011101',
      '10000010010101011111101000001',
      '11111110101010101010101111111',
      '00000000001010101100100000000',
      '01110110011101100111000000110',
      '01111100101011010011001010101',
      '10000011111110000110001011110',
      '01011001000111101000000000001',
      '10010111010001101100010100111',
      '01111001111111110101001101101',
      '11010111101001000011011111011',
      '00110000001011000000110011000',
      '01010010101001101011000011000',
      '00100000111111101110100000100',
      '10011011101110011100001000000',
      '00000100100111100110011100101',
      '01111011010110100111111110110',
      '00000000101001101000100011011',
      '11111110001000100111101010110',
      '10000010110011010000100010001',
      '10111010000010000010111111100',
      '10111010101110001101000010110',
      '10111010101101011000100100001',
      '10000010111011001011101010010',
      '11111110001010010001101101010',
    ],
  },
  problem: { state: 'problem', url: null, qr: null, logins: [], problem: {
    code: 'https_disabled', link: 'https://login.tailscale.com/f/serve?node=n1',
    message: 'HTTPS isn\'t enabled for your tailnet. An admin can enable it. Certificates put the names of your machines in a public log.',
  } },
} satisfies Record<string, TailscaleStatus>

/** Serves feeds, folders and 120 entries. Every third entry and feed 2 have a very long title, and feeds 2 and 8 fail.
 * Feed 1 has a black icon, feed 2 none, feed 3 a white one and feed 4 one that doesn't load, and so on.
 * Any address leads to a site with two similar feeds. A page's preview has long texts and warnings. Refreshes find nothing new.
 * Tailscale access is off unless given, and turning it on or off takes effect at once. Signing out needs `hasPassword`. */
export async function serve(page: Page, { feeds: count = 12, entries: total = 120, isSignedIn = true, hasPassword = false, delay = 0, access = tailscale.off as TailscaleStatus } = {}) {
  const feeds = Array.from({ length: count }, (_, i): Feed => {
    const isFailing = i === 1 || i === 7
    return {
      id: i + 1, source: 'feed', url: `https://feed${i + 1}.test/a/long/path/to/the/feed.xml`,
      title: i === 1 ? longTitle : 'Feed ' + (i + 1), custom_title: null, site_url: null,
      icon: ['black', null, 'white', 'broken'][i % 4],
      folder_id: i < 4 ? 1 : i < 8 ? 2 : null, unread: i * 1111,
      last_error: isFailing ? 'temporary HTTP failure: 404 Not Found' : null, problem: isFailing ? 'not_found' : null,
      fetch_interval_seconds: null, last_success_at: 1700000000, retry_after_until: null, gone_at: null,
    }
  })
  const entries = Array.from({ length: total }, (_, i) => ({
    id: total - i, title: i % 3 === 1 ? longTitle : 'Story ' + (total - i), feed_id: 1 + i % 2, author: 'Someone',
    tag_ids: [] as number[], read: i % 4 === 3, starred: i % 5 === 4, published_at: null, fetched_at: 1700000000, url: 'https://example.org/article',
  }) as Entry)
  const content_html = '<h2>Section</h2><p>Text with <a href="https://example.org">a link</a> and <code>code</code>.</p>'
    + `<pre>${'wide code '.repeat(30)}</pre><pre>short</pre><table><tr><th>Head</th><td>${'long'.repeat(100)}</td></tr></table>`
    + '<blockquote><p>Quote</p></blockquote><p>Another paragraph of the article.</p>'.repeat(20) + '<p>The end</p>'
  await page.route('**/api/**', async route => {
    const request = route.request()
    const { pathname, searchParams: params } = new URL(request.url())
    const path = pathname.slice('/api/'.length)
    if (path === 'events') {
      return route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\ndata: {"type":"reload"}\n\n' })
    }
    if (!isSignedIn) return route.fulfill({ status: 401 })
    if (hasPassword && path === 'logout' && request.method() === 'POST') {
      isSignedIn = false
      return route.fulfill({ status: 204 })
    }
    if (path.startsWith('icons/')) {
      const color = icons[path.slice('icons/'.length) as keyof typeof icons]
      return color ? route.fulfill({ contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">'
        + `<circle cx="8" cy="8" r="6" fill="none" stroke="${color}" stroke-width="3"/></svg>` }) : route.fulfill({ status: 404 })
    }
    const refreshed = /^feeds\/(\d+)\/refresh$/.exec(path)
    const answer = () => {
      if (refreshed) return { feed_id: Number(refreshed[1]), added: 0, error: null, retry_at: null } satisfies RefreshResult
      if (path === 'feeds' && request.method() === 'POST') return { kind: 'choices', choices: [1, 2].map(number => ({
        url: `https://feeds.example.org/${'a-long-path-without-spaces-'.repeat(3)}/archive/syndication-${number}.xml`,
        title: longTitle + ' ' + number, error: null,
      })) } satisfies Subscription
      switch (path) {
        case 'feeds/preview': return {
          title: longTitle, count: 24,
          matches: Array.from({ length: 10 }, (_, i) => ({
            title: i ? longTitle : null, url: `https://news.example.org/${'a-long-path-without-spaces-'.repeat(8)}/${i}`,
            published_at: i % 2 ? 1700000000 : null, excerpt: i === 2 ? null : i === 3 ? '' : (longTitle + ' ').repeat(2),
          })),
          warnings: [`title selector "${'.a-long-class-name'.repeat(20)}" matched nothing or was empty in 1 of 24 entries`, 'could not parse 12 dates'],
        } satisfies CssPreview
        case 'opml': return {
          added: feeds.map(feed => feed.url), skipped: ['https://example.org/' + 'a-long-path-without-spaces-'.repeat(3)],
          invalid: [{ outline: 3, line: 12, title: longTitle, reason: 'missing xmlUrl' }],
        } satisfies ImportReport
        case 'health': return { password: hasPassword } satisfies Health
        case 'feeds': return feeds
        case 'tags': return []
        case 'retention': return { current: 'forever', default_policy: 'forever', count: 0, examples: [], token: '', saved: false } satisfies Preview
        case 'tailscale':
          if (request.method() === 'PUT') access = request.postDataJSON().enabled ? tailscale.on : tailscale.off
          return access
        case 'folders': return count ? [{ id: 1, name: 'Science', unread: 0 }, { id: 2, name: longTitle, unread: 0 }] : []
        case 'entries': {
          const found = entries.filter(entry => entry.id < Number(params.get('before') ?? Infinity)
            && (!params.has('tag_id') || entry.tag_ids.includes(Number(params.get('tag_id'))))
            && (!params.has('feed_id') || entry.feed_id === Number(params.get('feed_id')))
            && !(params.has('unread') && entry.read) && !(params.has('starred') && !entry.starred))
          const page = found.slice(0, 50).map(entry => params.has('q')
            ? { ...entry, excerpt: ['A ', 'Story', ' from the archive'] } : entry)
          return { entries: page, snapshot: total, next_before: found.length > 50 ? page.at(-1)!.id : null }
        }
        case 'entries/lookup': return entries.filter(entry => request.postDataJSON().ids.includes(entry.id))
        case 'entries/state': {
          const { ids, ...patch } = request.postDataJSON()
          entries.filter(entry => ids.includes(entry.id)).forEach(entry => Object.assign(entry, patch))
          return { updated: ids.length }
        }
        default: return { entry: entries.find(entry => 'entries/' + entry.id === path), content_html }
      }
    }
    if (delay) await new Promise(resolve => setTimeout(resolve, delay))
    // The page may have closed or given up on a delayed request.
    await route.fulfill({ json: answer() }).catch(() => {})
  })
  return { feeds, entries }
}
