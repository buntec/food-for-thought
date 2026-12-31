// Adapted from Astryx table-inbox, copyright Meta Platforms, Inc. and affiliates.
import { useCallback, useEffect, useEffectEvent, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { defaultRangeExtractor, useVirtualizer, type Range, type VirtualItem } from '@tanstack/react-virtual'
import { AppShell } from '@astryxdesign/core/AppShell'
import { SideNav, SideNavItem, type SideNavItemProps } from '@astryxdesign/core/SideNav'
import { MobileNavToggle } from '@astryxdesign/core/MobileNav'
import { Tooltip } from '@astryxdesign/core/Tooltip'
import { useAnnounce, useMediaQuery } from '@astryxdesign/core/hooks'
import { HStack, Layout, LayoutContent, LayoutHeader, LayoutPanel, StackItem, VStack } from '@astryxdesign/core/Layout'
import { TextInput } from '@astryxdesign/core/TextInput'
import { Spinner } from '@astryxdesign/core/Spinner'
import { Badge } from '@astryxdesign/core/Badge'
import { Button } from '@astryxdesign/core/Button'
import { Banner } from '@astryxdesign/core/Banner'
import { DropdownMenu } from '@astryxdesign/core/DropdownMenu'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { Icon } from '@astryxdesign/core/Icon'
import { IconButton } from '@astryxdesign/core/IconButton'
import { List, ListItem } from '@astryxdesign/core/List'
import { TabList, Tab } from '@astryxdesign/core/TabList'
import { Heading, Text } from '@astryxdesign/core/Text'
import { VisuallyHidden } from '@astryxdesign/core/VisuallyHidden'
import { ColumnHeadings, ColumnPicker, FieldValues, useColumns, useWideColumns, type Column, type Sorting } from './Columns'
import { Tags, type Editing } from './Tags'
import type { Entry, EntryDetail, Feed, Folder, Tag } from './api.generated'
import { Article, date, originalUrl } from './Article'
import {
  Add, AppearanceDark, AppearanceLight, AppearanceSystem, Article as ArticleIcon, Folder as FolderIcon,
  FolderPlus, Inbox, Keyboard, Phone, Refresh, Settings, SignOut, Star, StarFilled, Tag as TagIcon, Tags as TagsIcon, Transfer,
} from './icons'
import { SiteIcon } from './SiteIcon'
import { available, fieldParams, fieldSuffix, isFieldQuery, readCriteria, savedOrder, saveOrder, type Criteria } from './fields'
import { ActiveFields, FieldDialog } from './FieldControls'
import { syncLibrary, useLive } from './live'
import { FeedMenu, ManageDialogs, RefreshStatus, Trouble, Welcome, type Managing } from './ManageFeeds'
import { FolderMenu } from './ManageLibrary'
import { name, trouble, useRefresh } from './management'
import { closeArticle, go, isList, parse, replace, subscribe } from './navigation'
import { api, limited, queueKey, RequestError, saved, send, useArrivals, useEntries, useReading } from './reading'
import type { Mode } from './Reader'
import { noteSignOut } from './session'
import { ShortcutHelp } from './ShortcutHelp'
import { hint, useShortcuts, useShortcutSetting } from './shortcuts'

// What each region does as the width changes:
//   from 1024  sidebar | list | article
//   from 768   list | article, with the sidebar in a drawer (AppShell's "lg")
//   below      list or article, as on a phone held sideways
const narrow = '(width < 1024px)'
const onePane = '(width < 768px), (width < 1024px) and (height < 480px)'

const appearance = { system: AppearanceSystem, light: AppearanceLight, dark: AppearanceDark }

// Draw behind rounded corners and cutouts, but keep content clear of them.
// AppShell does so at the bottom and around banners, and the theme for the
// sidebar, which keeps the content clear of the left side where it shows.
// Layout's paddings are steps of the spacing scale, which has none for insets.
const besideSidebar = { paddingInlineEnd: 'env(safe-area-inset-right, 0px)' }
const fullWidth = { ...besideSidebar, paddingInlineStart: 'env(safe-area-inset-left, 0px)' }

/** Whether nothing in particular has the focus. Safari gives it to the region around a tapped link or button. */
function hasNoFocus() {
  return !document.activeElement || document.activeElement.matches('body, [role="main"]')
}

function total(feeds: Feed[]) {
  return feeds.reduce((sum, feed) => sum + feed.unread, 0)
}

type Shown = { queue: string }

type Positions = Map<string, { offset: number, measurements: VirtualItem[] }>

// The entry that shortcuts act on. It is the open one unless the user has
// moved to another row since, so it only holds for the address it was set at.
type Cursor = { at: string, id: number, takesFocus: boolean }

// A step that has to wait for more of the list before its target is known.
type Waiting = { at: string, from: number | undefined, direction: 1 | -1, opens: boolean }

function Rows({ entries, columns, sorting, names, selected, cursor, request, onFocus, icons, url, place, more, load, loads, positions, status, end, snapshot, shown, isComplete }: {
  cursor: number | undefined, request: Cursor | undefined, onFocus: (id: number) => void,
  columns: Column[], sorting?: Sorting, positions: Positions, status: React.ReactNode,
  entries: Entry[], names: Map<number, string>, icons: Map<number, string | null>, selected: number, url: string, place: string,
  more: boolean, load: () => void, loads: number,
  end: number, snapshot: number, shown?: Shown, isComplete: boolean,
}) {
  const [saved] = useState(() => positions.get(place))
  const ref = useRef<HTMLDivElement>(null)
  const section = useRef<HTMLElement>(null)
  // Sticky headings and normal insets can hide the entire focused headline
  // below the controls at high zoom, even when columns fit horizontally.
  const short = useMediaQuery('(height < 21rem)')
  const wide = useWideColumns(section, columns) && !short
  const inset = short ? 1 : 4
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
    // Keep the first visible row in place when rows above it come or go.
    // The negative threshold turns off following the end of the list.
    anchorTo: 'end', scrollEndThreshold: -1,
  })
  // An explicit refresh also starts at the top when only rank changed
  // and the new queue has the same arrival snapshot.
  const seen = useRef({ snapshot, shown, top: !saved?.offset })
  useLayoutEffect(() => {
    const previous = seen.current
    const toTop = (!!shown && previous.shown !== shown) || (previous.snapshot !== snapshot && previous.top)
    if (toTop) rows.scrollToOffset(0)
    seen.current = { snapshot, shown, top: toTop || !rows.scrollOffset }
  })
  useLayoutEffect(() => {
    return () => {
      positions.set(place, { offset: rows.scrollOffset ?? 0, measurements: rows.takeSnapshot() })
    }
  }, [positions, rows, place])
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
  // The next page goes before row `end`, normally after the last one. Rows that
  // follow it only move while they are still below the visible ones.
  const nearEnd = last && last.index >= end - 5 && (rows.range?.endIndex ?? 0) < end
  useEffect(() => {
    if (nearEnd && more) load()
  }, [nearEnd, more, load, loads])

  // Reserve space on the scroller so native Tab navigation to links and
  // shortcut navigation to rows both clear the sticky headings.
  // Astryx has no virtual list, and no props for scroll margins or positions.
  return <LayoutContent ref={ref} padding={inset} isScrollable style={{ scrollPaddingBlockStart: wide ? '4rem' : undefined }}>
    <section ref={section} aria-label="Entries">
      {wide && <ColumnHeadings columns={columns} sorting={sorting} inset={inset} />}
      <List style={{ height: rows.getTotalSize(), position: 'relative', overflow: 'visible', overflowAnchor: 'none' }}>
        {visible.map(row => {
          const entry = entries[row.index]
          const source = names.get(entry.feed_id)
          const headline = <Text weight={entry.read ? 'normal' : 'bold'} maxLines={2} wordBreak="break-word">
            {/* Icon has no prop to sit within a line of text. */}
            {entry.starred && <><Icon icon={StarFilled} size="xsm" label="Starred" style={{ display: 'inline' }} />{' '}</>}{entry.title || 'Untitled'}
          </Text>
          const description = <>
            <Text type="supporting" color="secondary" maxLines={1}>
              {entry.read ? 'Read' : 'Unread'} · {source && <><SiteIcon icon={icons.get(entry.feed_id)} isInline /> {source} · </>}{date(entry)}
            </Text>
            {entry.excerpt && <Text maxLines={3} wordBreak="break-word">
              {entry.excerpt.map((part, i) => i % 2 ? <mark key={i}>{part}</mark> : part)}
            </Text>}
          </>
          const values = columns.length > 0 && <FieldValues columns={columns} entry={entry} wide={wide} />
          return <ListItem key={entry.id} data-index={row.index} ref={rows.measureElement}
            // Only some rows are in the page. The total is unknown until all are loaded.
            aria-posinset={row.index + 1} aria-setsize={isComplete ? entries.length : -1}
            onFocus={event => {
              // At high zoom a row can fill more than the whole pane. Show
              // its headline first even when moving up from the next row.
              const item = event.currentTarget
              if (event.target.matches(':focus-visible') && ref.current && item.offsetHeight > ref.current.clientHeight) {
                item.scrollIntoView({ block: 'start' })
              }
              onFocus(entry.id)
            }}
            style={{ position: 'absolute', insetInline: 0, top: row.start,
              scrollMarginBlock: wide ? '0 var(--spacing-4)' : `var(--spacing-${inset})`,
              // The next row may not cut off the focus ring.
              zIndex: entry.id === cursor ? 1 : undefined }}
            href={url + '/' + entry.id} isSelected={selected === entry.id}
            label={wide ? <HStack as="span" gap={2} vAlign="center">
              <StackItem as="span" size="fill">{headline}{description}</StackItem>
              {values}
            </HStack> : headline}
            description={wide ? undefined : <>{description}{values}</>} />
        })}
      </List>
    </section>
    {status}
  </LayoutContent>
}

