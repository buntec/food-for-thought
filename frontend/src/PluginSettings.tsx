// Dialog adapted from Astryx's DialogFormDialog, copyright Meta Platforms, Inc. and affiliates.
import { useLayoutEffect, useRef, useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { AlertDialog } from '@astryxdesign/core/AlertDialog'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Divider } from '@astryxdesign/core/Divider'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { Link } from '@astryxdesign/core/Link'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { Feed, PluginInfo, PluginUsage, RemoveRequest } from './api.generated'
import { FocusSection } from './FocusSection'
import { InstallPlugin, InstallPluginDialog } from './InstallPlugin'
import { PluginListDialog } from './PluginListDialog'
import { namedFeeds } from './management'
import { canCheckUpdate, diagnostic, refreshPlugins, removePlugin, usePlugins, validUses, visibleText } from './pluginInstall'
import { pluginProblems } from './pluginList'
import { RequestError } from './reading'

export function PluginSettings({ feeds }: { feeds: Feed[] }) {
  const [open, setOpen] = useState(false)
  return <VStack gap={4}>
    <Heading level={3}>Plugins</Heading>
    <HStack gap={2} wrap="wrap">
      <InstallPlugin feeds={feeds} />
      <Button label="Manage plugins…" onClick={() => setOpen(true)} />
    </HStack>
    <Dialog isOpen={open} onOpenChange={setOpen} purpose="form" width={540}>
      {open && <Inventory feeds={feeds} close={() => setOpen(false)} />}
    </Dialog>
  </VStack>
}

type Library = { byId: ReturnType<typeof namedFeeds>, edit: (feed: Feed | null) => void }

