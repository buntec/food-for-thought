import { useState } from 'react'
import { hashKey, useInfiniteQuery, useMutation, useMutationState, useQuery, useQueryClient, type InfiniteData, type QueryClient } from '@tanstack/react-query'
import type { ApiError, Entry, EntryDetail, EntryPage, EntryQuery, Feed, MarkRead, StateChange, Transform, Updated } from './api.generated'
import { isFieldQuery } from './fields'

export class RequestError extends Error {
  readonly status: number
  readonly detail: ApiError | null

  constructor(status: number, detail: ApiError | null = null) {
    super(`Request failed (${status})`)
    this.status = status
    this.detail = detail
  }
}

/** Reads give up eventually, as a lost connection may never report an error. */
export function limited(signal?: AbortSignal | null) {
  const timeout = AbortSignal.timeout(30_000)
  return signal ? AbortSignal.any([signal, timeout]) : timeout
}

async function request(path: string, init?: RequestInit) {
  const response = await fetch('/api/' + path, init?.method ? init : { ...init, signal: limited(init?.signal) })
  if (!response.ok) {
    // Listener policies and proxies can answer without an ApiError.
    const detail = await response.json().catch(() => null)
    throw new RequestError(response.status, detail?.code ? detail : null)
  }
  return response
}

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await request(path, init)
  return response.status === 204 ? undefined as T : response.json()
}

export function send<T = void>(method: string, path: string, body?: unknown, signal?: AbortSignal) {
  return api<T>(path, {
    method, signal,
    ...(body !== undefined && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
  })
}

const revisionHeader = 'X-Transform-Revision'

export type TransformList = { feed: number | null, revision: string, steps: Transform[] }

function transformPath(feed: number | null) {
  return feed === null ? 'transforms' : `feeds/${feed}/transforms`
}

export async function readTransforms(feed: number | null, signal?: AbortSignal): Promise<TransformList> {
  const response = await request(transformPath(feed), { signal })
  const revision = response.headers.get(revisionHeader)
  if (!revision) throw new Error('Missing transform revision')
  const steps: Transform[] = await response.json()
  if (!Array.isArray(steps) || !steps.every(step => typeof step?.name === 'string'
    && (step.config === undefined || (step.config && typeof step.config === 'object' && !Array.isArray(step.config))))) {
    throw new Error('fft didn’t return a valid plugin list.')
  }
  return { feed, revision, steps }
}

/** Keep the snapshot from when editing began, even if a live update refreshes the cache. */
export async function saveTransforms(original: TransformList, steps: Transform[], signal?: AbortSignal) {
  const response = await request(transformPath(original.feed), {
    method: 'PUT', signal,
    headers: { 'Content-Type': 'application/json', [revisionHeader]: original.revision },
    body: JSON.stringify(steps),
  })
  if (response.status !== 204) throw new Error('fft didn’t confirm the save. Reload to check the saved list.')
}

export function entryPage(query: EntryQuery, signal?: AbortSignal) {
  const params = new URLSearchParams()
  for (const [key, value] of Object.entries(query)) params.set(key, String(value))
  return api<EntryPage>('entries?' + params, { signal })
}

export type ReaderPage = EntryPage & { invalid?: boolean, changed?: boolean, resume?: EntryQuery }

// A rejected view must not silently become an unrestricted read or write.
// Discover the current catalog for recovery, without using any of its rows.
export async function listPage(query: EntryQuery, signal: AbortSignal): Promise<ReaderPage> {
  try {
    return await entryPage(query, signal)
  } catch (error) {
    if (!isFieldQuery(query) || !(error instanceof RequestError) || error.status !== 400) throw error
    const catalog = await entryPage({ feed_id: query.feed_id, limit: 1 }, signal)
    return { ...catalog, entries: [], next_before: null, invalid: true }
  }
}

export function nextPage({ next_before, next_score, next_cursor, snapshot, resume, invalid }: ReaderPage): EntryQuery | undefined {
  if (invalid) return
  if (resume) return resume
  if (next_cursor !== undefined) return { cursor: next_cursor, snapshot }
  if (next_before !== null) return { before: next_before, snapshot, ...(next_score !== undefined && { score: next_score }) }
}

export function useEntries(filter: EntryQuery, enabled: boolean) {
  return useInfiniteQuery({
    // An unreadable view must not observe cached pages of the base list.
    queryKey: enabled ? ['entries', filter] : ['invalid-view'],
    enabled,
    initialPageParam: {} as EntryQuery,
    queryFn: ({ pageParam, signal }) => listPage({ ...filter, ...pageParam }, signal),
    getNextPageParam: nextPage,
    // Returning to a field list rechecks it in place (see live.ts).
    refetchOnMount: !isFieldQuery(filter),
  })
}

export function arrivalProbe(filter: EntryQuery, snapshot: number): EntryQuery {
  if (filter.q) return { ...filter, after: snapshot }
  if (!isFieldQuery(filter)) return filter
  const probe = { ...filter, limit: 1 }
  delete probe.sort
  return probe
}

let latest = new AbortController()

/** Restarts a fresh queue that is loading, as its answer may predate a change. */
export function supersede() {
  latest.abort()
  latest = new AbortController()
}

/** Identifies a list as of one snapshot. */
export function queueKey(filter: EntryQuery, snapshot: number) {
  return hashKey([filter, snapshot])
}

/** Entries that arrived after the list's snapshot. They stay out of the list
 * until the reader asks for a fresh one. */
export function useArrivals(filter: EntryQuery, snapshot: number | undefined, changed: boolean, onShow: (queue: string) => void) {
  const client = useQueryClient()
  const { data } = useQuery({
    queryKey: ['arrivals', filter, snapshot],
    enabled: snapshot !== undefined,
    queryFn: async ({ signal }) => {
      const { entries, next_before } = await listPage(arrivalProbe(filter, snapshot!), signal)
      const count = entries.filter(entry => entry.id > snapshot!).length
      return { count, more: count === entries.length && next_before !== null }
    },
  })
  const show = useMutation({
    async mutationFn(filter: EntryQuery) {
      for (;;) {
        const { signal } = latest
        let page: EntryPage
        try {
          page = await listPage(filter, signal)
        } catch (error) {
          if (signal.aborted) continue
          throw error
        }
        if (signal.aborted) continue
        // Apply it right here, so that no change can get in between.
        const queryKey = ['entries', filter]
        void client.cancelQueries({ queryKey, exact: true })
        onShow(queueKey(filter, page.snapshot))
        client.setQueryData<InfiniteData<EntryPage>>(queryKey, { pages: [page], pageParams: [{}] })
        return
      }
    },
  })
  const count = data?.count ?? 0
  // The last request may belong to a list that is no longer open.
  const mine = !!show.variables && hashKey([show.variables]) === hashKey([filter])
  return {
    label: !count && !changed ? null : mine && show.isError ? 'Retry loading new entries'
      : isFieldQuery(filter) ? count ? 'Show new entries' : 'Update results'
      : `${count}${data?.more ? '+' : ''} new ${count === 1 ? 'entry' : 'entries'}`,
    isLoading: mine && show.isPending, show: () => show.mutate(filter),
  }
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
  // Only the server knows which live values matched under the writer lock.
  if (list.predicates) return entry
  if (list.tag_id !== undefined && !entry.tag_ids.includes(list.tag_id)) return entry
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
    } else if (!change.list.predicates && inScope(feed, change.list)) {
      unread = change.list.starred || change.list.tag_id
        ? unread - change.entries.filter(e => e.feed_id === feed.id && !e.read).length
        : 0
    }
    return { ...feed, unread: Math.max(0, unread) }
  })
}

