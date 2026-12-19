import { memo, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { useQuery } from '@tanstack/react-query'
import { HStack, Layout, LayoutContent, LayoutFooter, LayoutHeader, StackItem, VStack } from '@astryxdesign/core/Layout'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { Button } from '@astryxdesign/core/Button'
import { Icon } from '@astryxdesign/core/Icon'
import { IconButton } from '@astryxdesign/core/IconButton'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { Entry, EntryDetail, Tag } from './api.generated'
import { Envelope, EnvelopeOpen, Missing, Refresh, Star, StarFilled, Tag as TagIcon } from './icons'
import { useReadingPosition } from './position'
import { api, RequestError, type useReading } from './reading'
import { hint } from './shortcuts'

export function date(entry: Entry) {
  return new Date((entry.published_at ?? entry.fetched_at) * 1000).toLocaleDateString(undefined,
    { month: 'short', day: 'numeric', year: 'numeric' })
}

export function originalUrl(entry: Entry) {
  return entry.url && /^https?:\/\//i.test(entry.url) ? entry.url : undefined
}

// Publisher markup has no Astryx component props. Apply the theme to the
// server-sanitized fragment once, without replacing it on state changes.
function format(article: HTMLElement | null) {
  if (!article) return
  function style(selector: string, properties: Partial<CSSStyleDeclaration>) {
    article?.querySelectorAll<HTMLElement>(selector).forEach(node => Object.assign(node.style, properties))
  }
  style('p,ul,ol,blockquote,figure,pre,table,h1,h2,h3,h4,h5,h6', { marginBlock: '1em' })
  style('ul,ol', { paddingInlineStart: '1.5em', listStyle: 'revert' })
  style('p', { fontSize: 'inherit', lineHeight: 'inherit' })
  const sizes = ['1.6em', '1.4em', '1.25em', '1.15em', '1.05em', '1em']
  sizes.forEach((fontSize, index) => {
    style('h' + (index + 1), { fontSize, fontWeight: 'bold', lineHeight: '1.3' })
  })
  style('a', { color: 'var(--color-text-accent)', textDecoration: 'underline' })
  style('img', { maxWidth: '100%', height: 'auto' })
  // A block-level table is no table to some screen readers. Wrap it to scroll.
  article.querySelectorAll('table').forEach(table => {
    if (table.parentElement?.closest('table')) return
    const frame = document.createElement('div')
    Object.assign(frame.style, { marginBlock: '1em', overflowX: 'auto', overflowWrap: 'normal' })
    frame.dataset.scrolls = 'Table'
    table.replaceWith(frame)
    frame.append(table)
    table.style.marginBlock = '0'
  })
  article.querySelectorAll<HTMLElement>('pre').forEach(pre => { pre.dataset.scrolls = 'Code' })
  style('pre', { overflowX: 'auto', overflowWrap: 'normal' })
  style('pre,code', { fontFamily: 'monospace', background: 'var(--color-background-muted)' })
  style('pre', { padding: '1em', lineHeight: '1.5', whiteSpace: 'pre' })
  style('td,th', { padding: '0.5em', border: 'thin solid var(--color-border)' })
  style('blockquote', { borderInlineStart: 'medium solid var(--color-border)', paddingInlineStart: '1em' })
  // The keyboard can scroll only what takes the focus. Skip what fits.
  const observer = new ResizeObserver(changes => changes.forEach(({ target }) => {
    if (target.scrollWidth > target.clientWidth) {
      target.setAttribute('tabindex', '0')
      target.setAttribute('role', 'region')
      target.setAttribute('aria-label', (target as HTMLElement).dataset.scrolls!)
    } else ['tabindex', 'role', 'aria-label'].forEach(name => target.removeAttribute(name))
  }))
  article.querySelectorAll('[data-scrolls]').forEach(node => observer.observe(node))
  return () => observer.disconnect()
}

const Body = memo(function Body({ html }: { html: string }) {
  const ref = useRef<HTMLElement>(null)
  useLayoutEffect(() => format(ref.current), [html])
  return <article ref={ref} style={{
    color: 'var(--color-text-primary)', fontSize: 'var(--font-size-lg)',
    lineHeight: 1.75, overflowWrap: 'anywhere',
  }} dangerouslySetInnerHTML={{ __html: html }} />
})

/** What the article needs when it is the only pane, such as on a phone. */
type Alone = {
  close: () => void, step: (direction: 1 | -1) => void,
  isFirst: boolean, isLast: boolean,
  /** A step that waits for more of the list. */
  waiting?: 1 | -1,
  /** A step that failed, as the list didn't load. */
  failed?: 1 | -1,
}

export function Article({ tags, edit, id, reading, scroller, alone, hasShortcuts }: {
  /** Whether shortcuts are on and act on this article, and not on another selected row. */
  hasShortcuts: boolean, tags: Tag[], edit: (entry: Entry) => void,
  id: number, reading: ReturnType<typeof useReading>, scroller: RefObject<HTMLDivElement | null>, alone?: Alone,
}) {
  const detail = useQuery({
    queryKey: ['entry', id],
    // Keep the list for navigation, but release potentially large article
    // bodies on close. Each opening should use the current read flag.
    gcTime: 0,
    queryFn: ({ signal }) => api<EntryDetail>('entries/' + id, { signal }),
  })
  // An edit by the publisher must not replace the text under the reader.
  const [shown, setShown] = useState<EntryDetail>()
  if (!shown && detail.data) setShown(detail.data)
  const opened = useRef(false)
  const entry = detail.data && reading.project(detail.data.entry)
  const { mutate } = reading
  useEffect(() => {
    if (!entry || detail.isFetching || detail.isError || opened.current) return
    opened.current = true
    if (!entry.read) mutate({ entry, patch: { read: true } })
  }, [entry, detail.isFetching, detail.isError, mutate])

  const missing = detail.error instanceof RequestError && detail.error.status === 404
  const isShown = !!entry && !missing
  const displayed = isShown ? shown ?? detail.data! : undefined
  const heading = displayed ? displayed.entry.title || 'Untitled' : missing ? 'This article no longer exists'
    : detail.isError ? 'Couldn’t load article' : 'Loading article…'
  useEffect(() => {
    document.title = heading + ' · food-for-thought'
  }, [heading])
  // The pane has the focus while the article loads. Pass it on for scrolling.
  useLayoutEffect(() => {
    const { activeElement } = document
    if (isShown && activeElement !== document.body && activeElement?.contains(scroller.current)) {
      scroller.current?.focus({ preventScroll: true })
    }
  }, [isShown, scroller])

  useReadingPosition(scroller, isShown)

  const original = isShown ? originalUrl(entry) : undefined
  const readLabel = entry?.read ? 'Mark unread' : 'Mark read'
  const starLabel = entry?.starred ? 'Unstar' : 'Star'
  const header = (alone || isShown) && <LayoutHeader hasDivider padding={alone ? 2 : 4}>
    <HStack gap={1} vAlign="center">
      {alone && <>
        <IconButton variant="ghost" label="Back to list" tooltip="Back to list" icon={<Icon icon="chevronLeft" />} onClick={alone.close} />
        <StackItem size="fill" />
      </>}
      {isShown && <>
        <IconButton variant="ghost" label={readLabel} tooltip={hint(readLabel, 'read', hasShortcuts)}
          icon={<Icon icon={entry.read ? EnvelopeOpen : Envelope} />}
          onClick={() => mutate({ entry, patch: { read: !entry.read } })} />
        <IconButton variant="ghost" label={starLabel} tooltip={hint(starLabel, 'star', hasShortcuts)}
          icon={<Icon icon={entry.starred ? StarFilled : Star} />}
          onClick={() => mutate({ entry, patch: { starred: !entry.starred } })} />
      </>}
      {original && <IconButton variant="ghost" href={original} target="_blank" rel="noopener noreferrer"
        label="Open original" tooltip={hint('Open original', 'original', hasShortcuts)} icon={<Icon icon="externalLink" />} />}
      {alone && <>
        <IconButton variant="ghost" label="Previous article" tooltip={hint('Previous article', 'previous', hasShortcuts)}
          icon={<Icon icon="arrowUp" />} isDisabled={alone.isFirst} isLoading={alone.waiting === -1} onClick={() => alone.step(-1)} />
        <IconButton variant="ghost" label="Next article" tooltip={hint('Next article', 'next', hasShortcuts)}
          icon={<Icon icon="arrowDown" />} isDisabled={alone.isLast} isLoading={alone.waiting === 1} onClick={() => alone.step(1)} />
      </>}
    </HStack>
  </LayoutHeader>

  const { failed, waiting, step } = alone ?? {}
  const edited = displayed && (displayed.content_html !== detail.data!.content_html
    || displayed.entry.title !== entry!.title || displayed.entry.author !== entry!.author)
  // At the bottom, where a notice neither moves nor covers the text being read.
  const footer = (edited || failed) && <LayoutFooter hasDivider padding={2}>
    <VStack gap={2} hAlign="center">
      {failed && <HStack gap={2} vAlign="center" hAlign="center" wrap="wrap">
        <Text>Couldn’t load more entries.</Text>
        <Button variant="secondary" label="Retry" icon={<Icon icon={Refresh} />} isLoading={waiting === failed} onClick={() => step?.(failed)} />
      </HStack>}
      {edited && <Button variant="primary" label="Show updated article" onClick={() => {
        scroller.current?.focus({ preventScroll: true })
        setShown(detail.data)
      }} />}
    </VStack>
  </LayoutFooter>

  if (!isShown) return <Layout header={header} footer={footer} content={<LayoutContent padding={6}>
    <EmptyState headingLevel={alone ? 1 : 2} role={detail.isError ? 'alert' : undefined}
      title={heading} icon={missing ? <Icon icon={Missing} size="lg" /> : detail.isError && <Icon icon="warning" size="lg" />}
      actions={detail.isError && !missing && <Button label="Retry" icon={<Icon icon={Refresh} />} onClick={() => detail.refetch()} />}
    />
  </LayoutContent>} />

  const { content_html, entry: { author } } = displayed!
  return <Layout contentWidth={640} header={header} footer={footer}>
    <LayoutContent ref={scroller} label="Article" tabIndex={0} isScrollable padding={6}>
      <VStack gap={4}>
        {/* Beside the list, whose heading is the page's main one. */}
        <Heading level={1} accessibilityLevel={alone ? 1 : 2} wordBreak="break-word">{heading}</Heading>
        <Text color="secondary" wordBreak="break-word">{[author, date(entry)].filter(Boolean).join(' · ')}</Text>
        <HStack gap={2} vAlign="center">
          <Button label="Edit tags" size="sm" variant="secondary" icon={<Icon icon={TagIcon} />} onClick={() => edit(entry)} />
          <Text wordBreak="break-word">{tags.filter(t => entry.tag_ids.includes(t.id)).map(t => t.name).join(' · ')}</Text>
        </HStack>
        {content_html
          ? <Body html={content_html} />
          : <Text>No article text available.</Text>}
      </VStack>
    </LayoutContent>
  </Layout>
}
