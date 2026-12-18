import { useState } from 'react'
import { useInfiniteQuery, useMutation, useMutationState, useQueryClient, type InfiniteData } from '@tanstack/react-query'
import type { Entry, EntryDetail, EntryPage, EntryQuery, Feed, MarkRead, RefreshResult, StateChange, Updated } from './api.generated'

export class RequestError extends Error {
  readonly status: number

  constructor(status: number) {
    super(`Request failed (${status})`)
    this.status = status
  }
}

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch('/api/' + path, init)
  if (!response.ok) throw new RequestError(response.status)
  return response.json()
}

export function useEntries(filter: EntryQuery) {
  return useInfiniteQuery({
    queryKey: ['entries', filter],
    initialPageParam: {} as Pick<EntryQuery, 'before' | 'snapshot'>,
    queryFn: ({ pageParam, signal }) => {
      const params = new URLSearchParams()
      for (const [key, value] of Object.entries({ ...filter, ...pageParam })) {
        params.set(key, String(value))
      }
      return api<EntryPage>('entries?' + params, { signal })
    },
    getNextPageParam: ({ next_before, snapshot }) =>
      next_before === null ? undefined : { before: next_before, snapshot },
  })
}

type Change = { entry: Entry, patch: { read: boolean } | { starred: boolean } }
  | { list: MarkRead, feeds: Feed[], entries: Entry[] }

function inScope(feed: Feed, list: MarkRead) {
  return (list.feed_id === undefined || list.feed_id === feed.id)
    && (list.folder_id === undefined || list.folder_id === feed.folder_id)
}

export function apply(entry: Entry, change: Change): Entry {
  if ('entry' in change) return entry.id === change.entry.id ? { ...entry, ...change.patch } : entry
  const { list, feeds } = change
  if (entry.read || entry.id > list.snapshot || (list.starred && !entry.starred)) return entry
  return feeds.some(feed => feed.id === entry.feed_id && inScope(feed, list))
    ? { ...entry, read: true } : entry
}

function counts(feeds: Feed[], change: Change) {
  return feeds.map(feed => {
    let unread = feed.unread
    if ('entry' in change) {
      if (change.entry.feed_id !== feed.id || !('read' in change.patch)) return feed
      unread += Number(change.entry.read) - Number(change.patch.read)
    } else if (inScope(feed, change.list)) {
      unread = change.list.starred
        ? unread - change.entries.filter(e => e.feed_id === feed.id && !e.read).length
        : 0
    }
    return { ...feed, unread: Math.max(0, unread) }
  })
}

const mutationKey = ['reading']