function Inventory({ feeds, close }: { feeds: Feed[], close: () => void }) {
  const client = useQueryClient()
  const inventory = usePlugins()
  const [editing, setEditing] = useState<Feed | null>()
  const [review, setReview] = useState<{ update?: string }>()
  // Astryx still shows the last question while the touch alert fades out.
  const [confirm, setConfirm] = useState<RemoveRequest>()
  const [confirmOpen, setConfirmOpen] = useState(false)
  const invalidated = useRef(false)
  const content = useRef<HTMLElement>(null)
  const alert = useRef<HTMLDialogElement>(null)
  // Once a live change invalidates a question, even undoing that change
  // requires fresh confirmation. fft checks silent changes at commit.
  useLayoutEffect(() => {
    if (!confirmOpen || !confirm) return
    const current = inventory.data?.find(plugin => plugin.name === confirm.name)
    if (inventory.error || current?.version !== confirm.version || current.feeds.length || current.remove_blocked !== null) {
      invalidated.current = true
    }
  }, [confirmOpen, confirm, inventory.data, inventory.error])
  const remove = useMutation({
    gcTime: 0, retry: false,
    mutationFn: async (request: RemoveRequest) => {
      if (invalidated.current) throw new Error('The plugin or its uses changed.')
      await removePlugin(request)
    },
    // A failed request can also mean the response was lost after deletion.
    onSettled: () => refreshPlugins(client, 'invalidate'),
  })
  function showTop() {
    content.current?.focus({ preventScroll: true })
    content.current?.scrollIntoView({ block: 'start' })
  }
  // A live update or an edit can remove the focused action or the launcher
  // of a nested dialog. Leave the usual focus restoration alone otherwise.
  function restoreFocus() {
    if (document.activeElement === document.body && content.current?.closest('dialog')?.open) showTop()
  }
  useLayoutEffect(restoreFocus, [inventory.data, inventory.error])
  function returnToList() {
    setReview(undefined)
    setEditing(undefined)
    remove.reset()
    requestAnimationFrame(restoreFocus)
  }
  const library = { byId: namedFeeds(feeds), edit: setEditing }
  const forget = confirm?.version.startsWith('record:')
  const removed = remove.variables
  const uses = remove.error instanceof RequestError ? remove.error.detail?.uses : undefined
  const plugins = !inventory.error && inventory.isFetchedAfterMount ? inventory.data : undefined
  return <Layout header={<DialogHeader title="Manage plugins" onOpenChange={close} />}
    content={<LayoutContent>
      <FocusSection gap={4} label="Manage plugins" ref={content}>
        {removed && remove.isSuccess && <Banner role="status" status="success" title={visibleText(removed.name)
          + (removed.version.startsWith('record:') ? ' install record forgotten.' : ' removed.')} />}
        {removed && remove.error && <Banner role="alert" status="error"
          title={'Couldn’t confirm removal of ' + visibleText(removed.name)}
          description={<Text color="inherit" wordBreak="break-word">{diagnostic(remove.error)} Check the current plugin and its uses before trying again.</Text>} />}
        {inventory.error ? <>
          <Banner role="alert" status="error" title="Couldn’t load plugins" description={diagnostic(inventory.error)} />
          {validUses(uses) && uses.length > 0 && <Uses uses={uses} library={library} />}
          <Button label="Try again" isLoading={inventory.isFetching} onClick={() => {
            showTop()
            void inventory.refetch()
          }} />
        </> : !plugins && <Text role="status">Loading plugins…</Text>}
        <HStack gap={2} wrap="wrap">
          <Button label="Install plugin" onClick={() => setReview({})} />
          <Button label="Plugins for every feed…" onClick={() => setEditing(null)} />
        </HStack>
        <Text>To edit plugin code, use a text editor. <Link isExternalLink hasUnderline
          href="https://github.com/buntec/food-for-thought/blob/main/docs/plugins.md">Plugin documentation</Link></Text>
        {plugins?.length === 0 && <Text>No plugins installed.</Text>}
        {plugins?.map(plugin => <Plugin key={plugin.name} plugin={plugin} library={library}
          check={() => setReview({ update: plugin.name })} confirm={request => {
            remove.reset()
            invalidated.current = false
            setConfirm(request)
            setConfirmOpen(true)
          }} />)}
        <HStack hAlign="end"><Button label="Done" onClick={close} /></HStack>
      </FocusSection>
      <PluginListDialog isOpen={editing !== undefined} feed={editing ?? null} feeds={feeds} onClose={returnToList} />
      {review && <InstallPluginDialog update={review.update} feeds={feeds} onClose={returnToList} />}
      <AlertDialog ref={alert} isOpen={confirmOpen} onOpenChange={open => {
        if (remove.isPending) return
        if (!open) alert.current?.addEventListener('close', restoreFocus, { once: true })
        setConfirmOpen(open)
      }}
        title={forget ? 'Forget install record?' : 'Remove plugin?'}
        description={confirm && forget
          ? 'Forget the install record for ' + visibleText(confirm.name) + '? Any symbolic link and its target stay in place. The linked plugin can then contact all hosts it declares, even after changes.'
          : 'Delete the plugin file for ' + visibleText(confirm?.name ?? '') + ' and its install record? You can’t undo this.'}
        actionLabel={forget ? 'Forget install record' : 'Remove'} isActionLoading={remove.isPending}
        onAction={() => {
          if (confirmOpen && confirm) remove.mutate(confirm, { onSettled: () => {
            // On touch screens the inventory stays inert through the fade out.
            alert.current?.addEventListener('close', showTop, { once: true })
            setConfirmOpen(false)
          } })
        }} />
    </LayoutContent>} />
}

function Uses({ uses, library }: { uses: PluginUsage[], library: Library }) {
  // Repeated steps lead to the same editor. Keep each link tied to its feed
  // even if a live update inserts another use before the focused one.
  const places = new Map<string, PluginUsage>()
  for (const use of uses) places.set(use.hook + ':' + use.id, use)
  return <VStack gap={2} hAlign="start">
    <Text weight="semibold">In use</Text>
    {[...places].map(([key, { id, global, hook, url }]) => {
      if (global) return <Link key={key} hasUnderline onClick={() => library.edit(null)}>Every feed</Link>
      const item = id === null ? undefined : library.byId.get(id)
      const label = (hook === 'fetch' ? 'Source for ' : 'Articles in ')
        + visibleText(item ? item.label : url || 'Feed ' + id)
      return item ? <Link key={key} hasUnderline onClick={() => library.edit(item.feed)}>{label}</Link>
        : <Text key={key}>{label}</Text>
    })}
    {uses.some(use => use.hook === 'transform') && <Text>To remove this plugin, first turn it off in each list above and save.</Text>}
    {uses.some(use => use.hook === 'fetch') && <Text>Source subscriptions stay in use until you unsubscribe. Removing a feed also deletes its articles.</Text>}
  </VStack>
}

