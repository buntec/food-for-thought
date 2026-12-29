import { useCallback, useState } from 'react'
import { useMutation, useQueryClient, type QueryClient, type QueryFilters } from '@tanstack/react-query'
import { isFieldQuery } from './fields'
import type { EntryQuery, ApiError, Feed, Problem, RefreshResult } from './api.generated'
import { syncLibrary } from './live'
import { RequestError, send } from './reading'

export function name(feed: Feed) {
  return feed.custom_title || feed.title || feed.url
}

/** Keep uses, diagnostics and field losses distinct for equally named feeds. */
export function namedFeeds(feeds: Feed[]) {
  const counts = new Map<string, number>()
  const byId = new Map<number, { feed: Feed, label: string }>()
  for (const feed of feeds) {
    const label = name(feed)
    counts.set(label, (counts.get(label) ?? 0) + 1)
    byId.set(feed.id, { feed, label })
  }
  for (const [id, item] of byId) {
    if (counts.get(item.label)! > 1) item.label += ` (feed ${id})`
  }
  return byId
}

export function plural(count: number, noun: string) {
  return `${count} ${noun}${count === 1 ? '' : 's'}`
}

/** A refresh interval in the largest unit that shows it exactly, such as the CLI's `2h`. */
export function every(seconds: number) {
  const units: [number, string][] = [[86400, 'day'], [3600, 'hour'], [60, 'minute'], [1, 'second']]
  const [size, unit] = units.find(([size]) => seconds % size === 0) ?? units[3]
  const count = seconds / size
  return count === 1 ? `Every ${unit}` : `Every ${plural(count, unit)}`
}

/** Turns the server's wording, such as a diagnostic, into a sentence. */
export function sentence(text: string) {
  return text[0].toUpperCase() + text.slice(1) + '.'
}

type Advice = { title: string, help: string }

const problems: Record<Problem, Advice> = {
  gone: { title: 'This feed was removed', help: 'The publisher says it’s gone for good. Look for a new address on the site.' },
  rate_limited: { title: 'The site asked fft to slow down', help: 'Try again later. Checking this feed less often can help.' },
  not_feed: { title: 'There’s no feed at this address', help: 'Enter the site’s home page, or the address of its feed, often linked as “RSS” or “Atom”.' },
  not_found: { title: 'There’s nothing at this address', help: 'Check it for typos. If the feed has moved, the site’s home page may lead to it.' },
  access_denied: { title: 'The site refused access', help: 'It may need a sign-in or block feed readers. Look for a public feed on the site.' },
  server_error: { title: 'The site has a problem', help: 'This usually passes. Try again later.' },
  unreachable: { title: 'fft couldn’t reach the site', help: 'Check the address, and the internet connection of the computer running fft.' },
  timed_out: { title: 'The site took too long to answer', help: 'This usually passes. Try again later.' },
  too_large: { title: 'This feed is too large', help: 'fft reads feeds up to 8 MB. Look for a smaller one on the site.' },
  redirects: { title: 'This address leads nowhere', help: 'It keeps redirecting. Look for a new address on the site.' },
  local_host: { title: 'This address is on a private network', help: 'fft only goes there if you allow it. If you trust the address, add its host to local_hosts under [network] in config.toml and restart fft.' },
  other: { title: 'fft couldn’t read this feed', help: 'Try again. If that doesn’t help, look for another address on the site.' },
}

/** What to tell the user about a feed whose last fetch failed, or null if it's fine. */
export function trouble(feed: Feed): Advice | null {
  if (!feed.last_error && !feed.gone_at) return null
  if (feed.gone_at) {
    return { ...problems.gone, help: problems.gone.help + ' fft no longer checks this one.' }
  }
  const wait = feed.retry_after_until && feed.retry_after_until * 1000 > Date.now() ? feed.retry_after_until : null
  if (wait) {
    return { ...problems.rate_limited, help: `fft tries again after ${time(wait)}. Checking this feed less often can help.` }
  }
  const problem = feed.problem ?? 'other'
  const { title, help } = problem !== 'other' ? problems[problem]
    : feed.source.startsWith('plugin:')
      ? { title: 'The plugin for this feed failed', help: 'Check the plugin using the details, then retry.' }
    : feed.source === 'css'
      ? { title: 'fft couldn’t read this page', help: 'It may have changed so that its CSS selectors no longer match. If so, follow it again with new ones, then remove this feed.' }
    : problems.other
  return { title, help: help + ' fft also keeps trying on its own.' }
}

