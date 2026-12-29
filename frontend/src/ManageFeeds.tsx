// Dialogs adapted from Astryx's DialogFormDialog, copyright Meta Platforms, Inc. and affiliates.
import { memo, useEffect, useRef, useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { AlertDialog } from '@astryxdesign/core/AlertDialog'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { Center } from '@astryxdesign/core/Center'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Divider } from '@astryxdesign/core/Divider'
import { DropdownMenu } from '@astryxdesign/core/DropdownMenu'
import { FormLayout } from '@astryxdesign/core/FormLayout'
import { Icon } from '@astryxdesign/core/Icon'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { ProgressBar } from '@astryxdesign/core/ProgressBar'
import { RadioList, RadioListItem } from '@astryxdesign/core/RadioList'
import { Selector } from '@astryxdesign/core/Selector'
import { Heading, Text } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import type { AddFeed, Choice, Feed, FeedSettings, FeedUrl, Folder, FolderId, FolderName, Subscription } from './api.generated'
import { FollowPage } from './FollowPage'
import { PluginListDialog } from './PluginListDialog'
import { InstallPlugin } from './InstallPlugin'
import { FolderForm, Transfer } from './ManageLibrary'
import { Address, Edit, FolderPlus, Plugins, Refresh as RefreshIcon, Remove, Retention } from './icons'
import { advice, every, explain, name, reload, trouble, type useRefresh } from './management'
import { RequestError, send } from './reading'
import { RetentionForm } from './Retention'
import { OpenOnPhone, TailscaleSettings } from './Tailscale'

export type Managing = { action: 'add' } | { action: 'css', url: string, folder: FolderChoice } | { action: 'edit' | 'url' | 'problem', feed: Feed } | { action: 'remove', feed: Feed }
  | { action: 'retention' | 'plugins', feed: Feed } | { action: 'settings' } | { action: 'phone' }
  | { action: 'folder', folder?: Folder } | { action: 'delete', folder: Folder } | { action: 'transfer' }
export type Manage = (managing: Managing) => void
type Refresh = ReturnType<typeof useRefresh>

export function Failure({ error }: { error: Error | null }) {
  if (!error) return null
  const { title, help } = explain(error)
  return <Banner role="alert" status="error" title={title} description={help} />
}

// Dialogs focus their title on opening, after a field's own autofocus.
export function useFirstField() {
  const ref = useRef<HTMLInputElement>(null)
  useEffect(() => {
    const frame = requestAnimationFrame(() => ref.current?.focus())
    return () => cancelAnimationFrame(frame)
  }, [])
  return ref
}

// Folder IDs are positive, so these can't clash.
const NONE = 'none'
const NEW = 'new'
export type FolderChoice = { value: string, name: string }

export function FolderFields({ folders, choice, onChange, isPending = false }: {
  folders: Folder[], choice: FolderChoice, onChange: (choice: FolderChoice) => void,
  /** A request already uses this choice, so a change would be ignored. */
  isPending?: boolean,
}) {
  return <>
    <Selector label="Folder" value={choice.value} onChange={value => onChange({ ...choice, value: value ?? NONE })} isDisabled={isPending}
      options={[
        { value: NONE, label: 'No folder' },
        ...folders.map(folder => ({ value: String(folder.id), label: folder.name })),
        { value: NEW, label: 'New folder…' },
      ]} />
    {choice.value === NEW && <TextInput label="Folder name" value={choice.name} isRequired isReadOnly={isPending}
      onChange={name => onChange({ ...choice, name })} />}
  </>
}

export const incomplete = (choice: FolderChoice) => choice.value === NEW && !choice.name.trim()

async function folderId({ value, name }: FolderChoice) {
  if (value === NEW) {
    return (await send<FolderId>('POST', 'folders', { name } satisfies FolderName)).id
  }
  return value === NONE ? null : Number(value)
}

/** Adds a feed, and creates a new folder only once there's a feed to put in it. */
export async function subscribe(feed: Omit<AddFeed, 'folder_id'>, folder: FolderChoice, signal: AbortSignal) {
  const folder_id = folder.value === NEW ? null : await folderId(folder)
  const result = await send<Subscription>('POST', 'feeds', { ...feed, folder_id } satisfies AddFeed, signal)
  let notice: string | undefined
  if (result.kind === 'subscribed') {
    if (!result.created) notice = 'You already follow this feed. Its settings are unchanged.'
    else if (folder.value === NEW) {
      try {
        await send('PUT', 'feeds/' + result.id, {
          custom_title: null, folder_id: await folderId(folder), fetch_interval_seconds: null,
        } satisfies FeedSettings)
      } catch {
        notice = 'The feed was added, but not to the new folder. Edit the feed to try again.'
      }
    }
  }
  return { result, notice }
}

