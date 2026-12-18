import { memo, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { useQuery } from '@tanstack/react-query'
import { HStack, Layout, LayoutContent, LayoutHeader, StackItem, VStack } from '@astryxdesign/core/Layout'
import { Center } from '@astryxdesign/core/Center'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { Button } from '@astryxdesign/core/Button'
import { Icon } from '@astryxdesign/core/Icon'
import { IconButton } from '@astryxdesign/core/IconButton'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { Entry, EntryDetail } from './api.generated'
import { Envelope, EnvelopeOpen, Star, StarFilled } from './icons'
import { api, RequestError, type useReading } from './reading'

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
}

export function Article({ id, reading, scroller, alone }: {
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
  const pageTitle = isShown && entry.title
  useEffect(() => {
    if (pageTitle) document.title = pageTitle + ' · food-for-thought'
  }, [pageTitle])
  // The pane has the focus while the article loads. Pass it on for scrolling.
  useLayoutEffect(() => {
    const { activeElement } = document
    if (isShown && activeElement !== document.body && activeElement?.contains(scroller.current)) {
      scroller.current?.focus({ preventScroll: true })
    }
  }, [isShown, scroller])

  const original = isShown ? originalUrl(entry) : undefined
  const toggleRead = isShown && {
    label: entry.read ? 'Mark unread' : 'Mark read',
    onClick: () => mutate({ entry, patch: { read: !entry.read } }),
  }
  const toggleStar = isShown && {
    label: entry.starred ? 'Unstar' : 'Star',
    onClick: () => mutate({ entry, patch: { starred: !entry.starred } }),
  }
  const header = alone ? <LayoutHeader hasDivider padding={2}>
    <HStack gap={1} vAlign="center">
      <IconButton variant="ghost" label="Back to list" icon={<Icon icon="chevronLeft" />} onClick={alone.close} />
      <StackItem size="fill" />
      {toggleRead && <IconButton variant="ghost" {...toggleRead} icon={<Icon icon={entry?.read ? EnvelopeOpen : Envelope} />} />}
      {toggleStar && <IconButton variant="ghost" {...toggleStar} icon={<Icon icon={entry?.starred ? StarFilled : Star} />} />}
      {original && <IconButton variant="ghost" href={original} target="_blank" rel="noopener noreferrer"
        label="Open original" icon={<Icon icon="externalLink" />} />}
      <IconButton variant="ghost" label="Previous article" icon={<Icon icon="arrowUp" />}
        isDisabled={alone.isFirst} isLoading={alone.waiting === -1} onClick={() => alone.step(-1)} />
      <IconButton variant="ghost" label="Next article" icon={<Icon icon="arrowDown" />}
        isDisabled={alone.isLast} isLoading={alone.waiting === 1} onClick={() => alone.step(1)} />
    </HStack>
  </LayoutHeader> : isShown && <LayoutHeader hasDivider padding={4}>
    <HStack gap={2} wrap="wrap">
      {toggleRead && <Button variant="secondary" {...toggleRead} />}
      {toggleStar && <Button variant="secondary" {...toggleStar} />}
      {original && <Button variant="ghost" href={original} target="_blank" rel="noopener noreferrer"
        label="Open original" endContent={<Icon icon="externalLink" size="sm" />} />}
    </HStack>
  </LayoutHeader>

  if (!isShown) return <Layout header={header} content={<LayoutContent padding={6}>
    <EmptyState headingLevel={alone ? 1 : 2} role={detail.isError ? 'alert' : undefined}
      title={missing ? 'This article no longer exists' : detail.isError ? 'Couldn’t load article' : 'Loading article…'}
      actions={detail.isError && !missing && <Button label="Retry" onClick={() => detail.refetch()} />}
    />
  </LayoutContent>} />

  const { content_html, entry: { title, author } } = shown ?? detail.data!
  const edited = content_html !== detail.data!.content_html || title !== entry.title || author !== entry.author

  return <Layout contentWidth={640} header={header} style={{ position: 'relative' }}>
    <LayoutContent ref={scroller} label="Article" tabIndex={-1} isScrollable padding={6}>
      <VStack gap={4}>
        <Heading level={1} wordBreak="break-word">{title || 'Untitled'}</Heading>
        <Text color="secondary" wordBreak="break-word">{[author, date(entry)].filter(Boolean).join(' · ')}</Text>
        {content_html
          ? <Body html={content_html} />
          : <Text>No article text available.</Text>}
      </VStack>
    </LayoutContent>
    {/* Floats, as a place in the layout would move the text being read. */}
    {edited && <Center axis="horizontal" style={{
      position: 'absolute', insetInline: 0, insetBlockEnd: 'var(--spacing-4)', pointerEvents: 'none',
    }}>
      <Button variant="primary" elevation="med" label="Show updated article" style={{ pointerEvents: 'auto' }}
        onClick={() => {
          scroller.current?.focus({ preventScroll: true })
          setShown(detail.data)
        }} />
    </Center>}
  </Layout>
}