const mutationKey = ['reading']

/** Waits until the changes made so far are saved, but for at most five seconds. */
export function saved(client: QueryClient) {
  return new Promise<void>(resolve => {
    const timer = setTimeout(done, 5000)
    const unsubscribe = client.getMutationCache().subscribe(check)
    function done() {
      clearTimeout(timer)
      unsubscribe()
      resolve()
    }
    function check() {
      if (!client.isMutating({ mutationKey })) done()
    }
    check()
  })
}

/** Lets live updates notice that a change was saved while they were loading. */
export const writes = { committed: 0 }

export function useReading(sync: () => void) {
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
      const result = await (single
        ? send<Updated>('PATCH', 'entries/state', body)
        : send<Updated>('POST', 'entries/mark-read', body))
      if (single && !result.updated) throw new Error('Entry no longer exists')
    },
    onSuccess(_, change) {
      writes.committed++
      supersede()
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
        // A bulk action finishes the exact unread queue, including unseen
        // pages. Keep its cutoff, even if matching articles just arrived.
        const { feed_id, folder_id, tag_id, starred, predicates, snapshot } = change.list
        if (!starred && feed_id) client.setQueriesData<InfiniteData<ReaderPage>>({
          queryKey: ['entries', { feed_id, unread: true }],
          predicate: query => {
            const filter = query.queryKey[1] as EntryQuery
            return isFieldQuery(filter) && filter.folder_id === folder_id && filter.tag_id === tag_id
              && filter.predicates === JSON.stringify(predicates)
          },
        }, old => {
          const first = old?.pages[0]
          if (!first || first.snapshot > snapshot || first.invalid) return
          return { pages: [{ ...first, entries: [], changed: false, next_cursor: undefined, resume: undefined }], pageParams: [{}] }
        })
        sync()
        if (predicates) return
        if (!starred) void client.invalidateQueries({
          queryKey: ['entries', { feed_id, folder_id, tag_id, unread: true }], exact: true,
        }, { cancelRefetch: false })
      }
    },
    onError(_, change) {
      if ('list' in change && change.list.predicates) sync()
      setError(true)
    },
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
