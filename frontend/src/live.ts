import { useEffect, useState } from 'react'
import { useQueryClient, type InfiniteData, type Query, type QueryClient } from '@tanstack/react-query'
import type { Entry, EntryDetail, EntryLookup, EntryPage, EntryQuery, Feed, LibraryEvent } from './api.generated'
import { connect, type Connection } from './events'
import { isFieldQuery } from './fields'
import { entryPage, limited, listPage, nextPage, RequestError, send, supersede, writes, type ReaderPage } from './reading'

type List = InfiniteData<ReaderPage>
type Part = 'feeds' | 'lists' | 'article' | 'tags' | 'plugins' | 'transforms'

const parts: Record<Exclude<LibraryEvent['type'], 'fetch'>, Part[]> = {
  reload: ['feeds', 'lists', 'article', 'tags', 'plugins', 'transforms'],
  entries: ['feeds', 'lists', 'article', 'tags'],
  state: ['feeds', 'lists'],
  feeds: ['feeds', 'plugins'],
  refresh: ['feeds', 'plugins'],
  transforms: ['plugins', 'transforms', 'lists'],
}

const pageSize = 50

const running = new WeakMap<QueryClient, (changed: Part[]) => void>()

/** Applies a change made here to open lists and the article without moving
 * them, even if no event arrives for it. */
export function syncLibrary(client: QueryClient, changed: Part[]) {
  supersede()
  running.get(client)?.(changed)
}

/** Updates loaded rows and adds older entries that now match the filter.
 * Rows that stopped matching stay, so that the list holds still.
 * `current` has every known entry, `matching` the IDs the filter returned.
 * Matches below `cursor` are still to be loaded. Rows already shown there stay,
 * and later pages fill the gap above them. */
export function merge(data: List, current: Map<number, Entry>, matching: Set<number>,
  cursor: number | null, definitions?: EntryPage['field_definitions']): List {
  const { snapshot } = data.pages[0]
  const loaded = new Set(data.pages.flatMap(page => page.entries.map(entry => entry.id)))
  const rows = [...current.values()]
    .filter(entry => loaded.has(entry.id) || matching.has(entry.id))
    .sort((a, b) => b.id - a.id)
  const merged: List = { pages: [], pageParams: [] }
  let before: number | undefined
  do {
    const entries = rows.splice(0, pageSize)
    merged.pageParams.push(before === undefined ? {} : { before, snapshot })
    before = entries.at(-1)?.id
    merged.pages.push({ entries, snapshot, field_definitions: definitions, next_before: rows.length ? before! : cursor })
  } while (rows.length)
  return merged
}

// Keep surviving rows that fell out of the search at their old positions.
// Lookup supplies current metadata but no excerpt. Leave the fresh page
// boundaries and their score/ID cursors attached to the server's matches.
export function mergeRanked(previous: List, fresh: List, current: Map<number, Entry>, matching: Set<number>): List {
  const retained = new Map<number, Entry>()
  const seen = new Set<number>()
  let index = 0
  for (const page of previous.pages) {
    for (const old of page.entries) {
      if (seen.has(old.id)) continue
      seen.add(old.id)
      const entry = current.get(old.id)
      if (entry && !matching.has(old.id)) retained.set(index, { ...entry, excerpt: old.excerpt })
      index++
    }
  }
  let position = 0
  const pages = fresh.pages.map(page => {
    const entries: Entry[] = []
    for (const entry of page.entries) {
      while (retained.has(position)) {
        entries.push(retained.get(position)!)
        retained.delete(position++)
      }
      entries.push(entry)
      position++
    }
    return { ...page, entries }
  })
  for (const entry of retained.values()) pages.at(-1)!.entries.push(entry)
  return { ...fresh, pages }
}