/** Takes a feed or site address and offers a choice if the site has several feeds. */
function FindFeed({ action, initial = '', request, onFound, onClose, onPage, isReady = true, children }: {
  action: string, initial?: string, isReady?: boolean, children?: (isPending: boolean) => React.ReactNode,
  request: (url: string, signal: AbortSignal) => Promise<Subscription>,
  onFound: (id: number) => Promise<void>, onClose?: () => void,
  /** Offers to follow the page itself if it has no feed. */
  onPage?: (url: string) => void,
}) {
  const [url, setUrl] = useState(initial)
  const [choices, setChoices] = useState<Choice[]>([])
  const [selected, setSelected] = useState('')
  const field = useFirstField()
  const client = useQueryClient()
  const announce = useAnnounce()
  const controller = useRef<AbortController>(null)
  useEffect(() => () => controller.current?.abort(), [])
  const search = useMutation({
    mutationFn: (url: string) => {
      controller.current = new AbortController()
      return request(url, controller.current.signal)
    },
    onSuccess(result) {
      if (result.kind === 'subscribed') return onFound(result.id)
      announce(`This site has ${result.choices.length} feeds. Choose one.`)
      setChoices(result.choices)
      setSelected((result.choices.find(choice => !choice.error) ?? result.choices[0]).url)
    },
    // The server may have recorded a failed retry, or finished after a cancel.
    onError: () => { void reload(client, false) },
  })
  return <form onSubmit={event => {
    event.preventDefault()
    if (!url.trim() || !isReady || search.isPending) return
    search.mutate(choices.length ? selected : url.trim(), {
      // Skipped if this form has closed, so it can't close the next one.
      onSuccess: result => { if (result.kind === 'subscribed') onClose?.() },
    })
  }}>
    <VStack gap={4} hAlign="stretch">
      <Failure error={search.error} />
      <FormLayout>
        <TextInput label="Website or feed address" value={url} placeholder="example.org" ref={field}
          inputMode="url" autoCapitalize="none" hasAutoCorrect={false} hasSpellCheck={false}
          isReadOnly={search.isPending}
          onChange={value => { setUrl(value); setChoices([]); search.reset() }} />
        {choices.length > 0 && <RadioList label="Choose a feed" value={selected} onChange={setSelected}
          description={`This site has ${choices.length} feeds.`} isDisabled={search.isPending}>
          {choices.map(choice => <RadioListItem key={choice.url} value={choice.url}
            label={<Text wordBreak="break-word">{choice.title || choice.url}</Text>}
            description={<Text type="supporting" color="secondary" wordBreak="break-all">
              {choice.error ? advice(choice.error).title + ' · ' + choice.url : choice.url}
            </Text>} />)}
        </RadioList>}
        {children?.(search.isPending)}
      </FormLayout>
      {onPage && <HStack>
        <Button label="Follow a page without a feed" variant="secondary" size="sm" isDisabled={search.isPending} onClick={() => onPage(url.trim())} />
      </HStack>}
      <HStack gap={2} hAlign="end">
        {onClose && <Button label="Cancel" variant="secondary" onClick={onClose} />}
        <Button type="submit" variant="primary" label={choices.length ? action : 'Find feed'}
          isLoading={search.isPending} isDisabled={!url.trim() || !isReady} />
      </HStack>
    </VStack>
  </form>
}

function AddFeedForm({ folders, manage, onAdded, onClose }: {
  folders: Folder[], manage: Manage, onAdded: (notice?: string) => void, onClose?: () => void,
}) {
  const client = useQueryClient()
  const [folder, setFolder] = useState<FolderChoice>({ value: NONE, name: '' })
  const notice = useRef<string>(undefined)
  return <FindFeed action="Add feed" isReady={!incomplete(folder)} onClose={onClose}
    onPage={url => manage({ action: 'css', url, folder })}
    request={async (url, signal) => {
      const { result, notice: text } = await subscribe({ url }, folder, signal)
      notice.current = text
      return result
    }}
    onFound={async id => {
      await reload(client, false)
      location.hash = `feed-${id}/unread`
      onAdded(notice.current)
    }}>
    {isPending => <FolderFields folders={folders} choice={folder} onChange={setFolder} isPending={isPending} />}
  </FindFeed>
}