export function time(seconds: number) {
  return new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

export function advice(error: ApiError): Advice {
  // Also has a problem, but that only says that it's none of the others.
  if (error.code === 'bad_selector') return { title: 'The selectors don’t work on this page', help: sentence(error.message) }
  if (error.problem) return problems[error.problem]
  switch (error.code) {
    case 'invalid_url': return { title: 'That isn’t a web address', help: 'Enter one like example.org or https://example.org/feed.' }
    case 'invalid_opml': return { title: 'fft can’t read this file', help: `Export it again as OPML from your other reader. Details: ${error.message}.` }
    case 'not_feed': return { title: 'No feed found', help: problems.not_feed.help }
    case 'conflict': return { title: 'You already follow this feed', help: 'Remove this subscription if you no longer need both.' }
    case 'not_found': return { title: 'This no longer exists', help: 'It may have been removed elsewhere. Reload the page.' }
    case 'rate_limited': return problems.rate_limited
    case 'busy': return { title: 'This feed is already being refreshed', help: 'Try again in a moment.' }
    default: return { title: 'fft couldn’t do that', help: 'Try again. If it keeps failing, check the fft log.' }
  }
}

export function explain(error: Error): Advice {
  if (!(error instanceof RequestError)) {
    return { title: 'Couldn’t reach fft', help: 'Check that it’s still running, then try again.' }
  }
  return advice(error.detail ?? { code: 'internal', message: '', problem: null, retry_after_seconds: null })
}

/** Reload what a change to subscriptions can affect. Resolves once the sidebar is current. */
export async function reload(client: QueryClient, content: boolean) {
  // Lists that aren't open load again when they are next shown.
  if (content) syncLibrary(client, ['lists', 'article'])
  await Promise.all([refetch(client, { queryKey: ['feeds'] }), refetch(client, { queryKey: ['folders'] })])
}

// Invalidating reuses a first load that is still in flight, which may have
// read the library before the change. Cancel it so that a new one starts.
async function refetch(client: QueryClient, filters: QueryFilters) {
  await client.cancelQueries(filters)
  await client.invalidateQueries(filters)
}

// Refreshing from here instead of in one batch request gives exact progress.
// Browsers allow about six connections per server, which reading also needs.
const JOBS = 3
// Nothing went wrong with feeds skipped for these reasons, as in `fft refresh`.
const skips = ['busy', 'changed', 'disabled', 'gone', 'not_found']

// A failed fetch always has a problem. Codes alone can't tell a feed that
// just turned out to be gone from one skipped because it was already.
function isFailure({ error, retry_at }: RefreshResult) {
  return !!error && (!!error.problem || (retry_at === null && !skips.includes(error.code)))
}

export function useRefresh() {
  const client = useQueryClient()
  const [done, setDone] = useState(0)
  const { mutate, reset, isPending, variables, data } = useMutation({
    mutationFn: async ({ feeds, batch }: { feeds: Feed[], batch: boolean }) => {
      const queue = [...feeds]
      const updated: number[] = []
      let added = 0
      let failed = 0
      let stopped: Error | undefined
      let last: RefreshResult | undefined
      async function work() {
        for (let feed = queue.shift(); feed; feed = queue.shift()) {
          try {
            const result = await send<RefreshResult>('POST', `feeds/${feed.id}/refresh${batch ? '?batch=true' : ''}`)
            last = result
            added += result.added
            if (result.added) updated.push(feed.id)
            if (isFailure(result)) failed++
          } catch (error) {
            if (!(error instanceof RequestError) || error.status === 401) {
              // Start no more, but let the others finish and count them.
              queue.length = 0
              if (!(stopped instanceof RequestError)) stopped = error as Error
              return
            }
            if (error.status !== 404) failed++
          }
          setDone(count => count + 1)
        }
      }
      await Promise.all(Array.from({ length: JOBS }, work))
      // Only an expired session gets here as a RequestError. Session handles it.
      if (stopped instanceof RequestError) throw stopped
      return { added, failed, last, updated, stopped }
    },
    onMutate: () => setDone(0),
    onSettled: () => {
      // Fill empty lists. Others offer their new articles instead of moving,
      // also while there are no live updates.
      void refetch(client, { queryKey: ['arrivals'] })
      void refetch(client, {
        queryKey: ['entries'],
        predicate: query => !isFieldQuery(query.queryKey[1] as EntryQuery) && !(query.state.data as { pages: { entries: unknown[] }[] } | undefined)
          ?.pages.some(page => page.entries.length),
      })
      syncLibrary(client, ['lists'])
      return reload(client, false)
    },
  })

  const one = useCallback((feed: Feed) => {
    if (!isPending) mutate({ feeds: [feed], batch: false })
  }, [isPending, mutate])

  let summary: string | null = null
  if (data && variables) {
    const { added, failed, last, stopped } = data
    const single = variables.feeds.length === 1
    if (stopped) {
      const { title, help } = explain(stopped)
      summary = `${title}. ${help}`
      if (added) summary = `${plural(added, 'new article')}, but not all feeds were refreshed. ${summary}`
    } else if (single && last?.retry_at) summary = `The site asked fft to wait until ${time(last.retry_at)}.`
    else if (single && last?.error?.code === 'busy') summary = advice(last.error).title + '.'
    else if (single && failed) summary = `Couldn’t refresh ${name(variables.feeds[0])}.`
    else {
      summary = (added ? plural(added, 'new article') : 'No new articles') + '.'
      if (failed) summary += ` ${plural(failed, 'feed')} couldn’t be refreshed.`
    }
  }
  return {
    /** Retry one feed the user named, even if it's gone. */
    one,
    all: (feeds: Feed[]) => { if (!isPending) mutate({ feeds, batch: true }) },
    isPending, done, total: variables?.feeds.length ?? 0,
    has: (feed: Feed) => isPending && !!variables?.feeds.some(f => f.id === feed.id),
    summary: isPending ? null : summary, updated: data?.updated ?? [], dismiss: reset,
  }
}
