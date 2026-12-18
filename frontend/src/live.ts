import { useEffect, useState } from 'react'
import { useQueryClient, type InfiniteData, type Query, type QueryClient } from '@tanstack/react-query'
import type { Entry, EntryDetail, EntryPage, EntryQuery, Feed, LibraryEvent } from './api.generated'
import { connect } from './events'
import { api, entryPage, post, RequestError, writes } from './reading'

type List = InfiniteData<EntryPage>
type Part = 'feeds' | 'lists' | 'article'

const parts: Record<Exclude<LibraryEvent['type'], 'fetch'>, Part[]> = {
  reload: ['feeds', 'lists', 'article'],
  entries: ['feeds', 'lists', 'article'],
  state: ['feeds', 'lists'],
  feeds: ['feeds'],
  refresh: ['feeds'],
}

/** Updates loaded rows and adds older entries that now match the filter.
 * Rows that stopped matching stay, so that the list holds still.
 * `current` has every known entry, `matching` the IDs the filter returned. */
export function merge(data: List, current: Map<number, Entry>, matching: Set<number>): List {
  const loaded = new Set(data.pages.flatMap(page => page.entries.map(entry => entry.id)))
  const rows = [...current.values()]
    .filter(entry => loaded.has(entry.id) || matching.has(entry.id))
    .sort((a, b) => b.id - a.id)
  let ceiling = Infinity
  return { ...data, pages: data.pages.map(page => {
    const above = ceiling
    const floor = ceiling = page.next_before ?? 0
    return { ...page, entries: rows.filter(entry => entry.id >= floor && entry.id < above) }
  }) }
}

function synchronizer(client: QueryClient, onExpired: () => void) {
  const cache = client.getQueryCache()
  const pending = new Set<Part>()
  let timer: ReturnType<typeof setTimeout> | undefined
  let running = false
  let stopped = false
  let membership = ''
  let addresses = ''

  function idle(query: Query) {
    return new Promise<void>(resolve => {
      const unsubscribe = cache.subscribe(check)
      function check() {
        if (query.state.fetchStatus === 'fetching' && query.isActive() && !stopped) return
        unsubscribe()
        resolve()
      }
      check()
    })
  }

  async function refresh(kind: string) {
    const filter = { queryKey: [kind], type: 'active' } as const
    // A refetch joins a first load that may have started before the change.
    await Promise.all(cache.findAll(filter).filter(query => query.state.data === undefined).map(idle))
    await client.refetchQueries(filter)
    for (const { state } of cache.findAll(filter)) {
      const missing = state.error instanceof RequestError && state.error.status === 404
      if (state.status === 'error' && !missing) throw state.error
    }
  }

  async function refreshList(query: Query) {
    for (;;) {
      await idle(query)
      if (stopped || !query.isActive()) return
      const data = query.state.data as List | undefined
      if (!data) {
        // Recover a list that failed to load while the server was away.
        await client.refetchQueries({ queryKey: query.queryKey, exact: true }, { throwOnError: true })
        return
      }
      const { committed } = writes
      const { snapshot } = data.pages[0]
      const floor = data.pages.at(-1)?.next_before ?? 0
      const current = new Map<number, Entry>()
      let before: number | null = null
      do {
        const page: EntryPage = await entryPage({
          ...query.queryKey[1] as EntryQuery, snapshot, limit: 200, ...(before && { before }),
        })
        for (const entry of page.entries) if (entry.id >= floor) current.set(entry.id, entry)
        before = page.next_before
      } while (before && before > floor && !stopped)
      const matching = new Set(current.keys())

      const open = cache.findAll({ queryKey: ['entry'], type: 'active' }).map(q => q.queryKey[1] as number)
      const rest = [...new Set([...data.pages.flatMap(page => page.entries.map(entry => entry.id)), ...open])]
        .filter(id => !current.has(id))
      for (let i = 0; i < rest.length; i += 1000) {
        const found = await api<Entry[]>('entries/lookup', post({ ids: rest.slice(i, i + 1000) }))
        for (const entry of found) current.set(entry.id, entry)
      }
      if (stopped) return
      // A page, a new queue or a saved change got in between. Its data may be
      // newer than these answers, and a running fetch would overwrite them.
      if (query.state.data !== data || query.state.fetchStatus !== 'idle' || writes.committed !== committed) continue

      client.setQueryData<List>(query.queryKey, merge(data, current, matching))
      client.setQueriesData<EntryDetail>({
        queryKey: ['entry'], predicate: q => q.state.status === 'success',
      }, old => {
        const entry = old && current.get(old.entry.id)
        // Other metadata arrives together with the article text.
        return entry && { ...old, entry: { ...old.entry, read: entry.read, starred: entry.starred } }
      })
      return
    }
  }

  async function update(batch: Set<Part>) {
    if (batch.has('feeds')) {
      await Promise.all([refresh('feeds'), refresh('folders')])
      const feeds = client.getQueryData<Feed[]>(['feeds']) ?? []
      // Most feed events only record a fetch. Moves and removals change lists,
      // and addresses are the base of relative links in articles.
      const nextMembership = JSON.stringify(feeds.map(feed => [feed.id, feed.folder_id]))
      const nextAddresses = JSON.stringify(feeds.map(feed => [feed.id, feed.url, feed.site_url]))
      if (nextMembership !== membership) batch.add('lists')
      if (nextAddresses !== addresses) batch.add('article')
      membership = nextMembership
      addresses = nextAddresses
    }
    await Promise.all([
      batch.has('lists') && refresh('arrivals'),
      batch.has('lists') && Promise.all(cache.findAll({ queryKey: ['entries'], type: 'active' }).map(refreshList)),
      batch.has('article') && refresh('entry'),
    ])
  }

  async function run() {
    timer = undefined
    if (running) return
    running = true
    while (pending.size && !stopped) {
      const batch = new Set(pending)
      pending.clear()
      try {
        await update(batch)
      } catch (error) {
        if (stopped) break
        if (error instanceof RequestError && error.status === 401) {
          onExpired()
          break
        }
        // Nothing else would repeat this update while the stream stays open.
        batch.forEach(part => pending.add(part))
        clearTimeout(timer)
        timer = setTimeout(run, 5000)
        break
      }
    }
    running = false
  }

  return {
    add(changed: Part[]) {
      changed.forEach(part => pending.add(part))
      clearTimeout(timer)
      // Events from one change arrive together.
      timer = setTimeout(run, 50)
    },
    stop() {
      stopped = true
      clearTimeout(timer)
    },
  }
}

/** Follows changes from the server, other tabs and the CLI. */
export function useLive(onExpired: () => void) {
  const client = useQueryClient()
  const [connected, setConnected] = useState(true)
  const [fetching, setFetching] = useState<ReadonlySet<number>>(new Set())
  useEffect(() => {
    const sync = synchronizer(client, onExpired)
    const disconnect = connect({
      onExpired,
      onStatus: setConnected,
      onEvent(event) {
        if (event.type === 'fetch') {
          setFetching(old => {
            const next = new Set(old)
            if (event.active) next.add(event.feed_id)
            else next.delete(event.feed_id)
            return next
          })
          return
        }
        if (event.type === 'reload') setFetching(new Set())
        // Ignore events added by a newer server.
        if (event.type in parts) sync.add(parts[event.type])
      },
    })
    return () => {
      disconnect()
      sync.stop()
    }
  }, [client, onExpired])
  return { connected, fetching }
}
