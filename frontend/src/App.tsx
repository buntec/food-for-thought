// Adapted from Astryx table-inbox, copyright Meta Platforms, Inc. and affiliates.
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useQuery } from '@tanstack/react-query'
import { useVirtualizer, type VirtualItem } from '@tanstack/react-virtual'
import { AppShell } from '@astryxdesign/core/AppShell'
import { SideNav, SideNavItem } from '@astryxdesign/core/SideNav'
import { HStack, Layout, LayoutContent, LayoutHeader, LayoutPanel, VStack } from '@astryxdesign/core/Layout'
import { Spinner } from '@astryxdesign/core/Spinner'
import { StatusDot } from '@astryxdesign/core/StatusDot'
import { Badge } from '@astryxdesign/core/Badge'
import { Button } from '@astryxdesign/core/Button'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { List, ListItem } from '@astryxdesign/core/List'
import { TabList, Tab } from '@astryxdesign/core/TabList'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { Entry, Feed, Folder } from './api.generated'
import { Article, date } from './Article'
import { useLive } from './live'
import { api, queueKey, useArrivals, useEntries, useReading } from './reading'

function subscribe(update: () => void) {
  window.addEventListener('hashchange', update)
  return () => window.removeEventListener('hashchange', update)
}

function name(feed: Feed) {
  return feed.custom_title || feed.title || feed.url
}

function total(feeds: Feed[]) {
  return feeds.reduce((sum, feed) => sum + feed.unread, 0)
}

type Positions = Map<string, { offset: number, measurements: VirtualItem[] }>