function ChangeAddress({ feed, onClose, onFixed }: { feed: Feed, onClose: () => void, onFixed: () => void }) {
  const client = useQueryClient()
  return <FindFeed action="Change address" initial={feed.url} onClose={onClose}
    request={(url, signal) => send('PUT', `feeds/${feed.id}/url`, { url } satisfies FeedUrl, signal)}
    onFound={async () => {
      onFixed()
      await reload(client, true)
    }}>
    {() => <Text color="secondary">The articles you already have stay, with their stars.</Text>}
  </FindFeed>
}

const intervals: [number, string][] = [
  [900, 'Every 15 minutes'], [1800, 'Every 30 minutes'], [3600, 'Every hour'], [10800, 'Every 3 hours'],
  [21600, 'Every 6 hours'], [43200, 'Every 12 hours'], [86400, 'Every day'], [604800, 'Every week'],
]

function EditFeed({ feed, folders, onClose }: { feed: Feed, folders: Folder[], onClose: () => void }) {
  const client = useQueryClient()
  const [title, setTitle] = useState(feed.custom_title ?? '')
  const [folder, setFolder] = useState<FolderChoice>({ value: String(feed.folder_id ?? NONE), name: '' })
  const [interval, setInterval] = useState(String(feed.fetch_interval_seconds ?? 'default'))
  const field = useFirstField()
  const custom = feed.fetch_interval_seconds
  const save = useMutation({
    mutationFn: async () => {
      const folder_id = await folderId(folder)
      await send('PUT', 'feeds/' + feed.id, {
        custom_title: title.trim() || null, folder_id,
        fetch_interval_seconds: interval === 'default' ? null : Number(interval),
      } satisfies FeedSettings)
      return folder_id !== feed.folder_id
    },
    onSuccess: moved => reload(client, moved),
  })
  return <form onSubmit={event => {
    event.preventDefault()
    if (!incomplete(folder) && !save.isPending) save.mutate(undefined, { onSuccess: onClose })
  }}>
    <VStack gap={4} hAlign="stretch">
      <Failure error={save.error} />
      <FormLayout>
        <TextInput label="Title" value={title} onChange={setTitle} ref={field}
          placeholder={feed.title ?? feed.url} description="Leave empty to use the publisher’s title." />
        <FolderFields folders={folders} choice={folder} onChange={setFolder} />
        <Selector label="Check for new articles" value={interval} onChange={value => setInterval(value ?? 'default')}
          options={[
            { value: 'default', label: 'Automatically (every hour)' },
            ...(custom && !intervals.some(([seconds]) => seconds === custom)
              ? [{ value: String(custom), label: every(custom) }] : []),
            ...intervals.map(([seconds, label]) => ({ value: String(seconds), label })),
          ]} />
      </FormLayout>
      <HStack gap={2} hAlign="end">
        <Button label="Cancel" variant="secondary" onClick={onClose} />
        <Button type="submit" label="Save" variant="primary" isLoading={save.isPending} isDisabled={incomplete(folder)} />
      </HStack>
    </VStack>
  </form>
}

function formTitle(form: Managing, explained?: Feed) {
  switch (form.action) {
    case 'retention': return 'Entry retention'
    case 'settings': return 'Settings'
    case 'phone': return 'Open on phone'
    case 'add': return 'Add a feed'
    case 'css': return 'Follow a page'
    case 'edit': return 'Edit feed'
    case 'url': return 'Change feed address'
    case 'folder': return form.folder ? 'Edit folder' : 'New folder'
    case 'transfer': return 'Import and export'
    default: return explained ? trouble(explained)?.title ?? 'This feed works again' : 'You no longer follow this feed'
  }
}

/** Deletes something that may already have been removed elsewhere. */
async function discard(path: string) {
  try {
    await send('DELETE', path)
  } catch (error) {
    if (!(error instanceof RequestError && error.status === 404)) throw error
  }
}