function SearchBar({ query, submit, children }: { children: React.ReactNode, query: string, submit: (value: string) => void }) {
  const [value, setValue] = useState(query)
  return <form role="search" onSubmit={event => {
    event.preventDefault()
    submit(value.trim())
  }}>
    <HStack gap={2} padding={2} vAlign="center">
      <StackItem size="fill">
        <TextInput type="search" label="Search entries" isLabelHidden placeholder="Search entries"
          value={value} onChange={setValue} size="sm" />
      </StackItem>
      <IconButton type="submit" label="Search" tooltip="Search" size="sm" variant="secondary" icon={<Icon icon="search" />} />
      {query && <IconButton label="Clear" tooltip="Clear" size="sm" variant="secondary" icon={<Icon icon="close" />} onClick={() => submit('')} />}
      {children}
    </HStack>
  </form>
}

/** A folder with its feeds. Astryx's button to collapse it takes no tooltip, so this adds one. */
function FolderItem({ children, ...props }: Omit<SideNavItemProps, 'collapsible' | 'ref'>) {
  const [isCollapsed, setCollapsed] = useState(false)
  const toggle = useRef<HTMLElement>(null)
  return <>
    <SideNavItem {...props} collapsible={{ isCollapsed, onCollapsedChange: setCollapsed }}
      // The link's only sibling that says whether it's expanded. The menu also does, but in an element of its own.
      ref={link => { toggle.current = link?.parentElement?.querySelector<HTMLElement>(':scope > [aria-expanded]') ?? null }}>
      {children}
    </SideNavItem>
    <Tooltip anchorRef={toggle} content={(isCollapsed ? 'Expand ' : 'Collapse ') + props.label} />
  </>
}

