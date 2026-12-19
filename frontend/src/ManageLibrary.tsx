import { memo, useEffect, useRef, useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { Collapsible } from '@astryxdesign/core/Collapsible'
import { DropdownMenu } from '@astryxdesign/core/DropdownMenu'
import { FileInput } from '@astryxdesign/core/FileInput'
import { FormLayout } from '@astryxdesign/core/FormLayout'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { Icon } from '@astryxdesign/core/Icon'
import { HStack, VStack } from '@astryxdesign/core/Layout'
import { List, ListItem } from '@astryxdesign/core/List'
import { MultiSelector } from '@astryxdesign/core/MultiSelector'
import { Heading, Text } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import type { Feed, Folder, FolderFeeds, FolderId, FolderName, ImportReport, InvalidFeed } from './api.generated'
import { Failure, useFirstField, type Manage } from './ManageFeeds'
import { Download, Edit, Remove } from './icons'
import { name, plural, reload } from './management'
import { api, RequestError, send } from './reading'

/** Creates or changes a folder, including which feeds are in it. */
export function FolderForm({ folder, folders, feeds, onClose }: {
  folder?: Folder, folders: Folder[], feeds: Feed[], onClose: () => void,
}) {
  const client = useQueryClient()
  const field = useFirstField()
  const [title, setTitle] = useState(folder?.name ?? '')
  // What this form started with or has saved since. Only differences from it are the user's. The
  // current library may also have changes from elsewhere, and a retry follows a partial save.
  const [saved, setSaved] = useState(() => ({
    id: folder?.id, name: folder?.name,
    members: feeds.filter(feed => folder && feed.folder_id === folder.id).map(feed => String(feed.id)),
  }))
  const [members, setMembers] = useState(saved.members)
  const { id } = saved
  const wanted = title.trim()
  const save = useMutation({
    mutationFn: async () => {
      const body: FolderName = { name: wanted }
      const target = id ?? (await send<FolderId>('POST', 'folders', body)).id
      if (id !== undefined && wanted !== saved.name) await send('PUT', 'folders/' + id, body)
      setSaved(current => ({ ...current, id: target, name: wanted }))
      const add = members.filter(feed => !saved.members.includes(feed)).map(Number)
      const remove = saved.members.filter(feed => !members.includes(feed)).map(Number)
      if (!add.length && !remove.length) return false
      await send('POST', `folders/${target}/feeds`, { add, remove } satisfies FolderFeeds)
      return true
    },
    onSuccess: moved => reload(client, moved),
    // The name may have been saved.
    onError: () => { void reload(client, false) },
  })
  const isTaken = wanted !== saved.name && (folders.some(item => item.name === wanted && item.id !== id)
    || (save.error instanceof RequestError && save.error.detail?.code === 'conflict'))
  const isReady = !!wanted && !isTaken
  const names = new Map(folders.map(item => [item.id, item.name]))
  return <form onSubmit={event => {
    event.preventDefault()
    if (isReady && !save.isPending) save.mutate(undefined, { onSuccess: onClose })
  }}>
    <VStack gap={4} hAlign="stretch">
      <Failure error={isTaken ? null : save.error} />
      <FormLayout>
        <TextInput label="Name" value={title} ref={field} isRequired isReadOnly={save.isPending}
          onChange={value => { setTitle(value); save.reset() }}
          status={isTaken && !save.isPending ? { type: 'error', message: 'There’s already a folder with this name.' } : undefined} />
        {feeds.length > 0 && <MultiSelector label="Feeds" value={members} onChange={setMembers} hasSearch
          searchPlaceholder="Search feeds" placeholder="No feeds" presentation="adaptive" isReadOnly={save.isPending}
          description="Each feed is in one folder at most. Choosing it here moves it."
          formatValue={items => plural(items.length, 'feed')}
          options={feeds.map(feed => {
            const other = feed.folder_id !== id && feed.folder_id !== null && names.get(feed.folder_id)
            return { value: String(feed.id), label: name(feed) + (other ? ` (in ${other})` : '') }
          })} />}
      </FormLayout>
      <HStack gap={2} hAlign="end">
        <Button label="Cancel" variant="secondary" onClick={onClose} />
        <Button type="submit" label={folder ? 'Save' : 'Create folder'} variant="primary"
          isLoading={save.isPending} isDisabled={!isReady} />
      </HStack>
    </VStack>
  </form>
}

// As for feeds, there is one for each folder.
export const FolderMenu = memo(function FolderMenu({ folder, manage }: { folder: Folder, manage: Manage }) {
  return <DropdownMenu alignment="end" hasChevron={false}
    button={{
      label: 'Actions for folder ' + folder.name, isIconOnly: true, variant: 'ghost', size: 'sm',
      tooltip: 'Actions for folder ' + folder.name, icon: <Icon icon="moreHorizontal" />,
    }}
    items={[
      { label: 'Edit…', icon: Edit, onClick: () => manage({ action: 'folder', folder }) },
      { label: 'Delete…', icon: Remove, variant: 'destructive', onClick: () => manage({ action: 'delete', folder }) },
    ]} />
})

// The server's limit.
const MAX_FILE = 16 * 1024 * 1024

export function Transfer({ feeds, folders, onClose }: { feeds: Feed[], folders: Folder[], onClose: () => void }) {
  const client = useQueryClient()
  const announce = useAnnounce()
  const [file, setFile] = useState<File | null>(null)
  const load = useMutation({
    mutationFn: (body: File) => api<ImportReport>('opml', { method: 'POST', body }),
    onSuccess: report => {
      announce(summarize(report))
      return reload(client, false)
    },
  })
  if (load.isSuccess) return <Report report={load.data} onClose={onClose} />
  return <VStack gap={6} hAlign="stretch">
    <form aria-label="Import" onSubmit={event => {
      event.preventDefault()
      if (file && !load.isPending) load.mutate(file)
    }}>
      <VStack gap={4} hAlign="stretch">
        <Heading level={3}>Import</Heading>
        <Failure error={load.error} />
        {/* Phones may not offer .opml files if this only accepted some types. */}
        <FileInput label="OPML file" value={file} maxSize={MAX_FILE} isDisabled={load.isPending}
          description="Export it from your other reader. Feeds you already follow stay as they are."
          onChange={value => { setFile(value as File | null); load.reset() }} />
        <HStack hAlign="end">
          <Button type="submit" variant="primary" label="Import" icon={<Icon icon="upload" />} isLoading={load.isPending} isDisabled={!file} />
        </HStack>
      </VStack>
    </form>
    {(feeds.length > 0 || folders.length > 0) && <VStack gap={4} hAlign="stretch">
      <Heading level={3}>Export</Heading>
      <Text color="secondary">Save your feeds and folders as OPML, for another reader or as a backup.</Text>
      {feeds.some(feed => feed.source !== 'feed') && <Text color="secondary">
        Feeds made with CSS selectors or plugins are included, but only fft can import them.
        Their plugin options are in the file too, so check it for private keys before sharing it.</Text>}
      <HStack hAlign="end">
        {/* A plain download, as apps on the home screen can't save files made by scripts. */}
        <Button label="Export" icon={<Icon icon={Download} />} variant="secondary" href="/api/opml" {...{ download: 'food-for-thought.opml' }} />
      </HStack>
    </VStack>}
  </VStack>
}

function summarize({ added, skipped, invalid }: ImportReport) {
  return [
    (added.length ? plural(added.length, 'feed') : 'No feeds') + ' added.',
    skipped.length && `${skipped.length} skipped, as you already follow ${skipped.length === 1 ? 'it' : 'them'}.`,
    invalid.length && `${invalid.length} couldn’t be imported.`,
  ].filter(Boolean).join(' ')
}

function where({ outline, line, reason }: InvalidFeed) {
  return [reason, `line ${line}`, outline !== null && `outline ${outline}`].filter(Boolean).join(' · ')
}

function Report({ report, onClose }: { report: ImportReport, onClose: () => void }) {
  const done = useRef<HTMLButtonElement>(null)
  // The button that had the focus is gone.
  useEffect(() => done.current?.focus(), [])
  const { added, skipped, invalid } = report
  const urls = (label: string, items: string[]) => items.length > 0
    && <Collapsible defaultIsOpen={false} trigger={`${label} (${items.length})`}>
      <List>
        {items.map((url, i) => <ListItem key={i} label={<Text wordBreak="break-word">{url}</Text>} />)}
      </List>
    </Collapsible>
  return <VStack gap={4} hAlign="stretch">
    <Banner status={invalid.length ? 'warning' : 'success'} title={summarize(report)}
      description={added.length ? 'fft fetches their articles now, about one feed per second.' : undefined} />
    {invalid.length > 0 && <Collapsible trigger={`Not imported (${invalid.length})`}>
      <List>
        {invalid.map((issue, i) => <ListItem key={i}
          label={<Text wordBreak="break-word">{issue.title ?? 'Untitled'}</Text>}
          description={<Text type="supporting" color="secondary">{where(issue)}</Text>} />)}
      </List>
    </Collapsible>}
    {urls('Added', added)}
    {urls('Skipped', skipped)}
    <HStack hAlign="end"><Button ref={done} label="Done" variant="primary" onClick={onClose} /></HStack>
  </VStack>
}