export function ManageDialogs({ managing, manage, feeds, refresh, folders, onClose, onAdded, onRemoved, onFolderDeleted, onFixed }: {
  managing: Managing | null, manage: Manage, feeds: Feed[], refresh: Refresh, folders: Folder[], onClose: () => void,
  onAdded: (notice?: string) => void, onRemoved: (feed: Feed) => void, onFolderDeleted: (folder: Folder) => void,
  /** The last refresh result may complain about a feed that has changed since. */
  onFixed: () => void,
}) {
  const client = useQueryClient()
  const remove = useMutation({
    mutationFn: (feed: Feed) => discard('feeds/' + feed.id),
    onSuccess: async (_, feed) => {
      onRemoved(feed)
      onFixed()
      await reload(client, true)
    },
  })
  const removeFolder = useMutation({
    mutationFn: (folder: Folder) => discard('folders/' + folder.id),
    onSuccess: async (_, folder) => {
      onFolderDeleted(folder)
      await reload(client, true)
    },
  })
  function close() {
    if (remove.isPending || removeFolder.isPending) return
    remove.reset()
    removeFolder.reset()
    onClose()
  }
  const plugins = managing?.action === 'plugins' ? managing.feed : null
  const removing = managing?.action === 'remove' ? managing.feed : null
  const deleting = managing?.action === 'delete' ? managing.folder : null
  const form = managing && !plugins && managing.action !== 'remove' && managing.action !== 'delete' ? managing : null
  // Unlike a form, an explanation follows the feed's current state.
  const explained = form?.action === 'problem' ? feeds.find(feed => feed.id === form.feed.id) : undefined
  return <>
    <PluginListDialog isOpen={!!plugins} feed={plugins} feeds={feeds} onClose={close} />
    <Dialog isOpen={!!form} onOpenChange={open => { if (!open) close() }}
      purpose={form?.action === 'problem' || form?.action === 'phone' ? 'info' : 'form'} width={480}>
      {form && <Layout header={<DialogHeader onOpenChange={close}
        title={formTitle(form, explained)}
        subtitle={'feed' in form && form.feed ? name(form.feed) : undefined} />}
        content={<LayoutContent>
          {form.action === 'add' ? <AddFeedForm folders={folders} manage={manage} onAdded={onAdded} onClose={close} />
            : form.action === 'css' ? <FollowPage url={form.url} folder={form.folder} folders={folders} onAdded={onAdded} onClose={close} />
            : form.action === 'retention' ? <RetentionForm feed={form.feed.id} close={close} />
            : form.action === 'phone' ? <OpenOnPhone />
            : form.action === 'settings' ? <VStack gap={6} hAlign="stretch">
              <TailscaleSettings openPhone={() => manage({ action: 'phone' })} />
              <Divider />
              <VStack gap={4} hAlign="start">
                <Heading level={3}>Plugins</Heading>
                <InstallPlugin feeds={feeds} />
              </VStack>
              <Divider />
              <VStack gap={4} hAlign="stretch">
                <Heading level={3}>Entry retention</Heading>
                <RetentionForm feed={null} close={close} />
              </VStack>
            </VStack>
            : form.action === 'edit' ? <EditFeed feed={form.feed} folders={folders} onClose={close} />
              : form.action === 'url' ? <ChangeAddress feed={form.feed} onClose={close} onFixed={onFixed} />
                : form.action === 'folder' ? <FolderForm folder={form.folder} folders={folders} feeds={feeds} onClose={close} />
                : form.action === 'transfer' ? <Transfer feeds={feeds} folders={folders} onClose={close} />
                : explained && <VStack gap={4}>
                  <TroubleDetails feed={explained} hasHelp />
                  {trouble(explained) && <TroubleActions feed={explained} manage={manage} refresh={refresh} />}
                </VStack>}
        </LayoutContent>} />}
    </Dialog>
    <AlertDialog isOpen={!!removing} onOpenChange={open => { if (!open) close() }}
      title={removing ? `Remove ${name(removing)}?` : 'Remove feed?'}
      description={remove.error ? `Couldn’t remove the feed. ${explain(remove.error).help}`
        : 'This also deletes its articles from fft, including starred ones. You can’t undo this.'}
      actionLabel="Remove" isActionLoading={remove.isPending}
      onAction={() => { if (removing) remove.mutate(removing, { onSuccess: onClose }) }} />
    <AlertDialog isOpen={!!deleting} onOpenChange={open => { if (!open) close() }}
      title={deleting ? `Delete ${deleting.name}?` : 'Delete folder?'}
      description={removeFolder.error ? `Couldn’t delete the folder. ${explain(removeFolder.error).help}`
        : 'Its feeds and their articles stay. The feeds are then in no folder.'}
      actionLabel="Delete" isActionLoading={removeFolder.isPending}
      onAction={() => { if (deleting) removeFolder.mutate(deleting, { onSuccess: onClose }) }} />
  </>
}

