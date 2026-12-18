import { useState } from 'react'
import { useMutation, useQueryClient, type QueryClient } from '@tanstack/react-query'
import type { ApiError, Feed, Problem, RefreshResult } from './api.generated'
import { RequestError, send } from './reading'

export function name(feed: Feed) {
  return feed.custom_title || feed.title || feed.url
}

export function plural(count: number, noun: string) {
  return `${count} ${noun}${count === 1 ? '' : 's'}`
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
  const { title, help } = feed.source.startsWith('plugin:') && (feed.problem ?? 'other') === 'other'
    ? { title: 'The plugin for this feed failed', help: 'Check the plugin using the details, then retry.' }
    : problems[feed.problem ?? 'other']
  return { title, help: help + ' fft also keeps trying on its own.' }
}

function time(seconds: number) {
  return new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

export function advice(error: ApiError): Advice {
  if (error.problem) return problems[error.problem]
  switch (error.code) {
    case 'invalid_url': return { title: 'That isn’t a web address', help: 'Enter one like example.org or https://example.org/feed.' }
    case 'not_feed': return { title: 'No feed found', help: problems.not_feed.help }
    case 'conflict': return { title: 'You already follow this feed', help: 'Remove this subscription if you no longer need both.' }
    case 'not_found': return { title: 'This no longer exists', help: 'It may have been removed elsewhere. Reload the page.' }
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
export function reload(client: QueryClient, content: boolean) {
  if (content) {
    void client.invalidateQueries({ queryKey: ['entries'] })
    void client.invalidateQueries({ queryKey: ['entry'] })
  }
  return Promise.all([
    client.invalidateQueries({ queryKey: ['feeds'] }),
    client.invalidateQueries({ queryKey: ['folders'] }),
  ])
}

// Refreshing from here instead of in one batch request gives exact progress.
// Browsers allow about six connections per server, which reading also needs.
const JOBS = 3
// Nothing went wrong with these, as in `fft refresh`.
const skipped = ['busy', 'changed', 'disabled', 'gone', 'not_found']

export function useRefresh() {
  const client = useQueryClient()
  const [done, setDone] = useState(0)
  const { mutate, reset, isPending, variables, data, error } = useMutation({
    mutationFn: async (feeds: Feed[]) => {
      const queue = [...feeds]
      let added = 0
      let failed = 0
      let last: RefreshResult | undefined
      async function work() {
        for (let feed = queue.shift(); feed; feed = queue.shift()) {
          try {
            last = await send<RefreshResult>('POST', `feeds/${feed.id}/refresh`)
            added += last.added
            if (last.error && last.retry_at === null && !skipped.includes(last.error.code)) failed++
          } catch (error) {
            if (!(error instanceof RequestError) || error.status === 401) {
              queue.length = 0
              throw error
            }
            if (error.status !== 404) failed++
          }
          setDone(count => count + 1)
        }
      }
      await Promise.all(Array.from({ length: JOBS }, work))
      return { added, failed, last }
    },
    onMutate: () => setDone(0),
    onSettled: () => {
      // Fill empty lists. Others offer their new articles instead of moving.
      void client.invalidateQueries({
        queryKey: ['entries'],
        predicate: query => !(query.state.data as { pages: { entries: unknown[] }[] } | undefined)
          ?.pages.some(page => page.entries.length),
      })
      return reload(client, false)
    },
  })

  let summary: string | null = null
  if (error) summary = explain(error).title + '. ' + explain(error).help
  else if (data && variables) {
    const { added, failed, last } = data
    const single = variables.length === 1
    if (single && last?.retry_at) summary = `The site asked fft to wait until ${time(last.retry_at)}.`
    else if (single && last?.error?.code === 'busy') summary = advice(last.error).title + '.'
    else if (single && failed) summary = `Couldn’t refresh ${name(variables[0])}.`
    else {
      summary = (added ? plural(added, 'new article') : 'No new articles') + '.'
      if (failed) summary += ` ${plural(failed, 'feed')} couldn’t be refreshed.`
    }
  }
  return {
    start: (feeds: Feed[]) => { if (!isPending) mutate(feeds) },
    isPending, done, total: variables?.length ?? 0,
    has: (feed: Feed) => isPending && !!variables?.some(f => f.id === feed.id),
    summary: isPending ? null : summary, added: data?.added ?? 0, dismiss: reset,
  }
}
