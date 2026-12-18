import { memo, useEffect, useLayoutEffect, useRef, useState, type Ref } from 'react'
import { useQuery } from '@tanstack/react-query'
import { HStack, Layout, LayoutContent, LayoutHeader, VStack } from '@astryxdesign/core/Layout'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { Button } from '@astryxdesign/core/Button'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { Entry, EntryDetail } from './api.generated'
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
  style('pre,table', { display: 'block', overflowX: 'auto', maxWidth: '100%', overflowWrap: 'normal' })
  style('pre,code', { fontFamily: 'monospace', background: 'var(--color-background-muted)' })
  style('pre', { padding: '1em', lineHeight: '1.5', whiteSpace: 'pre' })
  style('td,th', { padding: '0.5em', border: 'thin solid var(--color-border)' })
  style('blockquote', { borderInlineStart: 'medium solid var(--color-border)', paddingInlineStart: '1em' })
}

const Body = memo(function Body({ html }: { html: string }) {
  const ref = useRef<HTMLElement>(null)
  useLayoutEffect(() => format(ref.current), [html])
  return <article ref={ref} style={{
    color: 'var(--color-text-primary)', fontSize: 'var(--font-size-lg)',
    lineHeight: 1.75, overflowWrap: 'anywhere',
  }} dangerouslySetInnerHTML={{ __html: html }} />
})

export function Article({ id, reading, scroller }: {
  id: number, reading: ReturnType<typeof useReading>, scroller: Ref<HTMLDivElement>,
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
  if (!entry || missing) return <VStack padding={6}>
    <EmptyState
      title={missing ? 'This article no longer exists' : detail.isError ? 'Couldn’t load article' : 'Loading article…'}
      actions={detail.isError && !missing && <Button label="Retry" onClick={() => detail.refetch()} />}
    />
  </VStack>

  const original = originalUrl(entry)
  const { content_html, entry: { title, author } } = shown ?? detail.data!
  const edited = content_html !== detail.data!.content_html || title !== entry.title || author !== entry.author

  return <Layout contentWidth={640} header={
    <LayoutHeader hasDivider padding={4}>
      <HStack gap={2} wrap="wrap">
        <Button variant="secondary" label={entry.read ? 'Mark unread' : 'Mark read'}
          onClick={() => mutate({ entry, patch: { read: !entry.read } })} />
        <Button variant="secondary" label={entry.starred ? 'Unstar' : 'Star'}
          onClick={() => mutate({ entry, patch: { starred: !entry.starred } })} />
        {original &&
          <Button variant="ghost" href={original} target="_blank" rel="noopener noreferrer" label="Open original ↗" />}
        {edited && <Button variant="ghost" label="Show updated article" onClick={() => setShown(detail.data)} />}
      </HStack>
    </LayoutHeader>
  }>
    <LayoutContent ref={scroller} tabIndex={-1} isScrollable padding={6}>
      <VStack gap={4}>
        <Heading level={1} wordBreak="break-word">{title || 'Untitled'}</Heading>
        <Text color="secondary" wordBreak="break-word">{[author, date(entry)].filter(Boolean).join(' · ')}</Text>
        {content_html
          ? <Body html={content_html} />
          : <Text>No article text available.</Text>}
      </VStack>
    </LayoutContent>
  </Layout>
}