// There is one for each feed, and App renders on every navigation.
export const FeedMenu = memo(function FeedMenu({ feed, manage, refresh, isBusy, isRefreshing }: {
  feed: Feed, manage: Manage, refresh: (feed: Feed) => void, isBusy: boolean, isRefreshing: boolean,
}) {
  return <DropdownMenu alignment="end" hasChevron={false}
    button={{
      label: 'Actions for ' + name(feed), isIconOnly: true, variant: 'ghost', size: 'sm',
      tooltip: 'Actions for ' + name(feed), icon: <Icon icon="moreHorizontal" />, isLoading: isRefreshing,
    }}
    items={[
      { label: 'Refresh', icon: RefreshIcon, isDisabled: isBusy, onClick: () => refresh(feed) },
      { label: 'Edit…', icon: Edit, onClick: () => manage({ action: 'edit', feed }) },
      { label: 'Plugins…', icon: Plugins, onClick: () => manage({ action: 'plugins', feed }) },
      { label: 'Retention…', icon: Retention, onClick: () => manage({ action: 'retention', feed }) },
      // The address of a plugin or page belongs to its options.
      ...(feed.source === 'feed' ? [{ label: 'Change address…', icon: Address, onClick: () => manage({ action: 'url', feed }) }] : []),
      { label: 'Remove…', icon: Remove, variant: 'destructive' as const, onClick: () => manage({ action: 'remove', feed }) },
    ]} />
})

function TroubleDetails({ feed, hasHelp = false }: { feed: Feed, hasHelp?: boolean }) {
  const problem = trouble(feed)
  const updated = feed.last_success_at
    ? 'Last updated ' + new Date(feed.last_success_at * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
    : 'Never updated'
  return <VStack gap={1}>
    {hasHelp && problem && <Text>{problem.help}</Text>}
    <Text wordBreak="break-word">{feed.url}</Text>
    {feed.last_error && <Text color="secondary" wordBreak="break-word">{feed.last_error}</Text>}
    <Text color="secondary">{updated}</Text>
  </VStack>
}

function TroubleActions({ feed, manage, refresh }: { feed: Feed, manage: Manage, refresh: Refresh }) {
  return <HStack gap={2} wrap="wrap">
    <Button size="sm" variant="secondary" label="Retry" icon={<Icon icon={RefreshIcon} />} isLoading={refresh.has(feed)}
      isDisabled={refresh.isPending && !refresh.has(feed)} onClick={() => refresh.one(feed)} />
    {feed.source === 'feed' && <Button size="sm" variant="secondary" label="Change address" icon={<Icon icon={Address} />}
      onClick={() => manage({ action: 'url', feed })} />}
    <Button size="sm" variant="ghost" label="Remove feed" icon={<Icon icon={Remove} />} onClick={() => manage({ action: 'remove', feed })} />
  </HStack>
}

/** Says what is wrong with a feed and what the user can do about it. */
export function Trouble({ feed, manage, refresh }: { feed: Feed, manage: Manage, refresh: Refresh }) {
  const problem = trouble(feed)
  if (!problem) return null
  return <section aria-label={'Problem with ' + name(feed)}>
    <VStack gap={2}>
      <Banner status="warning" container="card" title={name(feed) + ': ' + problem.title} description={problem.help}
        collapsible={{ defaultIsOpen: false }}>
        <TroubleDetails feed={feed} />
      </Banner>
      <TroubleActions feed={feed} manage={manage} refresh={refresh} />
    </VStack>
  </section>
}

export function RefreshStatus({ refresh, onShow, onDismiss }: {
  refresh: Refresh, onShow?: () => void, onDismiss: () => void,
}) {
  return <VStack gap={2}>
    {refresh.isPending && <ProgressBar label="Refreshing" value={refresh.done} max={refresh.total}
      hasValueLabel formatValueLabel={(value, max) => `${value} of ${max}`} />}
    <VStack role="status">{refresh.summary && <Text size="sm">{refresh.summary}</Text>}</VStack>
    {refresh.summary && <HStack gap={2}>
      {onShow && <Button size="sm" variant="secondary" label="Show" onClick={onShow} />}
      <Button size="sm" variant="ghost" label="Dismiss" onClick={onDismiss} />
    </HStack>}
  </VStack>
}

export function Welcome({ folders, manage, onAdded }: { folders: Folder[], manage: Manage, onAdded: (notice?: string) => void }) {
  return <Center axis="both" padding={6} style={{ minHeight: '100%' }}>
    <VStack gap={4} hAlign="stretch" style={{ width: '100%', maxWidth: '25rem' }}>
      <Heading level={1}>Add your first feed</Heading>
      <Text>Follow a blog, news site or podcast, and its new articles show up here.
        Enter its address and fft looks for the feed.</Text>
      <AddFeedForm folders={folders} manage={manage} onAdded={onAdded} />
      <Text color="secondary">Coming from another reader? Export your feeds there as OPML, then import the file here.</Text>
      <HStack gap={2} wrap="wrap">
        <Button label="Import feeds" icon={<Icon icon="upload" />} variant="secondary" onClick={() => manage({ action: 'transfer' })} />
        <Button label="New folder" icon={<Icon icon={FolderPlus} />} variant="secondary" onClick={() => manage({ action: 'folder' })} />
      </HStack>
    </VStack>
  </Center>
}
