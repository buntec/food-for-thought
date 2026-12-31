import { useEffect, useRef, useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { FormLayout } from '@astryxdesign/core/FormLayout'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { HStack, VStack } from '@astryxdesign/core/Layout'
import { List, ListItem } from '@astryxdesign/core/List'
import { Text } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import type { CssPage, CssPreview, CssSelectors, Folder, SelectorField } from './api.generated'
import { FocusSection } from './FocusSection'
import { Failure, FolderFields, incomplete, subscribe, useFirstField, type FolderChoice } from './ManageFeeds'
import { plural, reload, sentence, time } from './management'
import { RequestError, send } from './reading'

const fields: { name: SelectorField, label: string, example: string, description: string, isRequired?: boolean }[] = [
  { name: 'item', label: 'Item selector', example: 'article', isRequired: true, description: 'Finds each article in the page’s list.' },
  { name: 'link', label: 'Link selector', example: 'h2 a', isRequired: true, description: 'The link within an item, or :scope if the item is the link.' },
  { name: 'title', label: 'Title selector', example: 'h2', description: 'Leave empty to use the link’s text.' },
  { name: 'date', label: 'Date selector', example: 'time', description: 'Leave empty if the page shows no dates.' },
  { name: 'content', label: 'Content selector', example: '.summary', description: 'Becomes the article’s text. Leave empty to only link to the original.' },
]

/** The page loaded, but the selectors don't work on it. */
function badSelector(error: Error | null) {
  const detail = error instanceof RequestError ? error.detail : null
  return detail?.code === 'bad_selector' ? detail : null
}

/** What the server says about one selector that doesn't work. Not every such error is about a single one. */
function complaint(error: Error | null) {
  const detail = badSelector(error)
  return detail?.selector
    ? { field: detail.selector, message: sentence(detail.message) } : null
}

function Matches({ preview, selectors, url }: { preview: CssPreview, selectors: CssSelectors, url: string }) {
  const { title, count, matches, warnings } = preview
  const region = useRef<HTMLElement>(null)
  // It starts below the fields. Go there, so that Enter can't subscribe before the matches were seen.
  useEffect(() => {
    region.current?.focus({ preventScroll: true })
    region.current?.scrollIntoView({ block: 'start' })
  }, [])
  // Leaves room for the focus ring after scrolling there. VStack has no prop for it.
  return <FocusSection ref={region} label="Preview" gap={4} hAlign="stretch" style={{ scrollMarginBlock: 'var(--spacing-2)' }}>
    {warnings.length > 0 && <Banner status="warning" title="The selectors missed some details"
      description={<VStack gap={1}>
        {warnings.map(warning => <Text key={warning} color="inherit" wordBreak="break-word">{sentence(warning)}</Text>)}
      </VStack>} />}
    <List density="compact" edge="flush" hasDividers header={<VStack gap={0}>
      <Text weight="semibold" wordBreak="break-word">{title || url}</Text>
      <Text type="supporting" color="secondary">
        {plural(count, 'article')}{count > matches.length && `, starting with these ${matches.length}`}
      </Text>
    </VStack>}>
      {matches.map((match, index) => {
        const details = [
          selectors.date && (match.published_at === null ? 'No date' : time(match.published_at)),
          selectors.content && (match.excerpt === null ? 'No content' : match.excerpt || 'Content without text'),
        ].filter(Boolean)
        return <ListItem key={index} href={match.url ?? undefined} target="_blank" rel="noopener noreferrer"
          label={<Text wordBreak="break-word" maxLines={3} hasTruncateTooltip={false}>{match.title || 'Untitled'}</Text>}
          description={<VStack gap={0}>
            <Text type="supporting" color="secondary" wordBreak="break-all" maxLines={2} hasTruncateTooltip={false}>{match.url}</Text>
            {details.map((detail, index) => <Text key={index} type="supporting" color="secondary" wordBreak="break-word" maxLines={3}
              hasTruncateTooltip={false}>{detail}</Text>)}
          </VStack>} />
      })}
    </List>
  </FocusSection>
}

/** Follows a page that has no feed. Always shows what the selectors find before subscribing. */
export function FollowPage({ url: initial = '', folder: start, folders, onAdded, onClose }: {
  url?: string, folder: FolderChoice, folders: Folder[], onAdded: (notice?: string) => void, onClose: () => void,
}) {
  const client = useQueryClient()
  const announce = useAnnounce()
  const [url, setUrl] = useState(initial)
  const [values, setValues] = useState<Record<SelectorField, string>>({ item: '', link: 'a', title: '', date: '', content: '' })
  const [folder, setFolder] = useState(start)
  const first = useFirstField()
  const inputs = useRef<Partial<Record<SelectorField, HTMLInputElement | null>>>({})
  const buttons = useRef<HTMLElement>(null)
  const controller = useRef<AbortController>(null)
  useEffect(() => () => controller.current?.abort(), [])
  function signal() {
    controller.current = new AbortController()
    return controller.current.signal
  }

  const preview = useMutation({
    mutationFn: (page: CssPage) => send<CssPreview>('POST', 'feeds/preview', page, signal()),
    onSuccess: ({ count, warnings }) => announce(`Found ${plural(count, 'article')}.`
      + (warnings.length ? ' The selectors missed some details.' : '')),
  })
  const add = useMutation({
    mutationFn: (page: CssPage) => subscribe(page, folder, signal()),
    async onSuccess({ result, notice }) {
      if (result.kind !== 'subscribed') return
      await reload(client, false)
      location.hash = `feed-${result.id}/unread`
      onAdded(notice)
    },
    onError(error) {
      // The page has changed since, so its preview is wrong too.
      if (badSelector(error)) preview.reset()
      // The server may have finished after a cancel.
      void reload(client, false)
    },
  })
  const error = add.error ?? preview.error
  const wrong = complaint(error)
  const isPending = preview.isPending || add.isPending
  const isReady = !!url.trim() && !!values.item.trim() && !!values.link.trim() && !incomplete(folder)

  useEffect(() => {
    const found = complaint(error)
    if (found) inputs.current[found.field]?.focus()
    else if (error) buttons.current?.scrollIntoView({ block: 'nearest' })
  }, [error])

  function edit(change: () => void) {
    change()
    preview.reset()
    add.reset()
  }

  return <form onSubmit={event => {
    event.preventDefault()
    if (!isReady || isPending) return
    // Skipped if this form has closed, so it can't close the next one.
    if (preview.data) return add.mutate(preview.variables, { onSuccess: onClose })
    add.reset()
    const optional = (name: SelectorField) => values[name].trim() || null
    preview.mutate({ url: url.trim(), selectors: {
      item: values.item.trim(), link: values.link.trim(),
      title: optional('title'), date: optional('date'), content: optional('content'),
    } })
  }}>
    <VStack gap={4} hAlign="stretch">
      <Text color="secondary">For a page that lists articles but has no feed. Its CSS selectors are shown by your browser’s
        developer tools. Articles that only appear with JavaScript can’t be found.</Text>
      <FormLayout>
        <TextInput label="Page address" value={url} placeholder="example.org/news" ref={first} isRequired
          inputMode="url" autoCapitalize="none" hasAutoCorrect={false} hasSpellCheck={false}
          isReadOnly={isPending} onChange={value => edit(() => setUrl(value))} />
        {fields.map(({ name, label, example, description, isRequired }) => <TextInput key={name} label={label}
          value={values[name]} placeholder={example} description={description} isRequired={isRequired} isOptional={!isRequired}
          ref={node => { inputs.current[name] = node }}
          autoComplete="off" autoCapitalize="none" hasAutoCorrect={false} hasSpellCheck={false}
          status={wrong?.field === name ? { type: 'error', message: wrong.message } : undefined}
          isReadOnly={isPending} onChange={value => edit(() => setValues({ ...values, [name]: value }))} />)}
        <FolderFields folders={folders} choice={folder} onChange={setFolder} isPending={add.isPending} />
      </FormLayout>
      {preview.data && <Matches preview={preview.data} selectors={preview.variables.selectors} url={preview.variables.url} />}
      {/* The form is long, so this is beside the button that was just used. */}
      {!wrong && <Failure error={error} />}
      <HStack ref={buttons} gap={2} hAlign="end">
        <Button label="Cancel" variant="secondary" onClick={onClose} />
        <Button type="submit" variant="primary" label={preview.data ? 'Add feed' : 'Preview'} isLoading={isPending} isDisabled={!isReady} />
      </HStack>
    </VStack>
  </form>
}
