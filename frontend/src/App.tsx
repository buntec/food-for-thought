// Adapted from Astryx table-inbox, copyright Meta Platforms, Inc. and affiliates.
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useVirtualizer, type VirtualItem } from '@tanstack/react-virtual'
import { AppShell } from '@astryxdesign/core/AppShell'
import { SideNav, SideNavItem } from '@astryxdesign/core/SideNav'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { HStack, Layout, LayoutContent, LayoutHeader, LayoutPanel, VStack } from '@astryxdesign/core/Layout'
import { Badge } from '@astryxdesign/core/Badge'
import { Button } from '@astryxdesign/core/Button'
import { Banner } from '@astryxdesign/core/Banner'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { Icon } from '@astryxdesign/core/Icon'
import { List, ListItem } from '@astryxdesign/core/List'
import { TabList, Tab } from '@astryxdesign/core/TabList'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { Entry, Feed, Folder } from './api.generated'
import { Article, date } from './Article'
import { FeedMenu, ManageDialogs, RefreshStatus, Trouble, Welcome, type Managing } from './ManageFeeds'
import { name, trouble, useRefresh } from './management'
import { api, useEntries, useReading } from './reading'

function subscribe(update: () => void) {
  window.addEventListener('hashchange', update)
  return () => window.removeEventListener('hashchange', update)
}

function total(feeds: Feed[]) {
  return feeds.reduce((sum, feed) => sum + feed.unread, 0)
}

type Positions = Map<string, { offset: number, measurements: VirtualItem[] }>

