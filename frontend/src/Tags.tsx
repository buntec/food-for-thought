import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Layout, LayoutContent, VStack, HStack } from '@astryxdesign/core/Layout'
import { Button } from '@astryxdesign/core/Button'
import { Icon } from '@astryxdesign/core/Icon'
import { MultiSelector } from '@astryxdesign/core/MultiSelector'
import { Selector } from '@astryxdesign/core/Selector'
import { TextInput } from '@astryxdesign/core/TextInput'
import { Text } from '@astryxdesign/core/Text'
import type { Entry, EntryLookup, Tag, TagChange } from './api.generated'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { useFirstField } from './ManageFeeds'
import { Add, Edit, Merge, Remove, TakeAway } from './icons'
import { syncLibrary } from './live'
import { go, parse } from './navigation'
import { limited, RequestError, send } from './reading'

export type Editing = { entry: Entry } | { entries: Entry[] } | { manage: true }

export function Tags({ editing, tags, close, inform }: {
  editing: Editing, tags: Tag[], close: () => void, inform: (message: string) => void,
}) {
  const field = useFirstField()
  const announce = useAnnounce()
  const client = useQueryClient()
  const [selected, select] = useState<string[]>([])
  const [source, choose] = useState<string | null>(null)
  const [input, setInput] = useState('')
  const [deleting, confirmDelete] = useState(false)
  const name = input.trim()
  const tag = tags.find(t => String(t.id) === source)
  const target = tags.find(t => t.name === name)
  const entries = 'entries' in editing ? editing.entries : []
  const single = 'entry' in editing ? editing.entry : undefined
  const ids = single ? [single.id] : selected.map(Number)
  // Follow tag events even if the entry leaves the list or was opened by URL.
  // Keep the draft independent of the refreshed membership.
  const membership = useQuery({
    queryKey: ['tags', 'entry', single?.id],
    enabled: !!single,
    gcTime: 0,
    placeholderData: single ? [single] : undefined,
    queryFn: ({ signal }) => send<Entry[]>('POST', 'entries/lookup', { ids } satisfies EntryLookup, limited(signal)),
  })
  const missing = !!single && membership.data?.length === 0
  const assigned = membership.data?.[0]?.tag_ids ?? single?.tag_ids ?? []
  const save = useMutation({
    mutationFn: (change: TagChange) => send('PATCH', 'tags', change),
    onSuccess(_, change) {
      if (change.action === 'delete' || change.action === 'merge') {
        // Remove the last tag's opener before restoring focus, even on a slow connection.
        client.setQueryData<Tag[]>(['tags'], old => old?.filter(t => t.id !== change.id))
        const { scope, filter, suffix } = parse(location.hash)
        if (scope === 'tag-' + change.id) {
          go((change.action === 'merge' ? '#tag-' + change.into : '#library') + '/' + filter + suffix)
        }
      }
      syncLibrary(client, ['lists', 'article', 'tags'])
      if ('ids' in change) {
        const name = change.name.trim()
        const count = change.ids.length
        const what = count === 1 ? '1 entry' : count + ' entries'
        const message = change.action === 'add' ? 'Added ' + name + ' to ' + what : 'Removed ' + name + ' from ' + what
        if ('entries' in editing) inform(message)
        else announce(message)
      } else {
        announce(change.action === 'merge' ? 'Tags merged' : change.action === 'delete' ? 'Tag deleted' : 'Tag renamed')
      }
    },
  })
  // Per-call callbacks only run while this editor is still mounted. A late
  // response must refresh the library without closing a newer draft.
  function submit(change: TagChange) {
    save.mutate(change, { onSuccess: close })
  }
  const manage = 'manage' in editing
  const options = tags.map(t => ({ label: t.name, value: String(t.id) }))
  const disabled = save.isPending || missing || !name || !ids.length || ids.length > 1000
  const canRename = !!tag && !!name && target !== tag && !save.isPending && !deleting
  return <Dialog isOpen purpose="form" onOpenChange={open => { if (!open) close() }}>
    <Layout header={<DialogHeader title={manage ? 'Manage tags' : 'Edit tags'} onOpenChange={close} />}
      content={<LayoutContent isScrollable>
        <form onSubmit={event => {
          event.preventDefault()
          if (manage) {
            if (tag && canRename) submit(target ? { action: 'merge', id: tag.id, into: target.id }
              : { action: 'rename', id: tag.id, name })
          } else if (!disabled) submit({ action: 'add', name, ids })
        }}>
          <VStack gap={4}>
            {manage && <Selector hasClear label="Tag" value={source} options={options} hasSearch
              onChange={value => { choose(value); setInput(''); confirmDelete(false) }} />}
            {'entries' in editing && <MultiSelector label="Loaded entries" hasSearch hasSelectAll
              options={entries.map(e => ({ label: e.title || 'Untitled', value: String(e.id) }))}
              value={selected} onChange={select} />}
            {ids.length > 1000 && <Text role="alert">Choose up to 1,000 entries.</Text>}
            {single && (missing ? <Text role="alert">This entry no longer exists.</Text>
              : <Text wordBreak="break-word">
                {tags.filter(t => assigned.includes(t.id)).map(t => t.name).join(' · ') || 'No tags yet'}
              </Text>)}
            {(!manage || tag) && !deleting && <>
              <TextInput ref={'entry' in editing ? field : undefined} isReadOnly={save.isPending} label={manage ? 'New name or existing tag to merge into' : 'Tag name'}
                value={input} onChange={setInput} />
              {tags.length > 0 && <Selector hasClear label={manage ? 'Merge destination' : 'Use existing tag'} hasSearch
                options={options.filter(o => o.value !== source)} value={target ? String(target.id) : null}
                onChange={value => setInput(tags.find(t => String(t.id) === value)?.name ?? '')} />}
            </>}
            {manage ? tag && <>
              {deleting ? <Text wordBreak="break-word">Delete “{tag.name}” from all {tag.count} entries?</Text>
                : <Button label={target ? 'Merge tags' : 'Rename tag'} icon={<Icon icon={target ? Merge : Edit} />} type="submit" isDisabled={!canRename} />}
              <Button type="button" label={deleting ? 'Confirm deletion' : 'Delete tag…'} icon={<Icon icon={Remove} />} variant="secondary" isDisabled={save.isPending}
                onClick={() => deleting ? submit({ action: 'delete', id: tag.id }) : confirmDelete(true)} />
            </> : <HStack gap={2}>
              <Button type="submit" label="Add tag" icon={<Icon icon={Add} />} isDisabled={disabled} />
              <Button type="button" label="Remove tag" icon={<Icon icon={TakeAway} />} variant="secondary" isDisabled={disabled || !target}
                onClick={() => submit({ action: 'remove', name, ids })} />
            </HStack>}
            {save.isError && <Text role="alert">{save.error instanceof RequestError && save.error.detail?.message
              || 'Could not save tags. Try again.'}</Text>}
          </VStack>
        </form>
      </LayoutContent>} />
  </Dialog>
}
