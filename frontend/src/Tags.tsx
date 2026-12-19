import { useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Layout, LayoutContent, VStack, HStack } from '@astryxdesign/core/Layout'
import { Button } from '@astryxdesign/core/Button'
import { MultiSelector } from '@astryxdesign/core/MultiSelector'
import { Selector } from '@astryxdesign/core/Selector'
import { TextInput } from '@astryxdesign/core/TextInput'
import { Text } from '@astryxdesign/core/Text'
import type { Entry, Tag, TagChange } from './api.generated'
import { syncLibrary } from './live'
import { go, parse } from './navigation'
import { RequestError, send } from './reading'

export type Editing = { entry: Entry } | { entries: Entry[] } | { manage: true }

export function Tags({ editing, tags, close }: { editing: Editing, tags: Tag[], close: () => void }) {
  const client = useQueryClient()
  const [selected, select] = useState<string[]>([])
  const [source, choose] = useState<string | null>(null)
  const [input, setInput] = useState('')
  const [deleting, confirmDelete] = useState(false)
  const name = input.trim()
  const tag = tags.find(t => String(t.id) === source)
  const target = tags.find(t => t.name === name)
  const entries = 'entries' in editing ? editing.entries : []
  const ids = 'entry' in editing ? [editing.entry.id] : selected.map(Number)
  const save = useMutation({
    mutationFn: (change: TagChange) => send('PATCH', 'tags', change),
    onSuccess(_, change) {
      syncLibrary(client, ['lists', 'article', 'tags'])
      if ((change.action === 'delete' || change.action === 'merge') && parse(location.hash).scope === 'tag-' + change.id) {
        go(change.action === 'merge' ? '#tag-' + change.into + '/all' : '#library/all')
      }
      close()
    },
  })
  const manage = 'manage' in editing
  const options = tags.map(t => ({ label: t.name, value: String(t.id) }))
  const disabled = save.isPending || !name || !ids.length || ids.length > 1000
  return <Dialog isOpen purpose="form" onOpenChange={open => { if (!open) close() }}>
    <Layout header={<DialogHeader title={manage ? 'Manage tags' : 'Edit tags'} onOpenChange={close} />}
      content={<LayoutContent isScrollable>
        <VStack gap={4}>
          {manage && <Selector hasClear label="Tag" value={source} options={options} hasSearch
            onChange={value => { choose(value); setInput(''); confirmDelete(false) }} />}
          {'entries' in editing && <MultiSelector label="Loaded entries" hasSearch hasSelectAll
            options={entries.map(e => ({ label: e.title || 'Untitled', value: String(e.id) }))}
            value={selected} onChange={select} />}
          {ids.length > 1000 && <Text role="alert">Choose up to 1,000 entries.</Text>}
          {'entry' in editing && <Text wordBreak="break-word">
            {tags.filter(t => editing.entry.tag_ids.includes(t.id)).map(t => t.name).join(' · ') || 'No tags yet'}
          </Text>}
          {(!manage || tag) && !deleting && <>
            <TextInput label={manage ? 'New name or existing tag to merge into' : 'Tag name'}
              value={input} onChange={setInput} />
            {tags.length > 0 && <Selector hasClear label={manage ? 'Merge destination' : 'Use existing tag'} hasSearch
              options={options.filter(o => o.value !== source)} value={target ? String(target.id) : null}
              onChange={value => setInput(tags.find(t => String(t.id) === value)?.name ?? '')} />}
          </>}
          {manage ? tag && <>
            {deleting ? <Text wordBreak="break-word">Delete “{tag.name}” from all {tag.count} entries?</Text>
              : <Button label={target ? 'Merge tags' : 'Rename tag'} isDisabled={!name || target === tag || save.isPending}
                onClick={() => save.mutate(target ? { action: 'merge', id: tag.id, into: target.id }
                  : { action: 'rename', id: tag.id, name })} />}
            <Button label={deleting ? 'Confirm deletion' : 'Delete tag…'} variant="secondary" isDisabled={save.isPending}
              onClick={() => deleting ? save.mutate({ action: 'delete', id: tag.id }) : confirmDelete(true)} />
          </> : <HStack gap={2}>
            <Button label="Add tag" isDisabled={disabled} onClick={() => save.mutate({ action: 'add', name, ids })} />
            <Button label="Remove tag" variant="secondary" isDisabled={disabled || !target}
              onClick={() => save.mutate({ action: 'remove', name, ids })} />
          </HStack>}
          {save.isError && <Text role="alert">{save.error instanceof RequestError && save.error.detail?.message
            || 'Could not save tags. Try again.'}</Text>}
        </VStack>
      </LayoutContent>} />
  </Dialog>
}
