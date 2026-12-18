import { useState } from 'react'
import { useInfiniteQuery, useMutation, useMutationState, useQueryClient, type InfiniteData } from '@tanstack/react-query'
import type { Entry, EntryDetail, EntryPage, EntryQuery, Feed, MarkRead, StateChange, Updated } from './api.generated'

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch('/api/' + path, init)
  if (!response.ok) throw new Error(`Request failed (${response.status})`)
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
      // Reopening a cached article may still have a GET in flight with
      // pre-edit flags. Keep the cached body and commit the newer edit.
      if ('entry' in change) {
        void client.cancelQueries({ queryKey: ['entry', change.entry.id], predicate: q => !!q.state.data })
      }
      client.setQueryData<Feed[]>(['feeds'], old => old && counts(old, change))
      if ('list' in change) {
        // A bulk action finishes the unread queue, including unseen pages.
        const { feed_id, folder_id, starred } = change.list
        if (!starred) void client.invalidateQueries({
          queryKey: ['entries', { feed_id, folder_id, unread: true }], exact: true,
        })
      }
      client.setQueriesData<EntryDetail>({ queryKey: ['entry'] }, old =>
        old && { ...old, entry: apply(old.entry, change) })
      client.setQueriesData<InfiniteData<EntryPage>>({ queryKey: ['entries'] }, old =>
        old && { ...old, pages: old.pages.map(page => ({
          ...page, entries: page.entries.map(entry => apply(entry, change)),
        })) })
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