// Lookup owns the rows and their positions. Walk only the matching prefix
// to verify the ranking and find a safe continuation. Never advance past
// an unseen ID. If a value crossed the boundary, replay from the last
// verified cursor (possibly the beginning) and deduplicate as we scroll.
export async function refreshFields(data: List, filter: EntryQuery, current: Map<number, Entry>, signal: AbortSignal): Promise<List> {
  // No rows are shown after a rejection, even on a continuation. Retry
  // the original criteria from the start in case the field has returned.
  if (data.pages.some(page => page.invalid)) {
    return { pages: [await listPage(filter, signal)], pageParams: [{}] }
  }
  const first = data.pages[0]
  const loaded = new Set(data.pages.flatMap(page => page.entries.map(entry => entry.id)))
  const entries = [...loaded].flatMap(id => current.get(id) ?? [])
  const expected = entries.filter(entry => !(filter.unread && entry.read) && !(filter.starred && !entry.starred))
  const incomplete = !!nextPage(data.pages.at(-1)!)
  let boundary: EntryQuery = { snapshot: first.snapshot }
  let index = 0
  let changed = first.changed
  function retained(page: ReaderPage, resume?: EntryQuery): List {
    return { pages: [{
      ...first, entries, changed, field_definitions: page.field_definitions,
      next_cursor: undefined, resume,
    }], pageParams: [{}] }
  }
  for (;;) {
    const page = await listPage({ ...filter, ...boundary, limit: Math.min(200, Math.max(1, expected.length - index)) }, signal)
    if (page.invalid) return { pages: [page], pageParams: [{}] }
    // After the last loaded star or unread flag goes away, a match can
    // belong to the next page. Resume before that row so it is included.
    if (!expected.length) {
      if (!incomplete && page.entries.length) changed = true
      return retained(page, incomplete && page.entries.length ? boundary : undefined)
    }
    changed ||= page.entries.some((entry, i) => expected[index + i]?.id !== entry.id)
    const unseen = page.entries.some(entry => !loaded.has(entry.id))
    index += page.entries.length
    const next = nextPage(page)
    if (!unseen && next && index < expected.length && page.entries.length) {
      boundary = next
      continue
    }
    changed ||= index !== expected.length || (!incomplete && !!next)
    return retained(page, incomplete ? (unseen ? boundary : next) : undefined)
  }
}