export function useReading() {
  const client = useQueryClient()
  const [error, setError] = useState(false)
  // Keep pending edits separate from server data. Failure removes only that
  // edit, even if another entry was opened while the request was in flight.
  const pending = useMutationState({
    filters: { mutationKey, status: 'pending' },
    select: mutation => mutation.state.variables as Change,
  })
  const { mutate } = useMutation({
    mutationKey,
    scope: { id: 'reading' },
    mutationFn: async (change: Change) => {
      const single = 'entry' in change
      const body: StateChange | MarkRead = single
        ? { ids: [change.entry.id], ...change.patch } : change.list
      const result = await api<Updated>(single ? 'entries/state' : 'entries/mark-read', {
        method: single ? 'PATCH' : 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      })
      if (single && !result.updated) throw new Error('Entry no longer exists')
    },
    onSuccess(_, change) {
      // Infinite queries write back all pages captured at fetch start.
      // Cancel before editing the cache. Rows resumes interrupted pagination
      // when fetching stops. Restart initial loads and refetches explicitly.
      const restart = new Set<string>()
      void client.cancelQueries({
        fetchStatus: 'fetching',
        predicate(query) {
          const [kind, id] = query.queryKey
          if (kind !== 'entries' && kind !== 'entry') return false
          if (kind === 'entry' && 'entry' in change && id !== change.entry.id) return false
          if (!query.state.fetchMeta?.fetchMore) restart.add(query.queryHash)
          return true
        },
      })
      client.setQueryData<Feed[]>(['feeds'], old => old && counts(old, change))
      // A cache write clears query errors. Never turn a failed detail
      // refresh (including a deleted entry) back into a successful load.
      client.setQueriesData<EntryDetail>({
        queryKey: ['entry'], predicate: query => query.state.status === 'success',
      }, old => {
        if (!old) return
        const entry = apply(old.entry, change)
        return entry === old.entry ? undefined : { ...old, entry }
      })
      client.setQueriesData<InfiniteData<EntryPage>>({ queryKey: ['entries'] }, old =>
        old && { ...old, pages: old.pages.map(page => ({
          ...page, entries: page.entries.map(entry => apply(entry, change)),
        })) })
      if (restart.size) void client.refetchQueries({
        type: 'active', predicate: query => restart.has(query.queryHash),
      })
      if ('list' in change) {
        // A bulk action finishes the unread queue, including unseen pages.
        const { feed_id, folder_id, starred } = change.list
        if (!starred) void client.invalidateQueries({
          queryKey: ['entries', { feed_id, folder_id, unread: true }], exact: true,
        }, { cancelRefetch: false })
      }
    },
    onError() { setError(true) },
    onSettled() {
      // The server knows about unread items beyond the loaded pages.
      if (client.isMutating({ mutationKey }) === 1) {
        void client.invalidateQueries({ queryKey: ['feeds'] })
      }
    },
  })
  return {
    mutate, marking: pending.some(change => 'list' in change), error, dismiss: () => setError(false),
    project: (entry: Entry) => pending.reduce(apply, entry),
    feeds: (feeds: Feed[]) => pending.reduce(counts, feeds),
  }
}

// Nothing went wrong with feeds skipped for these reasons, as in `fft refresh`.
const skips = ['busy', 'changed', 'disabled', 'gone', 'not_found']

/** What to tell the user after a refresh, apart from the number of new entries. */
export function refreshProblem(results: RefreshResult[], isSingle: boolean): string | null {
  const failed = results.filter(({ error, retry_at }) =>
    error && retry_at === null && !skips.includes(error.code)).length
  if (!isSingle) return failed ? `Couldn’t refresh ${failed} ${failed === 1 ? 'feed' : 'feeds'}.` : null
  const [{ error, retry_at }] = results
  if (!error) return null
  if (retry_at !== null) {
    const time = new Date(retry_at * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
    return `The site asked fft to wait until ${time}.`
  }
  switch (error.code) {
    case 'busy': return 'This feed is already being refreshed.'
    case 'changed': return 'This feed changed during the refresh. Try again.'
    case 'disabled': return 'This feed is turned off.'
    case 'gone': return 'The publisher says this feed is gone for good.'
    default: return 'Couldn’t refresh this feed.'
  }
}

export function useRefresh(onRefreshed: (added: number) => void) {
  const client = useQueryClient()
  const { mutate, isPending, data, isError, reset } = useMutation({
    mutationKey: ['refresh'],
    mutationFn: async (path: string) => {
      const result = await api<RefreshResult | RefreshResult[]>(path, { method: 'POST' })
      const isSingle = !Array.isArray(result)
      const results = isSingle ? [result] : result
      return { results, problem: refreshProblem(results, isSingle) }
    },
    onSuccess({ results, problem }) {
      // Asking for a refresh also asks for a fresh queue. Invalidating alone
      // would reuse a first load that began before the refresh finished.
      for (const key of ['feeds', 'folders', 'entries']) {
        void client.cancelQueries({ queryKey: [key] })
          .then(() => client.invalidateQueries({ queryKey: [key] }))
      }
      const added = results.reduce((sum, result) => sum + result.added, 0)
      // The banner announces problems itself.
      if (added || !problem) onRefreshed(added)
    },
  })
  return {
    refresh: mutate, isPending, dismiss: reset,
    error: isError ? 'Couldn’t refresh.' : data?.problem ?? null,
  }
}