function Rows({ entries, names, selected, url, more, load, positions, status, end, snapshot, shown }: {
  positions: Positions, status: React.ReactNode,
  entries: Entry[], names: Map<number, string>, selected: number, url: string,
  more: boolean, load: () => void,
  end: number, snapshot: number, shown: boolean,
}) {
  const [saved] = useState(() => positions.get(url))
  const ref = useRef<HTMLDivElement>(null)
  const getItemKey = useCallback((index: number) => entries[index].id, [entries])
  // eslint-disable-next-line react-hooks/incompatible-library -- read the virtual range on each scroll render
  const rows = useVirtualizer({
    initialOffset: saved?.offset, initialMeasurementsCache: saved?.measurements,
    count: entries.length, getScrollElement: () => ref.current,
    getItemKey, estimateSize: () => 60, useAnimationFrameWithResizeObserver: true, overscan: 8,
    // Keep the first visible row in place when rows above it come or go.
    // The negative threshold turns off following the end of the list.
    anchorTo: 'end', scrollEndThreshold: -1,
  })
  // A fresh queue starts at its newest entry if the reader asked for it or
  // was at the top already.
  const seen = useRef({ snapshot, top: !saved?.offset })
  useLayoutEffect(() => {
    const previous = seen.current
    const toTop = previous.snapshot !== snapshot && (shown || previous.top)
    if (toTop) rows.scrollToOffset(0)
    seen.current = { snapshot, top: toTop || !rows.scrollOffset }
  })
  useLayoutEffect(() => {
    return () => {
      positions.set(url, { offset: rows.scrollOffset ?? 0, measurements: rows.takeSnapshot() })
    }
  }, [positions, rows, url])
  const visible = rows.getVirtualItems()
  const last = visible.at(-1)
  // The next page goes before row `end`, normally after the last one. Rows that
  // follow it only move while they are still below the visible ones.
  const nearEnd = last && last.index >= end - 5 && (rows.range?.endIndex ?? 0) < end
  useEffect(() => {
    if (nearEnd && more) load()
  }, [nearEnd, more, load])

  return <LayoutContent ref={ref} padding={4} isScrollable>
    <section aria-label="Entries" style={{ height: rows.getTotalSize(), position: 'relative', overflowAnchor: 'none' }}>
      {visible.map(row => {
        const entry = entries[row.index]
        return <section key={entry.id} data-index={row.index} ref={rows.measureElement}
          style={{ position: 'absolute', insetInline: 0, top: row.start }}>
          <List>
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

export function App({ mode, cycle, onExpired }: { mode: string, cycle: () => void, onExpired: () => void }) {
  const [positions] = useState<Positions>(() => new Map())
  const hash = useSyncExternalStore(subscribe, () => location.hash)
  const [, scope = 'library', filter = 'unread', id] =
    /^#(library|feed-\d+|folder-\d+)\/(unread|all|starred)(?:\/(\d+))?$/.exec(hash) ?? []
  const url = '#' + scope + '/' + filter
  const scopeId = Number(scope.split('-')[1])
  const constraints = {
    ...(scope.startsWith('feed-') && { feed_id: scopeId }),
    ...(scope.startsWith('folder-') && { folder_id: scopeId }),
    ...(filter === 'starred' && { starred: true }),
  }
  const list = { ...constraints, ...(filter === 'unread' && { unread: true }) }
  const pages = useEntries(list)
  const first = pages.data?.pages[0]
  // Only this queue starts at the top. Others keep their position on Back,
  // even if they reach the same snapshot.
  const [shown, setShown] = useState<string>()
  const arrivals = useArrivals(list, first?.snapshot, setShown)
  const live = useLive(onExpired)
  const subscriptions = useQuery({ queryKey: ['feeds'], queryFn: ({ signal }) => api<Feed[]>('feeds', { signal }) })
  const folders = useQuery({ queryKey: ['folders'], queryFn: ({ signal }) => api<Folder[]>('folders', { signal }) })
  const reading = useReading()
  const feeds = reading.feeds(subscriptions.data ?? [])
  const names = new Map(feeds.map(feed => [feed.id, name(feed)]))
  // After a live update, pages can overlap rows that were already shown.
  const loaded = [...new Map(pages.data?.pages.flatMap(page => page.entries.map(entry => [entry.id, entry]))).values()]
    .sort((a, b) => b.id - a.id).map(reading.project)
  // Rows stay loaded when another tab unstars them or moves their feed.
  const folder = new Map(feeds.map(feed => [feed.id, feed.folder_id]))
  const entries = loaded.filter(entry => (filter !== 'starred' || entry.starred)
    && (!constraints.folder_id || !folder.has(entry.feed_id)
      || folder.get(entry.feed_id) === scopeId))
  // Removing the final visible star can leave only the next page.
  const { hasNextPage, isFetching, isError, fetchNextPage } = pages
  useEffect(() => {
    if (!entries.length && hasNextPage && !isFetching && !isError) void fetchNextPage()
  }, [entries.length, hasNextPage, isFetching, isError, fetchNextPage])
  const cursor = pages.data?.pages.at(-1)?.next_before ?? 0
  const gap = entries.findIndex(entry => entry.id < cursor)
  const title = constraints.feed_id ? names.get(scopeId) : constraints.folder_id
    ? folders.data?.find(folder => folder.id === scopeId)?.name : 'All feeds'
  function nav(key: string, label: string, count: number, children?: React.ReactNode, feed?: Feed) {
    return <SideNavItem key={key} label={label} href={'#' + key + '/' + filter}
      isSelected={scope === key} endContent={<HStack gap={1} vAlign="center">
        {feed && live.fetching.has(feed.id) && <Spinner size="sm" aria-label="Refreshing" />}
        {feed?.last_error && <StatusDot variant="error" label="Refresh failed" tooltip={feed.last_error} />}
        <Badge label={count} />
      </HStack>}>{children}</SideNavItem>
  }
  const feedItem = (feed: Feed) => nav('feed-' + feed.id, name(feed), feed.unread, undefined, feed)
  const status = pages.isError
    ? <EmptyState title="Couldn’t load entries" actions={
      <Button label="Retry" onClick={() => pages.isFetchNextPageError ? pages.fetchNextPage() : pages.refetch()} />
    } />
    : pages.isFetching || pages.isPending ? <EmptyState isCompact title="Loading entries…" /> : null
  return <AppShell contentPadding={0} mobileNav={false}
    banner={reading.error && <HStack padding={2} vAlign="center" gap={3}>
      <strong role="alert">Couldn’t save the change.</strong>
      <Button variant="ghost" label="Dismiss" onClick={reading.dismiss} />
    </HStack>}
    sideNav={<SideNav header={<Heading level={3}>food-for-thought</Heading>}
      footer={<VStack gap={2}>
        {live.connection !== 'open' && <Text color="secondary">
          {live.connection === 'lost' ? 'Reconnecting…' : 'Live updates stopped. Reload to try again.'}
        </Text>}
        <Button variant="secondary" label={'Appearance · ' + mode} onClick={cycle} />
      </VStack>}>
      {nav('library', 'All feeds', total(feeds))}
      {subscriptions.data && folders.data
        ? <>
          {folders.data.map(folder => {
            const group = feeds.filter(feed => feed.folder_id === folder.id)
            return nav('folder-' + folder.id, folder.name, total(group), group.map(feedItem))
          })}
          {feeds.filter(feed => feed.folder_id === null).map(feedItem)}
          {!feeds.length && <Text>No subscriptions yet.</Text>}
        </>
        : subscriptions.isError || folders.isError
          ? <Button label="Retry loading feeds" onClick={() => { void subscriptions.refetch(); void folders.refetch() }} />
          : <Text>Loading feeds…</Text>}
    </SideNav>}>
    <Layout height="fill" header={<LayoutHeader padding={0} hasDivider>
      <VStack gap={0}>
        <HStack gap={3} vAlign="center" hAlign="between" wrap="wrap" padding={4}>
          <Heading level={2} maxLines={1}>{title ?? 'Entries'}</Heading>
          <Button size="sm" variant="secondary" label="Mark all read"
            isDisabled={!first || reading.marking || !subscriptions.data || (!pages.hasNextPage && !entries.some(e => !e.read))}
            onClick={() => first && reading.mutate({ list: { ...constraints, snapshot: first.snapshot }, feeds, entries })} />
        </HStack>
        <HStack gap={2} vAlign="center">
          <TabList value={filter} onChange={value => { location.hash = scope + '/' + value }}>
            <Tab value="unread" label="Unread" />
            <Tab value="all" label="All" />
            <Tab value="starred" label="Starred" />
          </TabList>
          <HStack role="status">
            {arrivals.label && <Button size="sm" variant="secondary" label={arrivals.label}
              isLoading={arrivals.isLoading} onClick={arrivals.show} />}
          </HStack>
        </HStack>
      </VStack>
    </LayoutHeader>}
      content={entries.length && first
        ? <Rows key={url} positions={positions} status={status} entries={entries} names={names} url={url} selected={Number(id)}
          end={gap < 0 ? entries.length : gap} snapshot={first.snapshot} shown={queueKey(list, first.snapshot) === shown}
          more={pages.hasNextPage && !pages.isFetching && !pages.isError} load={pages.fetchNextPage} />
        : <LayoutContent padding={6}>{status ?? <EmptyState title={
          filter === 'unread' ? 'All caught up' : filter === 'starred' ? 'No starred entries' : 'No entries'
        } />}</LayoutContent>}
      end={<LayoutPanel width="58%" padding={0} hasDivider label="Reading pane">
        {id ? <Article key={id} id={Number(id)} reading={reading} />
          : <VStack padding={6}><EmptyState title="Select an entry" description="Choose an article from the list to read it here." /></VStack>}
      </LayoutPanel>} />
  </AppShell>
}