export function App({ mode, cycle, hasPassword, onExpired }: {
  mode: Mode, cycle: () => void, hasPassword: boolean, onExpired: () => void,
}) {
  const [positions] = useState<Positions>(() => new Map())
  const hash = useSyncExternalStore(subscribe, () => location.hash)
  const { scope, filter, id, url, suffix, tabSuffix, fields, q, byDate } = parse(hash)
  const searchUrl = (value: string, date: boolean) => !value && !q ? url : '#' + scope + '/' + filter
    + (value ? '/' + (date ? 'date' : 'best') + '/' + encodeURIComponent(value) : '')
  const isNarrow = useMediaQuery(narrow)
  const isAlone = useMediaQuery(onePane)
  const problems = hash === '#problems'
  const scopeId = Number(scope.split('-')[1])
  const feed = scope.startsWith('feed-') ? scopeId : undefined
  const constraints = {
    ...(scope.startsWith('tag-') && { tag_id: scopeId }),
    ...(feed !== undefined && { feed_id: feed }),
    ...(scope.startsWith('folder-') && { folder_id: scopeId }),
    ...(filter === 'starred' && { starred: true }),
  }
  const criteria = useMemo(() => fields !== undefined && feed === undefined ? null
    : readCriteria(fields, feed && !q ? savedOrder(feed) : null), [fields, feed, q])
  const base = { ...constraints, ...(q && { q, date: byDate }), ...(filter === 'unread' && { unread: true }) }
  const list = { ...base, ...(criteria && fieldParams(criteria)) }
  const fieldQuery = isFieldQuery(list)
  const ranked = !!q || fieldQuery
  const pages = useEntries(list, !!criteria)
  const first = pages.data?.pages[0]
  const cached = fieldQuery && !!first && !pages.isFetchedAfterMount
  const invalid = !criteria || !!pages.data?.pages.some(page => page.invalid || !available(criteria, page.field_definitions))
  const columns = useColumns(feed, pages.data?.pages.at(-1)?.field_definitions)
  // Pin even the default order in history before it can change in this tab
  // or another. A bare feed link always opens the latest preference.
  useLayoutEffect(() => {
    if (fields === undefined && !q && criteria && !invalid && !cached && columns.available.length && hash === location.hash) {
      replace(url + fieldSuffix(criteria) + (id ? '/' + id : ''))
    }
  }, [fields, q, criteria, invalid, cached, columns.available.length, hash, url, id])
  // Mount on first use, then let each dialog restore focus on close (null).
  const [filteringAt, chooseFields] = useState<string | null>()
  const filtering = filteringAt === hash && !!columns.available.length && !invalid
  if (filteringAt && !filtering) chooseFields(undefined)
  const [choosingAt, chooseColumns] = useState<string | null>()
  const choosing = choosingAt === hash && columns.available.length > 0
  if (choosingAt && !choosing) chooseColumns(undefined)
  // Only this queue starts at the top. Others keep their position on Back,
  // even if they reach the same snapshot.
  const [shown, setShown] = useState<Shown>()
  const arrivals = useArrivals(list, invalid ? undefined : first?.snapshot, !!first?.changed, queue => setShown({ queue }))
  const live = useLive(onExpired)
  const [editing, edit] = useState<Editing>()
  const tags = useQuery({ queryKey: ['tags'], queryFn: ({ signal }) => api<Tag[]>('tags', { signal }) })
  const subscriptions = useQuery({ queryKey: ['feeds'], queryFn: ({ signal }) => api<Feed[]>('feeds', { signal }) })
  const folders = useQuery({ queryKey: ['folders'], queryFn: ({ signal }) => api<Folder[]>('folders', { signal }) })
  const client = useQueryClient()
  const reading = useReading(() => syncLibrary(client, ['lists', 'article']))
  useEffect(() => {
    if (cached) syncLibrary(client, ['lists'])
  }, [cached, client, url])
  const refresh = useRefresh()
  // The drawer closes when the address changes, as with the browser's Back.
  const [navAt, setNavAt] = useState<string>()
  const [managing, setManaging] = useState<Managing | null>(null)
  const [notice, setNotice] = useState<string>()
  const announce = useAnnounce()
  const signOut = useMutation({
    async mutationFn() {
      // Changes are saved one by one. The rest would be refused afterwards.
      await saved(client)
      await send('POST', 'logout', undefined, limited())
    },
    onSuccess() {
      noteSignOut()
      announce('Signed out')
      onExpired()
    },
  })
  const refreshAll = useRef<HTMLButtonElement>(null)
  const closeNav = useRef<HTMLButtonElement>(null)
  // Scroll positions belong to one snapshot of the lists.
  const [generation, setGeneration] = useState(0)
  const place = generation + url
  const feeds = reading.feeds(subscriptions.data ?? [])
  const names = new Map(feeds.map(feed => [feed.id, name(feed)]))
  const icons = new Map(feeds.map(feed => [feed.id, feed.icon]))
  // After a live update, pages can overlap rows that were already shown.
  const loaded = [...new Map(pages.data?.pages.flatMap(page => page.entries.map(entry => [entry.id, entry]))).values()]
    .map(reading.project)
  if (!ranked) loaded.sort((a, b) => b.id - a.id)
  // Rows stay loaded when another tab unstars them or moves their feed.
  const folder = new Map(feeds.map(feed => [feed.id, feed.folder_id]))
  const entries = invalid ? [] : loaded.filter(entry => (filter !== 'starred' || entry.starred)
    && (!constraints.tag_id || entry.tag_ids.includes(scopeId))
    && (!constraints.folder_id || !folder.has(entry.feed_id)
      || folder.get(entry.feed_id) === scopeId))
  // A save can cancel a page load before it ever renders as fetching. Count
  // settled loads, so that whoever still needs the page asks again.
  const { hasNextPage, isFetching, isError, fetchNextPage } = pages
  const [loads, setLoads] = useState(0)
  const loadMore = useCallback(() => {
    void fetchNextPage({ cancelRefetch: false }).then(() => setLoads(count => count + 1))
  }, [fetchNextPage])
  // Removing the final visible star can leave only the next page.
  useEffect(() => {
    if (!invalid && !entries.length && hasNextPage && !isFetching && !isError) loadMore()
  }, [invalid, entries.length, hasNextPage, isFetching, isError, loadMore, loads])
  // Entries older than this are still to be loaded, also between shown rows.
  const loadedTo = pages.data?.pages.at(-1)?.next_before ?? 0
  const gap = ranked ? -1 : entries.findIndex(entry => entry.id < loadedTo)
  const title = constraints.tag_id ? tags.data?.find(t => t.id === scopeId)?.name : constraints.feed_id ? names.get(scopeId) : constraints.folder_id
    ? folders.data?.find(folder => folder.id === scopeId)?.name : 'All feeds'
  function nav(key: string, label: string, count: number, children?: React.ReactNode, feed?: Feed, folder?: Folder) {
    const Item = folder ? FolderItem : SideNavItem
    return <Item key={key} label={label} icon={folder ? FolderIcon : feed ? <SiteIcon icon={feed.icon} /> : Inbox} href={'#' + key + '/' + filter + suffix}
      isSelected={!problems && scope === key}
      endContent={<HStack gap={1} vAlign="center">
        {feed && live.fetching.has(feed.id) && !refresh.has(feed) && <Spinner size="sm" aria-label="Refreshing" />}
        {feed && trouble(feed) && <Icon icon="warning" color="warning" size="sm" label="Has a problem" />}
        <Badge label={<>{count}<VisuallyHidden> unread</VisuallyHidden></>} />
      </HStack>}
      actions={feed && <FeedMenu feed={feed} manage={setManaging} refresh={refresh.one}
        isBusy={refresh.isPending} isRefreshing={refresh.has(feed)} />
        || folder && <FolderMenu folder={folder} manage={setManaging} />}>{children}</Item>
  }
  const lists = ['library', ...(folders.data ?? []).flatMap(folder => ['folder-' + folder.id,
    ...feeds.filter(feed => feed.folder_id === folder.id).map(feed => 'feed-' + feed.id)]),
  ...feeds.filter(feed => feed.folder_id === null).map(feed => 'feed-' + feed.id),
  ...(tags.data ?? []).map(tag => 'tag-' + tag.id)]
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
  // Live arrivals in this list have their own notice beside the tabs. Offer
  // another list only if this one doesn't have all the new articles.
  const updated = feeds.filter(feed => refresh.updated.includes(feed.id))
  const isElsewhere = updated.length > 0 && (problems || !!q || !!list.predicates || filter === 'starred' || !!constraints.tag_id || !updated.every(feed =>
    (!constraints.feed_id || feed.id === scopeId) && (!constraints.folder_id || feed.folder_id === scopeId)))
  function showUpdated() {
    setMoved(undefined)
    setWaiting(undefined)
    dismissRefresh()
    setNavAt(undefined)
    setGeneration(generation + 1)
    void client.resetQueries({ queryKey: ['entries'] })
    location.assign('#' + (updated.length === 1 ? 'feed-' + updated[0].id : 'library') + '/unread')
  }
  function showArrivals() {
    setMoved(undefined)
    setWaiting(undefined)
    arrivals.show()
    if (updated.length && !isElsewhere) refresh.dismiss()
    // The button disappears. A tab leaves Space free for reading.
    focusTab()
  }
  // The article covers the list. Shortcuts must then only act on the article.
  const isCovered = isAlone && !!id && !problems && !isEmpty
  const [moved, setMoved] = useState<Cursor>()
  const isSelected = moved?.at === hash && (!isCovered || moved.id === Number(id))
  const cursor = isSelected ? moved.id : id ? Number(id) : undefined
  // Forget it on leaving, or Back would silently bring an old selection back.
  if (moved && !isSelected) setMoved(undefined)
  const [waiting, setWaiting] = useState<Waiting>()
  if (waiting && (waiting.at !== hash || waiting.from !== cursor)) setWaiting(undefined)
  // The last step that failed, as its page of the list didn't load.
  const [failed, setFailed] = useState<Waiting>()
  if (failed && failed.at !== hash) setFailed(undefined)
  const scroller = useRef<HTMLDivElement>(null)
  const pane = useRef<HTMLDivElement>(null)
  const tabs = useRef<Record<string, HTMLButtonElement | null>>({})
  // A page without tabs, such as the one with failing feeds.
  const plainPage = useRef<HTMLDivElement>(null)
  // Without tabs, continue in the article or at the page's first control.
  function focusTab(tab = filter) {
    const target = tabs.current[tab] ?? scroller.current ?? pane.current
      ?? plainPage.current?.querySelector<HTMLElement>('button, input')
    target?.focus({ preventScroll: true })
  }
  const listed = problems ? failing
    : feeds.filter(feed => !constraints.folder_id || feed.folder_id === scopeId)
  function refreshList() {
    if (current) refresh.one(current)
    else if (listed.length) refresh.all(listed)
  }
  const canMarkAll = !invalid && !q && first && !reading.marking && subscriptions.data
    && (pages.hasNextPage || entries.some(entry => !entry.read))
  const markAll = () => {
    if (!canMarkAll) return
    const predicates = criteria.predicates
    reading.mutate({ list: { ...constraints, snapshot: first.snapshot, ...(predicates.length && { predicates }) }, feeds, entries })
    announce(predicates.length ? 'Marking matching entries read' : 'Marked all read')
  }

  function select(entry: number, opens: boolean) {
    const at = opens ? url + '/' + entry : hash
    setMoved({ at, id: entry, takesFocus: true })
    if (!opens) return
    // With one pane, Back returns to the list and not through every article.
    if (isAlone && id) replace(at)
    else go(at)
  }
  // A live update can remove the open result when an article is deleted.
  // Continue from its previous position in the ranked list.
  const resultIndex = ranked ? entries.findIndex(entry => entry.id === cursor) : -1
  const [lastResult, setLastResult] = useState<{ url: string, cursor?: number, index: number }>()
  if (resultIndex >= 0 && (lastResult?.url !== url || lastResult.cursor !== cursor || lastResult.index !== resultIndex)) {
    setLastResult({ url, cursor, index: resultIndex })
  }
  const gapIndex = lastResult?.url === url && lastResult.cursor === cursor ? lastResult.index : 0
  // Ordinary lists run from the newest ID down. Comparing IDs also works when the
  // current entry isn't in the list, such as one opened from a link.
  function neighbor(direction: 1 | -1) {
    if (invalid) return
    if (!first) return 'unknown'
    if (ranked) {
      const target = entries[resultIndex >= 0 ? resultIndex + direction : gapIndex + (direction > 0 ? 0 : -1)]
      return !target && direction > 0 && hasNextPage ? 'unknown' : target
    }
    const target = cursor === undefined ? (direction > 0 ? entries[0] : undefined)
      : direction > 0 ? entries.find(entry => entry.id < cursor) : entries.findLast(entry => entry.id > cursor)
    const isKnown = direction > 0 ? target !== undefined && target.id >= loadedTo
      : cursor === undefined || cursor >= loadedTo - 1
    return !isKnown && hasNextPage ? 'unknown' : target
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
    else if (isError) {
      setWaiting(undefined)
      if (!isCovered) return
      // The list would show and announce this itself.
      setFailed(waiting)
      announce('Couldn’t load more entries', 'assertive')
    } else if (hasNextPage) loadMore()
  })
  // eslint-disable-next-line react-hooks/set-state-in-effect -- continues once the query has loaded a page
  useEffect(() => resume(), [waiting, pages.data, isFetching, isError, loads])

  // When the current row leaves the list, such as after unstarring it, its
  // focus goes too. An open article stays current. Otherwise move on.
  const isListed = entries.some(entry => entry.id === cursor)
  const before = useRef({ url, cursor, isListed })
  const leaveRow = useEffectEvent(() => {
    const previous = before.current
    before.current = { url, cursor, isListed }
    if (isListed || !previous.isListed || previous.url !== url || previous.cursor !== cursor || cursor === undefined) return
    const lostFocus = hasNoFocus()
    const tab = tabs.current[filter]
    if (cursor === Number(id)) {
      if (lostFocus) (scroller.current ?? tab)?.focus()
      return
    }
    const next = ranked ? entries[gapIndex] ?? entries.at(-1) : entries.find(entry => entry.id < cursor) ?? entries.findLast(entry => entry.id > cursor)
    setMoved(next && { at: hash, id: next.id, takesFocus: lostFocus })
    if (!next && lostFocus) tab?.focus()
  })
  useLayoutEffect(() => leaveRow(), [url, cursor, isListed])
  // Opening or closing an article, or resizing, can remove the focused element. Continue in
  // the article, or at its row in the list.
  const settled = useRef({ url, id, isAlone })
  const keepFocus = useEffectEvent(() => {
    const previous = settled.current
    settled.current = { url, id, isAlone }
    const isSame = previous.url === url && previous.id === id
    if (isSame && previous.isAlone === isAlone) return
    if (!hasNoFocus()) return
    if (id) {
      // Resizing removes the list, or the buttons that stood in for it.
      if (isSame) (scroller.current ?? pane.current)?.focus({ preventScroll: true })
      else if (isAlone) pane.current?.focus()
    } else if (previous.id && previous.url === url) {
      const last = Number(previous.id)
      if (entries.some(entry => entry.id === last)) setMoved({ at: hash, id: last, takesFocus: true })
      else focusTab()
    }
  })
  useLayoutEffect(() => keepFocus(), [url, id, isAlone])
  // A dialog returns the focus to what opened it, which can disappear with a feed or the last tag.
  const leaveDialog = useEffectEvent(() => {
    if (!hasNoFocus()) return
    if (navAt === hash) refreshAll.current?.focus()
    else focusTab()
  })
  const isManaging = !!managing || !!editing || choosing || filtering
  const wasManaging = useRef(false)
  const wasInvalid = useRef(false)
  const columnsFocused = useRef(false)
  useEffect(() => {
    // A catalog edit can remove the focused sort, filter or reset button
    // even when other columns survive.
    if (invalid !== wasInvalid.current || (wasManaging.current && !isManaging)
      || (!columns.available.length && columnsFocused.current)) leaveDialog()
    wasInvalid.current = invalid
    if (!columns.available.length) columnsFocused.current = false
    wasManaging.current = isManaging
  }, [invalid, isManaging, columns.available.length])
  // Removing the current feed closes its dialog and the drawer together. If the drawer is gone first,
  // the dialog still returns the focus to a button in it, where it would be lost.
  const leaveClosed = useEffectEvent(() => {
    if (document.activeElement?.closest('dialog:not([open])')) focusTab()
  })
  useEffect(() => {
    // Astryx may try several elements in a row. Wait for the last one.
    const check = () => queueMicrotask(() => leaveClosed())
    document.addEventListener('focusin', check)
    return () => document.removeEventListener('focusin', check)
  }, [])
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
  function currentEntry() {
    const opened = cursor === Number(id) ? client.getQueryState<EntryDetail>(['entry', cursor]) : undefined
    if (opened?.error instanceof RequestError && opened.error.status === 404) return
    const entry = opened?.data?.entry ?? entries.find(item => item.id === cursor)
    return entry && reading.project(entry)
  }
  function toggle(flag: 'read' | 'starred') {
    // Opening an article marks it read once it has loaded, undoing this.
    const isOpening = cursor === Number(id) && client.getQueryState(['entry', cursor])?.status === 'pending'
    const entry = currentEntry()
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
      .filter(link => isList(link.hash))
    if (!links.length) {
      // The drawer's content loads when it first opens. Until then all folders are expanded.
      // Without the folders, their feeds would be skipped.
      if (!subscriptions.data || !folders.data) return
      const at = lists.indexOf(scope)
      const next = lists[problems ? 0 : at + direction]
      if (next) leave('#' + next + '/' + filter + suffix)
      return
    }
    const at = links.findIndex(link => link.hasAttribute('aria-current'))
    const rest = direction > 0 ? links.slice(at + 1) : links.slice(0, Math.max(at, 0)).reverse()
    const link = rest.find(item => !item.closest('[aria-hidden="true"], [inert]'))
    if (!link) return
    link.focus()
    leave(link.hash)
  }
  function changeFields(next: Criteria) {
    const target = '#' + scope + '/' + filter + (feed ? fieldSuffix(next) : '')
    if (feed && (invalid || next.sort !== criteria?.sort)) {
      saveOrder(feed, next.sort)
      const label = columns.available.find(column => column.key === next.sort?.key)?.label
      announce(next.sort ? `Sorted by ${label}, ${next.sort.descending ? 'descending' : 'ascending'}` : 'Arrival order')
    } else announce(next.predicates.length === 1 ? '1 filter applied' : `${next.predicates.length} filters applied`)
    chooseFields(undefined)
    focusTab()
    // An explicit criteria change starts over. Back to an earlier view
    // instead restores that view's pages, cutoff and scroll offset.
    const queryKey = ['entries', { ...base, ...fieldParams(next) }]
    client.removeQueries({ queryKey, exact: true, type: 'inactive' })
    positions.delete(generation + target)
    leave(target)
  }
  function show(next: string) {
    leave('#' + scope + '/' + next + tabSuffix)
    focusTab(next)
  }
  // Undefined until first opened, so that the dialog costs nothing before.
  const [isHelpOpen, setHelpOpen] = useState<boolean>()
  function openHelp() {
    setWaiting(undefined)
    setHelpOpen(true)
  }
  const [hasShortcuts, setHasShortcuts] = useShortcutSetting()
  const hasArrivals = !invalid && !problems && !isEmpty && !!arrivals.label && !arrivals.isLoading
  useShortcuts({
    // Without a visible list these would act on entries the user can't see.
    ...(!problems && !isEmpty && {
      ...(!isCovered && { search: () => document.querySelector<HTMLInputElement>('form[role="search"] input')?.select() }),
      next: () => step(1, true), previous: () => step(-1, true),
      // Selecting only makes sense while the list can be seen.
      ...(!isCovered && { selectNext: () => step(1, false), selectPrevious: () => step(-1, false) }),
      open, pageDown: event => page(1, event), pageUp: event => page(-1, event),
      tags() {
        const entry = currentEntry()
        if (entry) edit({ entry })
      },
      read: () => toggle('read'), star: () => toggle('starred'),
      original() {
        const entry = currentEntry()
        const original = entry && originalUrl(entry)
        if (original) window.open(original, '_blank', 'noopener,noreferrer')
      },
      // While an article covers the list, nobody could see what this does to it.
      ...(!isCovered && { markAll }),
    }),
    ...(!isEmpty && {
      unread: () => show('unread'), all: () => show('all'), starred: () => show('starred'),
    }),
    ...(((hasArrivals && !isCovered) || isElsewhere) && {
      showNew() {
        if (hasArrivals && !isCovered) showArrivals()
        else {
          showUpdated()
          focusTab('unread')
        }
      },
    }),
    refresh: refreshList,
    nextList: () => stepList(1), previousList: () => stepList(-1),
    help: openHelp,
  }, hasShortcuts)

  const pageTitle = isEmpty ? 'Welcome' : problems ? 'Feeds with problems' : title ?? 'Entries'
  useEffect(() => {
    // An open article sets its own title.
    if (!id) document.title = pageTitle + ' · Food for Thought'
  }, [pageTitle, id])

  const status = invalid
    ? <EmptyState headingLevel={2} role="alert" title="Sort or filters unavailable"
      description="A field may have changed or the saved view is invalid. Reset to arrival order without filters to continue."
      actions={<Button label="Reset sort and filters" onClick={() => changeFields({ predicates: [] })} />} />
    : pages.isError
    ? <EmptyState headingLevel={2} role="alert" title="Couldn’t load entries" icon={<Icon icon="warning" size="lg" />} actions={
      <Button label="Retry" icon={<Icon icon={Refresh} />} onClick={() => pages.isFetchNextPageError ? pages.fetchNextPage() : pages.refetch()} />
    } />
    : pages.isFetching || pages.isPending ? <EmptyState headingLevel={2} isCompact title="Loading entries…" /> : null
  const safeArea = isNarrow ? fullWidth : besideSidebar
  const hasBanner = !!(reading.error || notice)
  const problem = current && trouble(current)
  // Its type leaves out the tooltip, but it passes it on to its Button.
  const navToggle = <MobileNavToggle label="Open feeds" {...{ tooltip: 'Open feeds' }} />
  // Beside a long heading or the search field, buttons would shrink on small screens. They have no prop against it.
  const keepWidth = { flexShrink: 0 }
  const isRefreshing = listed.length > 0 && listed.every(refresh.has)
  const refreshButton = <Button size="sm" variant="secondary" label="Refresh" isIconOnly={isAlone}
    tooltip={isAlone ? hint('Refresh', 'refresh', hasShortcuts) : undefined}
    icon={<Icon icon={Refresh} />} style={keepWidth} onClick={refreshList}
    isLoading={isRefreshing} isDisabled={!listed.length || (refresh.isPending && !isRefreshing)} />
  // On smaller screens its usual place is in the drawer.
  const tellResult = useEffectEvent((summary: string) => {
    if (isNarrow && navAt !== hash) announce(summary)
  })
  useEffect(() => {
    if (refresh.summary) tellResult(refresh.summary)
  }, [refresh.summary])
  return <><AppShell contentPadding={0}
    // It adds the inset only above a banner, and has no prop to do so without one.
    style={{ paddingBlockStart: hasBanner ? undefined : 'env(safe-area-inset-top, 0px)' }}
    mobileNav={{ breakpoint: 'lg', hasToggle: false, isOpen: navAt === hash,
      onOpenChange: isOpen => setNavAt(isOpen ? hash : undefined) }}
    banner={hasBanner && <>
      {/* With isDismissable, the focus could return to where it was before instead of moving to the tab. */}
      {reading.error && <Banner role="alert" status="error" container="section" title="Couldn’t save the change."
        endContent={<Button size="sm" variant="ghost" label="Dismiss" onClick={() => {
          focusTab()
          reading.dismiss()
        }} />} />}
      {notice && <Banner key={notice} status="info" container="section" title={notice}
        isDismissable onDismiss={() => {
          focusTab()
          setNotice(undefined)
        }} />}
    </>}
    sideNav={<SideNav
      topContent={!isEmpty && <VStack gap={2}>
        <HStack gap={2} wrap="wrap">
          <Button size="sm" variant="primary" label="Add feed" icon={<Icon icon={Add} />} onClick={() => setManaging({ action: 'add' })} />
          <Button size="sm" variant="secondary" label="Refresh all" icon={<Icon icon={Refresh} />} ref={refreshAll} isDisabled={!subscriptions.data || refresh.isPending}
            onClick={() => refresh.all(feeds)} />
          <DropdownMenu alignment="end" hasChevron={false}
            button={{ label: 'More actions', tooltip: 'More actions', isIconOnly: true, variant: 'secondary', size: 'sm', icon: <Icon icon="moreHorizontal" /> }}
            items={[
              { label: 'New folder…', icon: FolderPlus, onClick: () => setManaging({ action: 'folder' }) },
              { label: 'Import and export…', icon: Transfer, onClick: () => setManaging({ action: 'transfer' }) },
            ]} />
        </HStack>
        <RefreshStatus refresh={refresh} onShow={isElsewhere ? showUpdated : undefined} onDismiss={dismissRefresh} />
      </VStack>}
      footer={<VStack gap={2} ref={footer => {
        closeNav.current = footer?.closest('dialog')?.querySelector('button') ?? null
      }}>
        {/* Astryx's button to close the drawer, the first one there, takes no tooltip itself. */}
        {isNarrow && <Tooltip anchorRef={closeNav} content="Close navigation" placement="start" />}
        {live.connection === 'lost' && <Text color="secondary">Reconnecting…</Text>}
        {live.connection === 'refused' && <>
          <Text color="secondary">Live updates stopped.</Text>
          {/* An app on the home screen has no other way to reload. */}
          <Button variant="secondary" label="Reload" icon={<Icon icon={Refresh} />} onClick={() => location.reload()} />
        </>}
        <HStack gap={1} vAlign="center">
          <Button size="sm" variant="ghost" label="Settings" icon={<Icon icon={Settings} />}
            onClick={() => setManaging({ action: 'settings' })} />
          <StackItem size="fill" />
          <IconButton size="sm" variant="ghost" label="Open on phone" tooltip="Open on phone"
            icon={<Icon icon={Phone} />} onClick={() => setManaging({ action: 'phone' })} />
          <IconButton size="sm" variant="ghost" label="Keyboard shortcuts" tooltip={hint('Keyboard shortcuts', 'help', hasShortcuts)}
            icon={<Icon icon={Keyboard} />} onClick={openHelp} />
          <IconButton size="sm" variant="ghost" label={'Appearance · ' + mode} tooltip={'Appearance · ' + mode}
            icon={<Icon icon={appearance[mode]} />} onClick={cycle} />
        </HStack>
        {signOut.isError && <Text role="alert">Couldn’t sign out. Try again.</Text>}
        {/* In a row of its own, as the one above is full on phones. */}
        {hasPassword && <HStack>
          <Button size="sm" variant="ghost" label="Sign out" icon={<Icon icon={SignOut} />}
            isLoading={signOut.isPending} onClick={() => signOut.mutate()} />
        </HStack>}
      </VStack>}>
      {nav('library', 'All feeds', total(feeds))}
      {failing.length > 0 && <SideNavItem label="Feeds with problems" href="#problems" isSelected={problems}
        icon="warning" endContent={<Badge label={failing.length} />} />}
      {subscriptions.data && folders.data
        ? <>
          {folders.data.map(folder => {
            const group = feeds.filter(feed => feed.folder_id === folder.id)
            return nav('folder-' + folder.id, folder.name, total(group), group.map(feedItem), undefined, folder)
          })}
          {feeds.filter(feed => feed.folder_id === null).map(feedItem)}
        </>
        : subscriptions.isError || folders.isError
          ? <Button label="Retry loading feeds" icon={<Icon icon={Refresh} />} onClick={() => { void subscriptions.refetch(); void folders.refetch() }} />
          : <Text>Loading feeds…</Text>}
      {tags.data?.map(tag => <SideNavItem key={'tag-' + tag.id} label={'#' + tag.name} icon={TagIcon}
        href={'#tag-' + tag.id + '/' + filter + suffix} isSelected={constraints.tag_id === tag.id}
        endContent={<Badge label={<>{tag.count}<VisuallyHidden> entries</VisuallyHidden></>} />} />)}
      {!!tags.data?.length && <Button label="Manage tags" icon={<Icon icon={TagsIcon} />} variant="secondary" onClick={() => edit({ manage: true })} />}
      {tags.isError && <Button label="Retry loading tags" icon={<Icon icon={Refresh} />} onClick={() => void tags.refetch()} />}
    </SideNav>}>
    {filteringAt !== undefined && criteria && <FieldDialog columns={columns.available} criteria={criteria} change={changeFields}
      isOpen={filtering} close={() => chooseFields(null)} />}
    {choosingAt !== undefined && columns.available.length > 0 &&
      <ColumnPicker {...columns} isOpen={choosing} close={() => chooseColumns(null)} />}
    {editing && <Tags editing={editing} tags={tags.data ?? []} inform={inform} close={() => edit(undefined)} />}
    <ManageDialogs managing={managing} manage={setManaging} feeds={feeds} refresh={refresh} folders={folders.data ?? []} onClose={() => setManaging(null)} onAdded={inform}
      onFixed={() => { if (!refresh.isPending && !refresh.updated.length) refresh.dismiss() }}
      onRemoved={feed => { if (constraints.feed_id === feed.id) go('#library/unread') }}
      onFolderDeleted={folder => { if (constraints.folder_id === folder.id) go('#library/unread') }} />
    {isEmpty ? <Layout ref={plainPage} height="fill" style={safeArea} header={isNarrow && <LayoutHeader padding={isAlone ? 2 : 4}>{navToggle}</LayoutHeader>}
      content={<LayoutContent padding={0} isScrollable>
        <Welcome folders={folders.data ?? []} manage={setManaging} onAdded={inform} />
      </LayoutContent>} />
      : problems ? <Layout ref={plainPage} height="fill" style={safeArea}
        header={<LayoutHeader padding={isAlone ? 2 : 4} hasDivider>
          <HStack gap={2} vAlign="center">
            {navToggle}
            <StackItem size="fill">
              <Heading level={2} accessibilityLevel={1} maxLines={1}>Feeds with problems</Heading>
            </StackItem>
            {refreshButton}
          </HStack>
        </LayoutHeader>}
        content={<LayoutContent padding={4} isScrollable>
          {failing.length ? <VStack gap={4}>
            {failing.map(feed => <Trouble key={feed.id} feed={feed} manage={setManaging} refresh={refresh} />)}
          </VStack> : <EmptyState headingLevel={2} icon={subscriptions.data && <Icon icon="success" size="lg" />}
            title={subscriptions.data ? 'All feeds are working' : 'Loading feeds…'} />}
        </LayoutContent>} />
    // The article has the same place at all sizes, as resizing must not open it again.
    : <Layout height="fill" style={safeArea} header={!isCovered && <LayoutHeader padding={0} hasDivider>
      <VStack gap={0}>
        {/* Everything here keeps one line, so that nothing below moves. */}
        <HStack gap={2} vAlign="center" padding={isAlone ? 2 : 4}>
          {navToggle}
          <StackItem size="fill">
            <Heading level={2} accessibilityLevel={1} maxLines={1}>{title ?? 'Entries'}</Heading>
          </StackItem>
          {problem && <Button size="sm" variant="secondary" label={problem.title} isIconOnly={isAlone}
            tooltip={isAlone ? problem.title : undefined}
            icon={<Icon icon="warning" color="warning" />}
            style={keepWidth} onClick={() => setManaging({ action: 'problem', feed: current })} />}
          {constraints.folder_id && refreshButton}
          <Button size="sm" variant="secondary" label="Tags" isIconOnly={isAlone} tooltip={isAlone ? 'Tags' : undefined}
            icon={<Icon icon={TagIcon} />} style={keepWidth} isDisabled={!entries.length}
            onClick={() => edit({ entries })} />
          {q ? <Button size="sm" variant="secondary" label={byDate ? 'Sort by relevance' : 'Sort by date'}
            icon={isAlone ? undefined : <Icon icon="arrowsUpDown" />}
            onClick={() => leave(searchUrl(q, !byDate))}>
            {/* Shorter on phones, and may end in an ellipsis, as the heading needs some space too. */}
            {isAlone ? byDate ? 'By relevance' : 'By date' : undefined}
          </Button> : <Button size="sm" variant="secondary" label="Mark all read"
            icon={isAlone ? undefined : <Icon icon="checkDouble" />} isDisabled={!canMarkAll} onClick={markAll}
            style={keepWidth} />}
        </HStack>
        <SearchBar key={q} query={q} submit={value => { leave(searchUrl(value, byDate)); focusTab() }}>
          {columns.available.length > 0 && <Button size="sm" variant="secondary" label="Columns"
            onFocus={() => { columnsFocused.current = true }} onBlur={() => { columnsFocused.current = false }}
            aria-haspopup="dialog" style={keepWidth} onClick={() => chooseColumns(hash)} />}
          {!q && !!columns.available.length && !invalid && <IconButton label="Sort and filter" tooltip="Sort and filter"
            size="sm" variant="secondary" icon={<Icon icon="arrowsUpDown" />} aria-haspopup="dialog"
            onFocus={() => { columnsFocused.current = true }} onBlur={() => { columnsFocused.current = false }}
            onClick={() => chooseFields(hash)} />}
        </SearchBar>
        {criteria && !invalid && first && <ActiveFields columns={columns.available} criteria={criteria} change={changeFields} />}
        <HStack gap={2} vAlign="center">
          <TabList aria-label="Show" value={filter} onChange={value => { location.hash = scope + '/' + value + tabSuffix }}>
            <Tab value="unread" label="Unread" ref={tab => { tabs.current.unread = tab }} />
            <Tab value="all" label="All" ref={tab => { tabs.current.all = tab }} />
            <Tab value="starred" label="Starred" ref={tab => { tabs.current.starred = tab }} />
          </TabList>
          <HStack role="status">
            {!invalid && arrivals.label && <Button size="sm" variant="secondary" label={arrivals.label}
              isLoading={arrivals.isLoading} onClick={showArrivals} />}
          </HStack>
        </HStack>
      </VStack>
    </LayoutHeader>}
      content={isCovered ? null : !invalid && entries.length && first
        ? <Rows key={place}
          sorting={q ? undefined : { sort: criteria.sort, change: sort => changeFields({ ...criteria, sort }) }}
          columns={columns.visible} place={place} positions={positions} status={status} entries={entries} names={names} icons={icons} url={url} selected={Number(id)}
          cursor={cursor} request={moved}
          onFocus={entry => { if (entry !== cursor) setMoved({ at: hash, id: entry, takesFocus: false }) }}
          end={gap < 0 ? entries.length : gap} snapshot={first.snapshot} shown={queueKey(list, first.snapshot) === shown?.queue ? shown : undefined}
          isComplete={!pages.hasNextPage} more={pages.hasNextPage && !pages.isFetching && !pages.isError} load={loadMore} loads={loads} />
        : <LayoutContent padding={6} isScrollable>{status ?? <EmptyState headingLevel={2} icon={<Icon size="lg" icon={
          q ? 'search' : filter === 'unread' ? 'checkDouble' : filter === 'starred' ? Star : Inbox
        } />} title={
          q || criteria?.predicates.length ? 'No matching entries' : filter === 'unread' ? 'All caught up' : filter === 'starred' ? 'No starred entries' : 'No entries'
        } />}</LayoutContent>}
      end={(id || !isAlone) && <LayoutPanel ref={pane} width={isAlone ? '100%' : '58%'} padding={0} hasDivider={!isAlone}
        isScrollable={false} role="region" label="Reading pane" tabIndex={-1}>
        {id ? <Article key={id} hasShortcuts={hasShortcuts && cursor === Number(id)} tags={tags.data ?? []} edit={entry => edit({ entry })} id={Number(id)} reading={reading} scroller={scroller} alone={isAlone ? {
          close: closeArticle, step: direction => step(direction, true), waiting: waiting?.direction,
          isFirst: !neighbor(-1), isLast: !neighbor(1),
          failed: failed && neighbor(failed.direction) === 'unknown' ? failed.direction : undefined,
        } : undefined} />
          : <VStack padding={6}><EmptyState headingLevel={2} title="Select an entry" icon={<Icon icon={ArticleIcon} size="lg" />} description="Choose an article from the list to read it here." /></VStack>}
      </LayoutPanel>} />}
  </AppShell>
  {isHelpOpen !== undefined && <ShortcutHelp isOpen={isHelpOpen} onOpenChange={setHelpOpen}
    isEnabled={hasShortcuts} onEnabledChange={setHasShortcuts} />}
  </>
}