function synchronizer(client: QueryClient, onExpired: () => void) {
  const cache = client.getQueryCache()
  const pending = new Set<Part>()
  let timer: ReturnType<typeof setTimeout> | undefined
  let active: AbortController | undefined
  let membership = ''
  let addresses = ''

  function idle(query: Query, signal: AbortSignal) {
    return new Promise<void>(resolve => {
      const unsubscribe = cache.subscribe(check)
      signal.addEventListener('abort', check)
      function check() {
        if (query.state.fetchStatus === 'fetching' && query.isActive() && !signal.aborted) return
        unsubscribe()
        signal.removeEventListener('abort', check)
        resolve()
      }
      check()
    })
  }

  async function refresh(kind: string, signal: AbortSignal) {
    const filter = { queryKey: [kind], type: 'active' } as const
    // A refetch would join a first load, which may have started before the change.
    await client.cancelQueries(filter)
    signal.throwIfAborted()
    await client.refetchQueries(filter)
    signal.throwIfAborted()
    for (const { state } of cache.findAll(filter)) {
      const missing = state.error instanceof RequestError && state.error.status === 404
      if (state.status === 'error' && !missing) throw state.error
    }
  }

  async function refreshList(query: Query, signal: AbortSignal) {
    for (;;) {
      await idle(query, signal)
      signal.throwIfAborted()
      if (!query.isActive()) {
        // Another list opened. An article that stays open gets its flags there.
        pending.add('lists')
        return
      }
      const data = query.state.data as List | undefined
      if (!data) {
        // Recover a list that failed to load while the server was away.
        await client.refetchQueries({ queryKey: query.queryKey, exact: true }, { throwOnError: true })
        return
      }
      const { committed } = writes
      const { snapshot } = data.pages[0]
      const loaded = new Set(data.pages.flatMap(page => page.entries.map(entry => entry.id)))
      const current = new Map<number, Entry>()
      const filter = query.queryKey[1] as EntryQuery
      const fields = isFieldQuery(filter)
      let merged: (() => List) | undefined
      if (!fields) {
        let cursor = data.pages.at(-1)!.next_before
        // Ranked pages have no ID floor. Recompute their cursors together so
        // publisher edits can change both rank and highlighted text.
        const ranked: List | undefined = filter.q ? { pages: [], pageParams: [] } : undefined
        const floor = ranked ? 0 : cursor ?? 0
        // Any number of older entries can start to match, such as those of a
        // moved feed. Add up to a page of them and leave the rest to scrolling.
        let budget = loaded.size + pageSize
        let before: number | null = null
        let score: number | undefined
        let definitions: EntryPage['field_definitions']
        do {
          const params: EntryQuery = before ? { before, snapshot, ...(score !== undefined && { score }) } : {}
          const page: EntryPage = await entryPage({
            ...filter, snapshot, limit: ranked ? pageSize : Math.min(200, budget), ...params,
          }, signal)
          definitions = page.field_definitions
          for (const entry of page.entries) if (entry.id >= floor) current.set(entry.id, entry)
          budget -= page.entries.length
          before = page.next_before
          ranked?.pages.push(page)
          ranked?.pageParams.push(params)
          score = page.next_score
          if (ranked && ranked.pages.length >= data.pages.length) break
        } while (before && before > floor && budget > 0)
        if (before && before > floor) cursor = before
        const matching = new Set(current.keys())

        merged = () => ranked ? mergeRanked(data, ranked, current, matching)
          : merge(data, current, matching, cursor, definitions)
      }

      const open = cache.findAll({ queryKey: ['entry'], type: 'active' }).map(q => q.queryKey[1] as number)
      const rest = [...new Set([...loaded, ...open])].filter(id => !current.has(id))
      for (let i = 0; i < rest.length; i += 1000) {
        const found = await send<Entry[]>('POST', 'entries/lookup',
          { ids: rest.slice(i, i + 1000) } satisfies EntryLookup, limited(signal))
        for (const entry of found) current.set(entry.id, entry)
      }
      const updated = merged ? merged() : await refreshFields(data, filter, current, signal)
      signal.throwIfAborted()
      // A page, a new queue or a saved change got in between. Its data may be
      // newer than these answers, and a running fetch would overwrite them.
      if (query.state.data !== data || query.state.fetchStatus !== 'idle' || writes.committed !== committed) continue

      client.setQueryData<List>(query.queryKey, updated)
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

  async function update(batch: Set<Part>, signal: AbortSignal) {
    const lists = () => cache.findAll({ queryKey: ['entries'], type: 'active' })
    // Lists pass new flags on to a loaded article. One that is still loading
    // may come back with the old flags, so start over.
    const article = batch.has('article') || (batch.has('lists') && (
      cache.findAll({ queryKey: ['entry'], type: 'active', fetchStatus: 'fetching' }).length > 0
      || !lists().some(query => query.state.data)))

    async function library() {
      if (batch.has('feeds')) {
        await Promise.all([refresh('feeds', signal), refresh('folders', signal)])
        const feeds = client.getQueryData<Feed[]>(['feeds']) ?? []
        // Most feed events only record a fetch. Moves and removals change lists,
        // and addresses are the base of relative links in articles.
        const nextMembership = JSON.stringify(feeds.map(feed => [feed.id, feed.folder_id]))
        const nextAddresses = JSON.stringify(feeds.map(feed => [feed.id, feed.url, feed.site_url]))
        if (nextMembership !== membership) {
          batch.add('lists')
          supersede()
        }
        if (nextAddresses !== addresses) batch.add('article')
        membership = nextMembership
        addresses = nextAddresses
      }
      await Promise.all([
        batch.has('tags') && refresh('tags', signal),
        batch.has('lists') && refresh('arrivals', signal),
        batch.has('lists') && refresh('columnOptions', signal),
        batch.has('lists') && Promise.all(lists().map(query => refreshList(query, signal))),
        batch.has('article') && !article && refresh('entry', signal),
      ])
    }
    await Promise.all([
      library(), article && refresh('entry', signal),
      batch.has('plugins') && refresh('plugins', signal),
      batch.has('transforms') && refresh('transforms', signal),
    ])
  }

  async function run(signal: AbortSignal) {
    while (pending.size) {
      const batch = new Set(pending)
      pending.clear()
      try {
        await update(batch, signal)
        signal.throwIfAborted()
      } catch (error) {
        if (signal.aborted) return
        if (error instanceof RequestError && error.status === 401) {
          onExpired()
          return
        }
        // Nothing else would repeat this update while the stream stays open.
        batch.forEach(part => pending.add(part))
        // A hidden tab catches up when it is shown.
        if (document.visibilityState === 'hidden') return
        clearTimeout(timer)
        timer = setTimeout(start, 5000)
        return
      }
    }
  }

  function start() {
    if (active) return
    const controller = active = new AbortController()
    void run(controller.signal).finally(() => {
      if (active === controller) active = undefined
    })
  }

  return {
    add(changed: Part[]) {
      changed.forEach(part => pending.add(part))
      clearTimeout(timer)
      // Events from one change arrive together.
      timer = setTimeout(start, 50)
    },
    /** Drops everything that may be waiting on a lost connection. */
    reset() {
      active?.abort()
      active = undefined
      void client.cancelQueries({ queryKey: ['entries'], type: 'active' })
    },
    stop() {
      active?.abort()
      clearTimeout(timer)
    },
  }
}

/** Follows changes from the server, other tabs and the CLI. */
export function useLive(onExpired: () => void) {
  const client = useQueryClient()
  const [connection, setConnection] = useState<Connection>('open')
  const [fetching, setFetching] = useState<ReadonlySet<number>>(new Set())
  useEffect(() => {
    const sync = synchronizer(client, onExpired)
    running.set(client, sync.add)
    let reconnect = false
    const disconnect = connect({
      onExpired,
      onStatus: setConnection,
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
        if (event.type === 'reload') {
          setFetching(new Set())
          if (reconnect) sync.reset()
          reconnect = true
        }
        // Ignore events added by a newer server.
        if (!Object.hasOwn(parts, event.type)) return
        const changed = parts[event.type]
        if (changed.includes('lists')) supersede()
        sync.add(changed)
      },
    })
    return () => {
      disconnect()
      running.delete(client)
      sync.stop()
    }
  }, [client, onExpired])
  return { connection, fetching }
}