function Plugin({ plugin, library, check, confirm }: {
  plugin: PluginInfo, library: Library, check: () => void, confirm: (request: RemoveRequest) => void,
}) {
  const { name: key, description, hooks, state, origin, version, approved_hosts, feeds, install_blocked, remove_blocked } = plugin
  const label = visibleText(key)
  const from = origin === 'file' ? 'Uploaded file' : origin ? visibleText(origin.url)
    : state === 'missing' || approved_hosts !== null ? 'Unknown' : 'Added outside the reader'
  const hosts = plugin.hosts.filter(host => !approved_hosts || approved_hosts.includes(host))
  const otherApprovals = approved_hosts?.filter(host => !plugin.hosts.includes(host)) ?? []
  const fields = Object.entries(plugin.fields)
  // Uses already explain why removal is blocked. Other restrictions can
  // differ, particularly when a linked file has a removable install record.
  const removal = feeds.length ? null : remove_blocked
  const problems = pluginProblems(plugin, id => library.byId.get(id)?.label ?? 'Feed ' + id)
  const action = version?.startsWith('record:') ? 'forget the install record' : 'remove'
  const removable = !feeds.length && remove_blocked === null && version
  return <VStack as="section" aria-label={label} gap={3}>
    <Divider />
    <VStack gap={1}>
      <Heading level={3} wordBreak="break-word">{label}</Heading>
      {description && <Text>{visibleText(description)}</Text>}
      {hooks.includes('fetch') && <Text>Provides feeds. Subscribe from the command line.</Text>}
      {hooks.includes('transform') && <Text>Changes articles.</Text>}
      <Text color="secondary">Origin · {from}</Text>
      {state === 'edited' && <Text>The file has changed since installation.</Text>}
      {state === 'missing' && <Text>Plugin file missing. {install_blocked === null
        ? 'Install it again to restore it.' : 'Restore it where it’s managed or make the plugin directory writable.'}</Text>}
      {plugin.api_version !== null && <Text>Allowed hosts · {hosts.length ? hosts.map(visibleText).join(', ') : 'None'}</Text>}
      {otherApprovals.length > 0 && <Text>Approved if declared · {otherApprovals.map(visibleText).join(', ')}</Text>}
    </VStack>
    {fields.length > 0 && <VStack gap={1}>
      <Text weight="semibold">Article fields</Text>
      {fields.map(([key, field]) =>
        <Text key={key}>{visibleText(field.label)} · {visibleText(key)} ({field.type})</Text>)}
    </VStack>}
    {problems.length > 0 && <VStack gap={1}>
      <Text weight="semibold">Problems</Text>
      {/* Text has no prop to keep line breaks, here and below. */}
      {problems.map(problem => <Text key={problem} wordBreak="break-word" style={{ whiteSpace: 'pre-wrap' }}>{visibleText(problem)}</Text>)}
    </VStack>}
    {feeds.length ? <Uses uses={feeds} library={library} /> : <Text color="secondary">No current uses.</Text>}
    {state === 'symlink' && <Text>Managed elsewhere, for example by Home Manager.</Text>}
    {install_blocked && <Text style={{ whiteSpace: 'pre-wrap' }}>Can’t update{removal === install_blocked && ' or ' + action} · {visibleText(install_blocked)}</Text>}
    {removal && removal !== install_blocked && <Text style={{ whiteSpace: 'pre-wrap' }}>Can’t {action} · {visibleText(removal)}</Text>}
    {(canCheckUpdate(plugin) || removable) && <HStack gap={2} wrap="wrap">
      {canCheckUpdate(plugin) && <Button label="Check for update" onClick={check} />}
      {removable && <Button label={version.startsWith('record:') ? 'Forget install record…' : 'Remove…'}
        onClick={() => confirm({ name: key, version })} />}
    </HStack>}
  </VStack>
}