function Rows({ entries, names, selected, url, place, more, load, positions, status }: {
  positions: Positions, status: React.ReactNode,
  entries: Entry[], names: Map<number, string>, selected: number, url: string, place: string,
  more: boolean, load: () => void,
}) {
  const [saved] = useState(() => positions.get(place))
  const ref = useRef<HTMLDivElement>(null)
  const getItemKey = useCallback((index: number) => entries[index].id, [entries])
  // eslint-disable-next-line react-hooks/incompatible-library -- read the virtual range on each scroll render
  const rows = useVirtualizer({
    initialOffset: saved?.offset, initialMeasurementsCache: saved?.measurements,
    count: entries.length, getScrollElement: () => ref.current,
    getItemKey, estimateSize: () => 60, useAnimationFrameWithResizeObserver: true, overscan: 8,
  })
  useLayoutEffect(() => {
    return () => {
      positions.set(place, { offset: rows.scrollOffset ?? 0, measurements: rows.takeSnapshot() })
    }
  }, [positions, rows, place])
  const visible = rows.getVirtualItems()
  const last = visible.at(-1)
  const nearEnd = last && last.index >= entries.length - 5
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

export function App({ mode, cycle }: { mode: string, cycle: () => void }) {
  const [positions] = useState<Positions>(() => new Map())
  const hash = useSyncExternalStore(subscribe, () => location.hash)
  const [, scope = 'library', filter = 'unread', id] =
    /^#(library|feed-\d+|folder-\d+)\/(unread|all|starred)(?:\/(\d+))?$/.exec(hash) ?? []
  const problems = hash === '#problems'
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
  const client = useQueryClient()
  const refresh = useRefresh()
  const [managing, setManaging] = useState<Managing | null>(null)
  const [notice, setNotice] = useState<string>()
  const announce = useAnnounce()
  const refreshAll = useRef<HTMLButtonElement>(null)
  // Scroll positions belong to one snapshot of the lists.
  const [generation, setGeneration] = useState(0)
  const place = generation + url
  const feeds = reading.feeds(subscriptions.data ?? [])
  const names = new Map(feeds.map(feed => [feed.id, name(feed)]))
  const loaded = pages.data?.pages.flatMap(page => page.entries.map(reading.project)) ?? []
  const entries = filter === 'starred' ? loaded.filter(entry => entry.starred) : loaded
  // Removing the final visible star can leave only the next page.
  const { hasNextPage, isFetching, isError, fetchNextPage } = pages
  useEffect(() => {
    if (!entries.length && hasNextPage && !isFetching && !isError) void fetchNextPage()
  }, [entries.length, hasNextPage, isFetching, isError, fetchNextPage])
  const title = constraints.feed_id ? names.get(scopeId) : constraints.folder_id
    ? folders.data?.find(folder => folder.id === scopeId)?.name : 'All feeds'
  function nav(key: string, label: string, count: number, children?: React.ReactNode, feed?: Feed) {
    return <SideNavItem key={key} label={label} href={'#' + key + '/' + filter}
      isSelected={!problems && scope === key}
      endContent={<>
        {feed && trouble(feed) && <Icon icon="warning" color="warning" size="sm" label="Has a problem" />}
        <Badge label={count} />
      </>}
      actions={feed && <FeedMenu feed={feed} manage={setManaging} refresh={refresh.one}
        isBusy={refresh.isPending} isRefreshing={refresh.has(feed)} />}>{children}</SideNavItem>
  }
  const feedItem = (feed: Feed) => nav('feed-' + feed.id, name(feed), feed.unread, undefined, feed)
  const failing = feeds.filter(trouble)
  const current = feeds.find(feed => feed.id === constraints.feed_id)
  const isEmpty = !!subscriptions.data && !feeds.length
  function inform(message?: string) {
    setNotice(message)
    if (message) announce(message)
  }
  // The buttons disappear, so keep the keyboard focus beside them.
  function dismissRefresh() {
    refreshAll.current?.focus()
    refresh.dismiss()
  }
  function showNew() {
    const updated = refresh.updated.filter(id => feeds.some(feed => feed.id === id))
    dismissRefresh()
    setGeneration(generation + 1)
    void client.resetQueries({ queryKey: ['entries'] })
    // Stay if the current list has all the new articles.
    const inScope = updated.every(id => feeds.some(feed => feed.id === id
      && (!constraints.feed_id || feed.id === scopeId) && (!constraints.folder_id || feed.folder_id === scopeId)))
    if (problems || filter === 'starred' || !inScope) {
      location.assign('#' + (updated.length === 1 ? 'feed-' + updated[0] : 'library') + '/unread')
    }
  }
  const first = pages.data?.pages[0]
  const status = pages.isError
    ? <EmptyState title="Couldn’t load entries" actions={
      <Button label="Retry" onClick={() => pages.isFetchNextPageError ? pages.fetchNextPage() : pages.refetch()} />
    } />
    : pages.isFetching ? <EmptyState isCompact title="Loading entries…" /> : null
  return <AppShell contentPadding={0} mobileNav={false}
    banner={(reading.error || notice) && <>
      {reading.error && <HStack padding={2} vAlign="center" gap={3}>
        <strong role="alert">Couldn’t save the change.</strong>
        <Button variant="ghost" label="Dismiss" onClick={reading.dismiss} />
      </HStack>}
      {notice && <Banner key={notice} status="info" container="section" title={notice}
        isDismissable onDismiss={() => setNotice(undefined)} />}
    </>}
    sideNav={<SideNav header={<Heading level={3}>food-for-thought</Heading>}
      topContent={!isEmpty && <VStack gap={2}>
        <HStack gap={2} wrap="wrap">
          <Button size="sm" variant="primary" label="Add feed" onClick={() => setManaging({ action: 'add' })} />
          <Button size="sm" variant="secondary" label="Refresh all" ref={refreshAll} isDisabled={!subscriptions.data || refresh.isPending}
            onClick={() => refresh.all(feeds)} />
        </HStack>
        <RefreshStatus refresh={refresh} onShow={showNew} onDismiss={dismissRefresh} />
      </VStack>}
      footer={<Button variant="secondary" label={'Appearance · ' + mode} onClick={cycle} />}>
      {nav('library', 'All feeds', total(feeds))}
      {failing.length > 0 && <SideNavItem label="Feeds with problems" href="#problems" isSelected={problems}
        icon="warning" endContent={<Badge label={failing.length} />} />}
      {subscriptions.isPending || folders.isPending ? <Text>Loading feeds…</Text>
        : subscriptions.isError || folders.isError
          ? <Button label="Retry loading feeds" onClick={() => { void subscriptions.refetch(); void folders.refetch() }} />
          : <>
            {folders.data.map(folder => {
              const group = feeds.filter(feed => feed.folder_id === folder.id)
              return nav('folder-' + folder.id, folder.name, total(group), group.map(feedItem))
            })}
            {feeds.filter(feed => feed.folder_id === null).map(feedItem)}
          </>}
    </SideNav>}>
    <ManageDialogs managing={managing} folders={folders.data ?? []} onClose={() => setManaging(null)} onAdded={inform}
      onFixed={() => { if (!refresh.isPending && !refresh.updated.length) refresh.dismiss() }}
      onRemoved={feed => { if (constraints.feed_id === feed.id) location.hash = 'library/unread' }} />
    {isEmpty ? <Welcome folders={folders.data ?? []} onAdded={inform} />
      : problems ? <Layout height="fill"
        header={<LayoutHeader padding={4} hasDivider><Heading level={2}>Feeds with problems</Heading></LayoutHeader>}
        content={<LayoutContent padding={4} isScrollable>
          {failing.length ? <VStack gap={4}>
            {failing.map(feed => <Trouble key={feed.id} feed={feed} manage={setManaging} refresh={refresh} isNamed />)}
          </VStack> : <EmptyState title={subscriptions.data ? 'All feeds are working' : 'Loading feeds…'} />}
        </LayoutContent>} />
    : <Layout height="fill" header={<LayoutHeader padding={0} hasDivider>
      <VStack gap={0}>
        {current && <Trouble feed={current} manage={setManaging} refresh={refresh} />}
        <HStack gap={3} vAlign="center" hAlign="between" wrap="wrap" padding={4}>
          <Heading level={2} maxLines={1}>{title ?? 'Entries'}</Heading>
          <Button size="sm" variant="secondary" label="Mark all read"
            isDisabled={!first || reading.marking || !subscriptions.data || (!pages.hasNextPage && !entries.some(e => !e.read))}
            onClick={() => first && reading.mutate({ list: { ...constraints, snapshot: first.snapshot }, feeds, entries })} />
        </HStack>
        <TabList value={filter} onChange={value => { location.hash = scope + '/' + value }}>
          <Tab value="unread" label="Unread" />
          <Tab value="all" label="All" />
          <Tab value="starred" label="Starred" />
        </TabList>
      </VStack>
    </LayoutHeader>}
      content={entries.length
        ? <Rows key={place} place={place} positions={positions} status={status} entries={entries} names={names} url={url} selected={Number(id)}
          more={pages.hasNextPage && !pages.isFetching && !pages.isError} load={pages.fetchNextPage} />
        : <LayoutContent padding={6}>{status ?? <EmptyState title={
          filter === 'unread' ? 'All caught up' : filter === 'starred' ? 'No starred entries' : 'No entries'
        } />}</LayoutContent>}
      end={<LayoutPanel width="58%" padding={0} hasDivider label="Reading pane">
        {id ? <Article key={id} id={Number(id)} reading={reading} />
          : <VStack padding={6}><EmptyState title="Select an entry" description="Choose an article from the list to read it here." /></VStack>}
      </LayoutPanel>} />}
  </AppShell>
}
