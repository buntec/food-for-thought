// Adapted from Astryx table-inbox, copyright Meta Platforms, Inc. and affiliates.
import { useCallback, useEffect, useEffectEvent, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { defaultRangeExtractor, useVirtualizer, type Range, type VirtualItem } from '@tanstack/react-virtual'
import { AppShell } from '@astryxdesign/core/AppShell'
import { SideNav, SideNavItem } from '@astryxdesign/core/SideNav'
import { HStack, Layout, LayoutContent, LayoutHeader, LayoutPanel, VStack } from '@astryxdesign/core/Layout'
import { Badge } from '@astryxdesign/core/Badge'
import { Button } from '@astryxdesign/core/Button'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { List, ListItem } from '@astryxdesign/core/List'
import { TabList, Tab } from '@astryxdesign/core/TabList'
import { Heading, Text } from '@astryxdesign/core/Text'
import { useAnnounce } from '@astryxdesign/core/hooks'
import type { Entry, EntryDetail, Feed, Folder } from './api.generated'
import { Article, date, originalUrl } from './Article'
import { api, RequestError, useEntries, useReading, useRefresh } from './reading'
import { ShortcutHelp } from './ShortcutHelp'
import { useShortcuts, useShortcutSetting } from './shortcuts'

const route = /^#(library|feed-\d+|folder-\d+)\/(unread|all|starred)(?:\/(\d+))?$/

function subscribe(update: () => void) {
  window.addEventListener('hashchange', update)
  return () => window.removeEventListener('hashchange', update)
}

function go(hash: string) {
  location.hash = hash
}

function name(feed: Feed) {
  return feed.custom_title || feed.title || feed.url
}

function total(feeds: Feed[]) {
  return feeds.reduce((sum, feed) => sum + feed.unread, 0)
}

type Positions = Map<string, { offset: number, measurements: VirtualItem[] }>

// The entry that shortcuts act on. It is the open one unless the user has
// moved to another row since, so it only holds for the address it was set at.
type Cursor = { at: string, id: number, takesFocus: boolean }

// A step that has to wait for more of the list before its target is known.
type Waiting = { at: string, from: number | undefined, direction: 1 | -1, opens: boolean }

function Rows({ entries, names, selected, cursor, request, onFocus, url, more, load, loads, positions, status }: {
  cursor: number | undefined, request: Cursor | undefined, onFocus: (id: number) => void,
  positions: Positions, status: React.ReactNode,
  entries: Entry[], names: Map<number, string>, selected: number, url: string,
  more: boolean, load: () => void, loads: number,
}) {
  const [saved] = useState(() => positions.get(url))
  const ref = useRef<HTMLDivElement>(null)
  const getItemKey = useCallback((index: number) => entries[index].id, [entries])
  const cursorIndex = entries.findIndex(entry => entry.id === cursor)
  // Scrolling away must not unmount the focused row.
  const rangeExtractor = useCallback((range: Range) => {
    const indexes = defaultRangeExtractor(range)
    return cursorIndex < 0 || indexes.includes(cursorIndex) ? indexes
      : [...indexes, cursorIndex].sort((a, b) => a - b)
  }, [cursorIndex])
  // eslint-disable-next-line react-hooks/incompatible-library -- read the virtual range on each scroll render
  const rows = useVirtualizer({
    initialOffset: saved?.offset, initialMeasurementsCache: saved?.measurements,
    count: entries.length, getScrollElement: () => ref.current,
    getItemKey, rangeExtractor, estimateSize: () => 60, useAnimationFrameWithResizeObserver: true, overscan: 8,
  })
  useLayoutEffect(() => {
    return () => {
      positions.set(url, { offset: rows.scrollOffset ?? 0, measurements: rows.takeSnapshot() })
    }
  }, [positions, rows, url])
  const handled = useRef(request)
  const followCursor = useEffectEvent(() => {
    const isRequested = request !== handled.current && request?.takesFocus
    handled.current = request
    const row = ref.current?.querySelector(`[data-index="${cursorIndex}"]`)
    const active = document.activeElement
    const focused = active?.closest('[data-index]')
    // Closing the article with Back leaves focus on its row. Act on that one.
    if (cursor === undefined && focused && ref.current?.contains(focused)) {
      const entry = entries[Number(focused.getAttribute('data-index'))]
      if (entry) onFocus(entry.id)
      return
    }
    // Back and Forward move focus too, but only if it is already in the list.
    if (!row || !(isRequested || (ref.current?.contains(active) && !row.contains(active)))) return
    row.scrollIntoView({ block: 'nearest' })
    row.querySelector('a')?.focus({ preventScroll: true })
  })
  useLayoutEffect(() => followCursor(), [cursor, request])
  const visible = rows.getVirtualItems()
  const last = visible.at(-1)
  const nearEnd = last && last.index >= entries.length - 5
  useEffect(() => {
    if (nearEnd && more) load()
  }, [nearEnd, more, load, loads])

  return <LayoutContent ref={ref} padding={4} isScrollable>
    <section aria-label="Entries" style={{ height: rows.getTotalSize(), position: 'relative', overflowAnchor: 'none' }}>
      {visible.map(row => {
        const entry = entries[row.index]
        return <section key={entry.id} data-index={row.index} ref={rows.measureElement}
          onFocus={() => onFocus(entry.id)}
          style={{ position: 'absolute', insetInline: 0, top: row.start, scrollMarginBlock: 'var(--spacing-4)',
            zIndex: entry.id === cursor ? 1 : undefined }}>
          {/* Neither the list nor the next row may cut off the focus ring. */}
          <List style={{ overflow: 'visible' }}>
            <ListItem href={url + '/' + entry.id} isSelected={selected === entry.id}
              label={<Text weight={entry.read ? 'normal' : 'bold'} maxLines={2} wordBreak="break-word">
                {entry.starred && '★ '}{entry.title || 'Untitled'}
              </Text>}
              description={[entry.read ? 'Read' : 'Unread', names.get(entry.feed_id), date(entry)].filter(Boolean).join(' · ')} />
          </List>
        </section>
      })}
    </section>
    {status}
  </LayoutContent>
}

export function App({ mode, cycle }: { mode: string, cycle: () => void }) {
  const [positions] = useState<Positions>(() => new Map())
  const hash = useSyncExternalStore(subscribe, () => location.hash)
  const [, scope = 'library', filter = 'unread', id] = route.exec(hash) ?? []
  const url = '#' + scope + '/' + filter
  const scopeId = Number(scope.split('-')[1])
  const constraints = {
    ...(scope.startsWith('feed-') && { feed_id: scopeId }),
    ...(scope.startsWith('folder-') && { folder_id: scopeId }),
    ...(filter === 'starred' && { starred: true }),
  }
  const pages = useEntries({ ...constraints, ...(filter === 'unread' && { unread: true }) })
  const subscriptions = useQuery({ queryKey: ['feeds'], queryFn: ({ signal }) => api<Feed[]>('feeds', { signal }) })
  const folders = useQuery({ queryKey: ['folders'], queryFn: () => api<Folder[]>('folders') })
  const reading = useReading()
  const feeds = reading.feeds(subscriptions.data ?? [])
  const names = new Map(feeds.map(feed => [feed.id, name(feed)]))
  const loaded = pages.data?.pages.flatMap(page => page.entries.map(reading.project)) ?? []
  const entries = filter === 'starred' ? loaded.filter(entry => entry.starred) : loaded
  // A save can cancel a page load before it ever renders as fetching. Count
  // settled loads, so that whoever still needs the page asks again.
  const { hasNextPage, isFetching, isError, fetchNextPage } = pages
  const [loads, setLoads] = useState(0)
  const loadMore = useCallback(() => {
    void fetchNextPage({ cancelRefetch: false }).then(() => setLoads(count => count + 1))
  }, [fetchNextPage])
  // Removing the final visible star can leave only the next page.
  useEffect(() => {
    if (!entries.length && hasNextPage && !isFetching && !isError) loadMore()
  }, [entries.length, hasNextPage, isFetching, isError, loadMore, loads])
  const title = constraints.feed_id ? names.get(scopeId) : constraints.folder_id
    ? folders.data?.find(folder => folder.id === scopeId)?.name : 'All feeds'
  function nav(key: string, label: string, count: number, children?: React.ReactNode) {
    return <SideNavItem key={key} label={label} href={'#' + key + '/' + filter}
      isSelected={scope === key} endContent={<Badge label={count} />}>{children}</SideNavItem>
  }
  const first = pages.data?.pages[0]
  const [moved, setMoved] = useState<Cursor>()
  const cursor = moved?.at === hash ? moved.id : id ? Number(id) : undefined
  // Forget it on leaving, or Back would silently bring an old selection back.
  if (moved && moved.at !== hash) setMoved(undefined)
  const [waiting, setWaiting] = useState<Waiting>()
  if (waiting && (waiting.at !== hash || waiting.from !== cursor)) setWaiting(undefined)
  const scroller = useRef<HTMLDivElement>(null)
  const tabs = useRef<Record<string, HTMLButtonElement | null>>({})
  const client = useQueryClient()
  const announce = useAnnounce()
  const { refresh, isPending: isRefreshing, ...refreshing } = useRefresh(added =>
    announce(added ? `${added} new ${added === 1 ? 'entry' : 'entries'}` : 'No new entries'))
  const refreshList = () => {
    if (!isRefreshing) refresh((scope === 'library' ? 'feeds' : scope.replace('-', 's/')) + '/refresh')
  }
  const canMarkAll = first && !reading.marking && subscriptions.data
    && (pages.hasNextPage || entries.some(entry => !entry.read))
  const markAll = () => {
    if (!canMarkAll) return
    reading.mutate({ list: { ...constraints, snapshot: first.snapshot }, feeds, entries })
    announce('Marked all read')
  }

  function select(entry: number, opens: boolean) {
    const at = opens ? url + '/' + entry : hash
    setMoved({ at, id: entry, takesFocus: true })
    if (opens) go(at)
  }
  // Lists run from the newest ID down. Comparing IDs also works when the
  // current entry isn't in the list, such as one opened from a link.
  function neighbor(direction: 1 | -1) {
    const target = cursor === undefined ? (direction > 0 ? entries[0] : undefined)
      : direction > 0 ? entries.find(entry => entry.id < cursor) : entries.findLast(entry => entry.id > cursor)
    const last = loaded.at(-1)
    const isKnown = direction > 0 ? target !== undefined
      : cursor === undefined || (last !== undefined && last.id <= cursor)
    return !isKnown && (pages.isPending || hasNextPage) ? 'unknown' : target
  }
  function step(direction: 1 | -1, opens: boolean) {
    const target = neighbor(direction)
    if (target !== 'unknown') {
      if (target) select(target.id, opens)
      return
    }
    // Try again after a failed page. Otherwise the effect below loads it.
    if (isError && !isFetching) loadMore()
    setWaiting({ at: hash, from: cursor, direction, opens })
  }
  const resume = useEffectEvent(() => {
    if (!waiting) return
    const target = neighbor(waiting.direction)
    if (target !== 'unknown') {
      setWaiting(undefined)
      if (target) select(target.id, waiting.opens)
    } else if (isFetching) return
    else if (isError) setWaiting(undefined)
    else if (hasNextPage) loadMore()
  })
  // eslint-disable-next-line react-hooks/set-state-in-effect -- continues once the query has loaded a page
  useEffect(() => resume(), [waiting, pages.data, isFetching, isError, loads])

  // When the current row leaves the list, such as after unstarring it, its
  // focus goes too. An open article stays current. Otherwise move on.
  const isListed = entries.some(entry => entry.id === cursor)
  const before = useRef({ url, cursor, isListed })
  const leaveRow = useEffectEvent(() => {
    const { current } = before
    before.current = { url, cursor, isListed }
    if (isListed || !current.isListed || current.url !== url || current.cursor !== cursor || cursor === undefined) return
    const lostFocus = !document.activeElement || document.activeElement === document.body
    const tab = tabs.current[filter]
    if (cursor === Number(id)) {
      if (lostFocus) (scroller.current ?? tab)?.focus()
      return
    }
    const next = entries.find(entry => entry.id < cursor) ?? entries.findLast(entry => entry.id > cursor)
    setMoved(next && { at: hash, id: next.id, takesFocus: lostFocus })
    if (!next && lostFocus) tab?.focus()
  })
  // eslint-disable-next-line react-hooks/set-state-in-effect -- focus and cursor follow the removed DOM row
  useLayoutEffect(() => leaveRow(), [url, cursor, isListed])
  function open() {
    const target = cursor ?? entries[0]?.id
    if (target !== undefined) select(target, true)
  }
  function page(direction: 1 | -1, event: KeyboardEvent) {
    if (cursor === undefined || cursor !== Number(id)) {
      if (direction > 0 && !event.repeat) open()
      return
    }
    const pane = scroller.current
    if (pane) {
      const before = pane.scrollTop
      pane.scrollBy({ top: direction * pane.clientHeight * 0.9, behavior: 'instant' })
      if (Math.abs(pane.scrollTop - before) >= 1) return
    } else if (client.getQueryState(['entry', cursor])?.status === 'pending') return
    // Holding Space stops at the end instead of racing through the queue.
    if (!event.repeat) step(direction, true)
  }
  function current() {
    const opened = cursor === Number(id) ? client.getQueryState<EntryDetail>(['entry', cursor]) : undefined
    if (opened?.error instanceof RequestError && opened.error.status === 404) return
    const entry = opened?.data?.entry ?? entries.find(item => item.id === cursor)
    return entry && reading.project(entry)
  }
  function toggle(flag: 'read' | 'starred') {
    // Opening an article marks it read once it has loaded, undoing this.
    const isOpening = cursor === Number(id) && client.getQueryState(['entry', cursor])?.status === 'pending'
    const entry = current()
    if (!entry || (flag === 'read' && isOpening)) return
    const next = !entry[flag]
    reading.mutate({ entry, patch: flag === 'read' ? { read: next } : { starred: next } })
    announce(flag === 'read' ? (next ? 'Marked read' : 'Marked unread') : next ? 'Starred' : 'Unstarred')
  }
  // Forget the selection right away, as a quick Back can return to its
  // address before the other list has rendered.
  function leave(to: string) {
    setMoved(undefined)
    go(to)
  }
  // Step through the sidebar as shown, leaving out feeds in collapsed folders.
  function stepList(direction: 1 | -1) {
    const links = [...document.querySelectorAll<HTMLAnchorElement>('nav a[href^="#"]')]
      .filter(link => route.test(link.hash))
    const at = links.findIndex(link => link.hasAttribute('aria-current'))
    const rest = direction > 0 ? links.slice(at + 1) : links.slice(0, Math.max(at, 0)).reverse()
    const link = rest.find(item => !item.closest('[aria-hidden="true"], [inert]'))
    if (!link) return
    link.focus()
    leave(link.hash)
  }
  function show(next: string) {
    leave('#' + scope + '/' + next)
    tabs.current[next]?.focus()
  }
  // Undefined until first opened, so that the dialog costs nothing before.
  const [isHelpOpen, setHelpOpen] = useState<boolean>()
  function openHelp() {
    setWaiting(undefined)
    setHelpOpen(true)
  }
  const [hasShortcuts, setHasShortcuts] = useShortcutSetting()
  useShortcuts({
    next: () => step(1, true), previous: () => step(-1, true),
    selectNext: () => step(1, false), selectPrevious: () => step(-1, false),
    open, pageDown: event => page(1, event), pageUp: event => page(-1, event),
    read: () => toggle('read'), star: () => toggle('starred'),
    original() {
      const entry = current()
      const original = entry && originalUrl(entry)
      if (original) window.open(original, '_blank', 'noopener,noreferrer')
    },
    markAll, refresh: refreshList,
    nextList: () => stepList(1), previousList: () => stepList(-1),
    unread: () => show('unread'), all: () => show('all'), starred: () => show('starred'),
    help: openHelp,
  }, hasShortcuts)

  const problems = [
    reading.error && { message: 'Couldn’t save the change.', dismiss: reading.dismiss },
    refreshing.error && { message: refreshing.error, dismiss: refreshing.dismiss },
  ].filter(problem => !!problem)
  const feedItem = (feed: Feed) => nav('feed-' + feed.id, name(feed), feed.unread)
  const status = pages.isError
    ? <EmptyState title="Couldn’t load entries" actions={
      <Button label="Retry" onClick={() => pages.isFetchNextPageError ? pages.fetchNextPage() : pages.refetch()} />
    } />
    : pages.isFetching ? <EmptyState isCompact title="Loading entries…" /> : null
  return <><AppShell contentPadding={0} mobileNav={false}
    banner={problems.length > 0 && <VStack gap={0}>
      {problems.map(({ message, dismiss }) => <HStack key={message} padding={2} vAlign="center" gap={3}>
        <strong role="alert">{message}</strong>
        <Button variant="ghost" label="Dismiss" onClick={dismiss} />
      </HStack>)}
    </VStack>}
    sideNav={<SideNav header={<Heading level={3}>food-for-thought</Heading>}
      footer={<VStack gap={2}>
        <Button variant="secondary" label="Keyboard shortcuts" onClick={openHelp} />
        <Button variant="secondary" label={'Appearance · ' + mode} onClick={cycle} />
      </VStack>}>
      {nav('library', 'All feeds', total(feeds))}
      {subscriptions.isPending || folders.isPending ? <Text>Loading feeds…</Text>
        : subscriptions.isError || folders.isError
          ? <Button label="Retry loading feeds" onClick={() => { void subscriptions.refetch(); void folders.refetch() }} />
          : <>
            {folders.data.map(folder => {
              const group = feeds.filter(feed => feed.folder_id === folder.id)
              return nav('folder-' + folder.id, folder.name, total(group), group.map(feedItem))
            })}
            {feeds.filter(feed => feed.folder_id === null).map(feedItem)}
            {!feeds.length && <Text>No subscriptions yet.</Text>}
          </>}
    </SideNav>}>
    <Layout height="fill" header={<LayoutHeader padding={0} hasDivider>
      <VStack gap={0}>
        <HStack gap={3} vAlign="center" hAlign="between" wrap="wrap" padding={4}>
          <Heading level={2} maxLines={1}>{title ?? 'Entries'}</Heading>
          <HStack gap={2}>
            <Button size="sm" variant="secondary" label="Refresh" isLoading={isRefreshing} onClick={refreshList} />
            <Button size="sm" variant="secondary" label="Mark all read" isDisabled={!canMarkAll} onClick={markAll} />
          </HStack>
        </HStack>
        <TabList value={filter} onChange={value => { location.hash = scope + '/' + value }}>
          <Tab value="unread" label="Unread" ref={tab => { tabs.current.unread = tab }} />
          <Tab value="all" label="All" ref={tab => { tabs.current.all = tab }} />
          <Tab value="starred" label="Starred" ref={tab => { tabs.current.starred = tab }} />
        </TabList>
      </VStack>
    </LayoutHeader>}
      content={entries.length
        ? <Rows key={url} positions={positions} status={status} entries={entries} names={names} url={url} selected={Number(id)}
          cursor={cursor} request={moved}
          onFocus={entry => { if (entry !== cursor) setMoved({ at: hash, id: entry, takesFocus: false }) }}
          more={pages.hasNextPage && !pages.isFetching && !pages.isError} load={loadMore} loads={loads} />
        : <LayoutContent padding={6}>{status ?? <EmptyState title={
          filter === 'unread' ? 'All caught up' : filter === 'starred' ? 'No starred entries' : 'No entries'
        } />}</LayoutContent>}
      end={<LayoutPanel width="58%" padding={0} hasDivider label="Reading pane">
        {id ? <Article key={id} id={Number(id)} reading={reading} scroller={scroller} />
          : <VStack padding={6}><EmptyState title="Select an entry" description="Choose an article from the list to read it here." /></VStack>}
      </LayoutPanel>} />
  </AppShell>
  {isHelpOpen !== undefined && <ShortcutHelp isOpen={isHelpOpen} onOpenChange={setHelpOpen}
    isEnabled={hasShortcuts} onEnabledChange={setHasShortcuts} />}
  </>
}
