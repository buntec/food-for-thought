// Dialog adapted from Astryx's DialogFormDialog, copyright Meta Platforms, Inc. and affiliates.
import { useCallback, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type Ref } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { AlertDialog } from '@astryxdesign/core/AlertDialog'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { CheckboxInput } from '@astryxdesign/core/CheckboxInput'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Divider } from '@astryxdesign/core/Divider'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { Icon } from '@astryxdesign/core/Icon'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { Heading, Text } from '@astryxdesign/core/Text'
import { TextArea } from '@astryxdesign/core/TextArea'
import { TextInput } from '@astryxdesign/core/TextInput'
import type { Feed, PluginInfo, Transform } from './api.generated'
import { FocusSection } from './FocusSection'
import { InstallPluginDialog } from './InstallPlugin'
import { StoredArticles } from './StoredArticles'
import { syncLibrary } from './live'
import { namedFeeds, name } from './management'
import { diagnostic, readPlugins, refreshPlugins, usePlugins, visibleText } from './pluginInstall'
import {
  assignment, changedFields, changeOption, initialValue, move, newRow, optionKind, pluginProblems, rejectedRow, removedPlugins,
  rowsFor, validNumber, type Draft, type Row,
} from './pluginList'
import { entryPage, limited, readTransforms, RequestError, saveTransforms, type TransformList } from './reading'

function useTransforms(feed: number | null) {
  return useQuery({
    queryKey: ['transforms', feed], queryFn: ({ signal }) => readTransforms(feed, signal),
    gcTime: 0, structuralSharing: false,
  })
}

type Warning = { turnOff: boolean, description: string }

// Ingestion can add stored fields and manual file changes can remove declarations
// without changing the assignment revision. Check at Save, including on confirmation.
async function lossWarning({ original, rows }: Draft, globals: Transform[], source?: string) {
  const feed = original.feed
  const page = feed === null ? null : await entryPage({ feed_id: feed, limit: 1 })
  const catalog = page?.field_definitions ?? {}
  if ((feed !== null && !Array.isArray(page?.entries)) || typeof catalog !== 'object' || Array.isArray(catalog)
    || Object.values(catalog).some(field => typeof field?.type !== 'string')) {
    throw new Error('Couldn’t check stored fields.')
  }
  const removed = removedPlugins(original, rows, globals, catalog, source)
  const changed = rows.length && Object.keys(catalog).length
    ? changedFields(catalog, await readPlugins(limited()), rows) : []
  if (!removed.length && !changed.length) return
  const description = [
    removed.length && `Turning off ${removed.map(visibleText).join(', ')} deletes any stored field values ${feed !== null ? 'on this feed' : 'on feeds with no other use of the plugin'}.`,
    changed.length && `The plugin changed. Saving deletes any stored values for ${changed.map(visibleText).join(', ')}.`,
    'You can’t undo this.',
  ].filter(Boolean).join(' ')
  return { turnOff: removed.length > 0, description }
}

type Props = { feed: Feed | null, feeds: Feed[], onClose: () => void }

/** Keep Dialog mounted so Astryx can restore focus. Only the open editor
 * holds options and subscribes to queries. A null feed edits the global list. */
export function PluginListDialog({ isOpen, ...props }: Props & { isOpen: boolean }) {
  const requestClose = useRef<() => void>(null)
  return <Dialog isOpen={isOpen} purpose="form" width={540}
    onOpenChange={open => { if (!open) requestClose.current?.() }}>
    {isOpen && <Editor {...props} ref={requestClose} />}
  </Dialog>
}

function Editor({ feed, feeds, onClose, ref }: Props & { ref: Ref<() => void> }) {
  const client = useQueryClient()
  const list = useTransforms(feed?.id ?? null)
  const global = useTransforms(null)
  const inventory = usePlugins()
  const [draft, setDraft] = useState<Draft>()
  const [compared, setCompared] = useState<TransformList>()
  const [conflict, setConflict] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [installed, setInstalled] = useState<string>()
  const [confirm, setConfirm] = useState<'discard' | Warning>()
  const content = useRef<HTMLElement>(null)
  const title = feed ? 'Plugins' : 'Plugins for every feed'
  const subtitle = useMemo(() => feed ? visibleText(namedFeeds(feeds).get(feed.id)?.label ?? name(feed)) : undefined, [feed, feeds])

  // Live updates can replace the queries at any time. Only the explicit comparison
  // can supply a different revision for a deliberate replacement.
  const original = draft?.original ?? list.data
  const target = compared ?? original
  const globals = feed ? global.data?.steps ?? [] : []
  // Only rely on a global use to protect values if both reads agree on the revision.
  const protectedBy = global.data?.revision === target?.revision ? globals : []
  const stale = conflict || (!!draft && target?.revision !== list.data?.revision)
  const error = list.error ?? global.error ?? inventory.error
  const refresh = useMutation({
    gcTime: 0,
    mutationFn: async (compare: boolean) => {
      const [current] = await Promise.all([
        list.refetch(), feed && global.refetch(), inventory.refetch(),
      ])
      if (compare && current.isSuccess) {
        setCompared(current.data)
        setConflict(false)
      }
    },
  })
  const save = useMutation({
    gcTime: 0, retry: false,
    mutationFn: async (edit: Draft & { approved?: string }) => {
      const warning = await lossWarning(edit, protectedBy, feed?.source)
      if (warning && warning.description !== edit.approved) return warning
      await saveTransforms(edit.original, edit.rows.map(assignment), limited())
    },
    onSuccess: async warning => {
      if (warning) {
        setConfirm(warning)
        return
      }
      setDraft(undefined)
      setCompared(undefined)
      setInstalled(undefined)
      syncLibrary(client, ['lists'])
      await Promise.all([
        client.resetQueries({ queryKey: ['transforms'] }),
        refreshPlugins(client, 'invalidate'),
      ])
    },
    onError: error => {
      if (error instanceof RequestError && error.status === 409) {
        setCompared(undefined)
        setConflict(true)
      }
    },
  })
  const saved = save.isSuccess && !save.data
  const busy = save.isPending || refresh.isPending
  function close() {
    if (save.isPending) return
    if (draft) setConfirm('discard')
    else onClose()
  }
  useImperativeHandle(ref, () => close)
  function edit(rows: Row[]) {
    if (original && !busy) {
      setInstalled(undefined)
      setDraft({ original, rows })
      if (save.error || save.isSuccess) save.reset()
    }
  }
  const rows = draft?.rows ?? (original ? rowsFor(original) : [])
  const warning = confirm === 'discard' ? undefined : confirm
  const detail = save.error instanceof RequestError ? save.error.detail?.message : undefined
  const message = typeof detail === 'string' ? visibleText(detail) : save.error ? diagnostic(save.error) : ''
  const rejected = rejectedRow(message, rows)
  function submit() {
    setConfirm(undefined)
    if (draft && target && !busy && !stale && !error) save.mutate({ original: target, rows, approved: warning?.description })
  }

  function showTop() {
    content.current?.focus({ preventScroll: true })
    content.current?.scrollIntoView({ block: 'start' })
  }
  // Until the first edit a live reorder can reuse the focused input for a
  // different assignment. Make the reader choose again before typing into it.
  const previous = useRef(original)
  useLayoutEffect(() => {
    const before = previous.current
    previous.current = original
    if (!before || !original || before.revision === original.revision) return
    const row = content.current?.querySelector<HTMLElement>('[data-assignment]:focus-within')
    if (row) {
      const index = Number(row.dataset.assignment)
      if (JSON.stringify(before.steps[index]) !== JSON.stringify(original.steps[index])) row.focus()
    } else if (document.activeElement === document.body) showTop()
  }, [original])
  useEffect(() => {
    if (saved || (save.error && !rejected)) showTop()
  }, [saved, save.error, rejected])
  useEffect(() => {
    if (compared || installed) showTop()
  }, [compared, installed])

  const invalid = rows.some(row => Object.values(row.numbers).some(text => !validNumber(text)))
  // Settings keeps its inventory mounted behind this dialog. A manual file
  // edit can make that cached declaration stale without changing the revision.
  const ready = original && global.data && inventory.isFetchedAfterMount && inventory.data && (draft || !inventory.error)
  return <Layout header={<DialogHeader title={title} subtitle={subtitle}
      onOpenChange={save.isPending ? undefined : close} />}
      content={<LayoutContent>
        <FocusSection gap={4} hAlign="stretch" ref={content} label={title}>
          {error && <>
            <Banner role="alert" status="error" title="Couldn’t load plugins" description={diagnostic(error)} />
            <Button label="Try again" isLoading={refresh.isPending} onClick={() => {
              showTop()
              refresh.mutate(false)
            }} />
          </>}
          {!ready && !error && <Text role="status">Loading plugins…</Text>}
          {saved && <Banner role="status" status="success" title="Plugins saved" />}
          {feed && !draft && list.data && global.data && inventory.isFetchedAfterMount && inventory.data &&
            <StoredArticles key={feed.id} feedId={feed.id} subtitle={subtitle} list={list.data} global={global.data} plugins={inventory.data}
              disabled={busy || !!error || list.isFetching || global.isFetching || inventory.isFetching}
              reload={() => refresh.mutate(false)} showTop={showTop} />}
          {stale && !save.isPending ? <>
            <Banner role="alert" status="warning" title="The plugin list changed"
              description="Someone saved a list or changed an installed plugin. Your edits are still here. Compare them with the saved list before replacing it." />
            <Button label="Reload and compare" isLoading={refresh.isPending} onClick={() => {
              save.reset()
              refresh.mutate(true)
            }} />
          </> : compared && !save.isPending && <>
            <Heading level={3}>Saved list</Heading>
            <Text>Compare the saved order and options with your draft below. Replacing the list discards any saved changes missing from your draft.</Text>
            {!compared.steps.length && <Text>No plugins in the saved list.</Text>}
            {/* Text has no prop to keep line breaks, here and below. */}
            {compared.steps.map(({ name, config }, index) => <VStack key={index} gap={1}>
              <Text weight="semibold" wordBreak="break-word">{index + 1}. {visibleText(name)}</Text>
              {Object.entries(config ?? {}).map(([key, value]) =>
                <Text type="code" wordBreak="break-word" style={{ whiteSpace: 'pre-wrap' }} key={key}>{visibleText(key)} = {visibleText(JSON.stringify(value))}</Text>)}
            </VStack>)}
            <Button label="Discard my edits" onClick={() => {
              setDraft(undefined)
              setCompared(undefined)
              save.reset()
              showTop()
            }} />
            <Divider />
          </>}
          {save.error && !conflict && !rejected &&
            <Banner role="alert" status="error" title="Couldn’t save plugins" description={message} />}
          {ready && <PluginList rows={rows} globals={globals} plugins={inventory.data} feed={feed?.id ?? null} showTop={showTop}
            installed={installed} disabled={busy} comparing={!!compared} edit={edit}
            rejected={rejected} message={message} install={() => setInstalling(true)} />}
          {draft && <>
            <Divider />
            <Text>Plugins run only on new articles and articles the publisher changes. A plugin can permanently drop articles. Turning one off can delete its stored field values.</Text>
            {!feed && <Text>Saving updates fields across every feed. If a plugin removed a field or changed its type, any stored values for that field will be deleted.</Text>}
            {invalid &&
              <Text role="alert">Enter a number for each enabled numeric option.</Text>}
          </>}
          <HStack gap={2} hAlign="end" wrap="wrap">
            <Button label={draft ? 'Cancel' : 'Done'} isDisabled={save.isPending} onClick={close} />
            {draft && stale && !save.isPending && <Button label="Review changes" onClick={showTop} />}
            {draft && !stale && <Button label={compared ? 'Replace saved list' : 'Save'} variant="primary"
              isLoading={save.isPending} isDisabled={busy || !!error || !ready || invalid}
              onClick={submit} />}
          </HStack>
        </FocusSection>
        {installing && <InstallPluginDialog feeds={feeds} onClose={plugin => {
          setInstalling(false)
          if (plugin) {
            save.reset()
            setInstalled(plugin)
            refresh.mutate(false)
          }
        }} />}
        <AlertDialog isOpen={confirm === 'discard'} onOpenChange={open => { if (!open) setConfirm(undefined) }}
          title="Discard your edits?" description="Your changes to the list and options will be lost."
          actionLabel="Discard" onAction={onClose} />
        <AlertDialog isOpen={!!warning} onOpenChange={open => { if (!open) setConfirm(undefined) }}
          title={warning?.turnOff ? 'Turn off plugins and save?' : 'Delete stored field values?'}
          actionLabel={warning?.turnOff ? 'Turn off and save' : 'Delete values and save'} onAction={submit}
          description={warning?.description ?? ''} />
      </LayoutContent>} />
}

function Details({ plugin, problems }: { plugin?: PluginInfo, problems: string[] }) {
  if (!plugin) return <Text>Plugin missing. Install it again or remove it from the list.</Text>
  const fields = Object.values(plugin.fields)
  return <>
    {plugin.description && <Text wordBreak="break-word">{visibleText(plugin.description)}</Text>}
    {fields.length > 0 && <Text color="secondary" wordBreak="break-word">Article fields · {fields.map(field => visibleText(field.label)).join(', ')}</Text>}
    {!plugin.hooks.includes('transform') && <Text>{plugin.state === 'missing' ? 'Plugin missing.'
      : plugin.api_version === null ? 'Plugin unavailable.' : 'This version can’t change articles.'}</Text>}
    {problems.map((problem, i) => <Text key={i} color="secondary" wordBreak="break-word" style={{ whiteSpace: 'pre-wrap' }}>{visibleText(problem)}</Text>)}
  </>
}

type ListProps = {
  rows: Row[], globals: Transform[], plugins: PluginInfo[], feed: number | null, showTop: () => void, installed?: string,
  disabled: boolean, comparing: boolean, edit: (rows: Row[]) => void, rejected?: Row, message: string, install: () => void,
}

function PluginList({ rows, globals, plugins, feed, showTop, installed, disabled, comparing, edit, rejected, message, install }: ListProps) {
  const allFeeds = feed === null
  const announce = useAnnounce()
  const added = useRef(0)
  const prefix = useId()
  const byName = new Map(plugins.map(plugin => [plugin.name, plugin]))
  const inUse = new Set(rows.map(row => row.step.name))
  const inherited = new Set(globals.map(step => step.name))
  const available = plugins.filter(p => p.hooks.includes('transform') && !inUse.has(p.name) && !inherited.has(p.name))
  // Inventory describes a plugin as a whole, even when it runs several times.
  const described = new Set<string>()
  function details(plugin?: PluginInfo) {
    const problems = plugin && !described.has(plugin.name) ? pluginProblems(plugin, feed) : []
    if (plugin) described.add(plugin.name)
    return <Details plugin={plugin} problems={problems} />
  }
  const recent = installed && byName.get(installed)
  const empty = !plugins.some(p => p.hooks.includes('transform'))
  const focus = useCallback((id: number) => {
    const section = document.getElementById(prefix + id)
    section?.focus({ preventScroll: true })
    // A long option list can fill several screens. Keep its heading and any
    // validation message in view even when coming from Save at the bottom.
    section?.scrollIntoView({ block: 'start' })
  }, [prefix])
  useEffect(() => {
    if (rejected) focus(rejected.id)
  }, [rejected, message, focus])
  function add(plugin: PluginInfo) {
    const row = newRow(--added.current, plugin)
    edit([...rows, row])
    requestAnimationFrame(() => focus(row.id))
    announce(`Added ${visibleText(plugin.name)} at position ${rows.length + 1}`)
  }

  return <>
    {recent && <Banner status="success" title={visibleText(installed) + ' installed'}
      description={inUse.has(installed) ? 'Already in this list. Check the options below.'
        : inherited.has(installed) ? 'Already runs on every feed.'
        : recent.hooks.includes('transform') ? 'Choose Turn on below to add it to the list.'
        : 'This plugin provides feeds. Subscribe from the command line.'} />}
    {globals.length > 0 && <>
      <Heading level={3}>Every feed · runs first</Heading>
      {globals.map(({ name }, index) => {
        const plugin = byName.get(name)
        return <VStack key={index} gap={1} hAlign="stretch">
          <Text weight="semibold" wordBreak="break-word">{index + 1}. {visibleText(name)}</Text>
          {details(plugin)}
          {plugin?.hooks.includes('transform') && !inUse.has(name) &&
            <Button size="sm" label="Add again on this feed" isDisabled={disabled} onClick={() => add(plugin)} />}
        </VStack>
      })}
      <Divider />
    </>}
    <Heading level={3}>{comparing ? 'Your draft' : allFeeds ? 'Every feed' : 'This feed'}</Heading>
    {allFeeds && <Text>These plugins run first on every feed, including future subscriptions. A plugin can permanently drop articles from any of them.</Text>}
    {!rows.length && <Text>{empty && !globals.length ? 'No plugins installed that can change articles.'
      : allFeeds ? 'No plugins run on every feed.' : 'No plugins just for this feed.'}</Text>}
    {rows.map((row, index) => {
      const plugin = byName.get(row.step.name)
      const label = visibleText(row.step.name)
      const canRun = plugin && plugin.hooks.includes('transform')
      return <VStack as="section" key={row.id} data-assignment={index} gap={3} hAlign="stretch"
        aria-label={`${index + 1}. ${label}`} tabIndex={-1}
        id={prefix + row.id}>
        {index > 0 && <Divider />}
        <VStack gap={1}>
          <Heading level={4} wordBreak="break-word">{index + 1}. {label}</Heading>
          {row === rejected && <Banner role="alert" status="error" title="Couldn’t save this plugin" description={message} />}
          {details(plugin)}
        </VStack>
        {canRun && <Options row={row} plugin={plugin} disabled={disabled}
          change={next => edit(rows.map(item => item === row ? next : item))} />}
        <HStack gap={2} wrap="wrap">
          {rows.length > 1 && ([-1, 1] as const).map(offset => {
            const direction = offset < 0 ? 'up' : 'down'
            const action = `Move ${label} ${direction}`
            return <Button key={offset} id={prefix + row.id + direction} size="sm" label={action} tooltip={action} isIconOnly
              icon={<Icon icon={offset < 0 ? 'arrowUp' : 'arrowDown'} />}
              isDisabled={disabled || !rows[index + offset]} onClick={() => {
                edit(move(rows, index, offset))
                const next = rows[index + 2 * offset] ? direction : offset < 0 ? 'down' : 'up'
                requestAnimationFrame(() => document.getElementById(prefix + row.id + next)?.focus())
                announce(`Moved ${label} to position ${index + offset + 1}`)
              }} />
          })}
          {canRun && <Button size="sm" label="Add again" isDisabled={disabled} onClick={() => add(plugin)} />}
          <Button size="sm" label="Remove" isDisabled={disabled} onClick={() => {
            edit(rows.filter(item => item !== row))
            const next = rows[index + 1] ?? rows[index - 1]
            requestAnimationFrame(() => next ? focus(next.id) : showTop())
            announce(`Removed ${label} from the list`)
          }} />
        </HStack>
      </VStack>
    })}
    {available.length > 0 && <>
      <Divider />
      <Heading level={3}>Available plugins</Heading>
      {available.map(plugin => <VStack as="section" key={plugin.name} aria-label={visibleText(plugin.name)} gap={2} hAlign="stretch">
        <Heading level={4} wordBreak="break-word">{visibleText(plugin.name)}</Heading>
        {details(plugin)}
        <HStack><Button label="Turn on" variant={plugin.name === installed ? 'primary' : 'secondary'}
          isDisabled={disabled} onClick={() => add(plugin)} /></HStack>
      </VStack>)}
    </>}
    <HStack>
      <Button label="Install a plugin…" variant={empty ? 'primary' : 'secondary'} isDisabled={disabled} onClick={install} />
    </HStack>
  </>
}

function Options({ row, plugin, disabled, change }: {
  row: Row, plugin: PluginInfo, disabled: boolean, change: (row: Row) => void,
}) {
  const config = row.step.config ?? {}
  const keys = new Set([...Object.keys(plugin.config), ...Object.keys(config), ...Object.keys(row.numbers)])
  return Array.from(keys, key => {
    const type = Object.hasOwn(plugin.config, key) ? plugin.config[key] : ''
    const kind = optionKind(type)
    const optional = type.endsWith('?')
    const numeric = Object.hasOwn(row.numbers, key)
    const value = numeric ? row.numbers[key] : Object.hasOwn(config, key) ? config[key] : undefined
    const label = visibleText(key)
    function set(value?: string | boolean) {
      change(changeOption(row, key, kind ?? '', value))
    }
    if (type && !kind) {
      return <Text key={key} wordBreak="break-word">{label} · This reader can’t edit this option.</Text>
    }
    if (!kind || (value !== undefined && (numeric ? kind !== 'number' : typeof value !== kind))) {
      return <VStack key={key} gap={1} hAlign="stretch">
        <Text wordBreak="break-word">{label} · The plugin no longer accepts this option or its value. Remove it before saving.</Text>
        {value !== undefined && <Button size="sm" label="Remove option" isDisabled={disabled} onClick={event => {
          const section = event.currentTarget.closest('section')
          set()
          section?.focus()
        }} />}
      </VStack>
    }
    // Labels don't break long names themselves, and have no prop for it.
    return <VStack key={key} gap={2} hAlign="stretch" data-option style={{ overflowWrap: 'anywhere' }}>
      {(optional || value === undefined) && <CheckboxInput label={`Set ${label} (${optional ? 'optional' : 'required'})`}
        value={value !== undefined} isDisabled={disabled} onChange={(checked, event) => {
          const option = event.currentTarget.closest('[data-option]')
          set(checked ? initialValue(kind) : undefined)
          // The required option's Set checkbox disappears once it has a value.
          if (!optional) requestAnimationFrame(() => option?.querySelector<HTMLElement>('input, textarea')?.focus())
        }} />}
      {value !== undefined && (kind === 'boolean'
        ? <CheckboxInput label={label} value={value === true} isDisabled={disabled} onChange={set} />
        : kind === 'number'
          ? <TextInput label={label} value={String(value)} description="Number" autoComplete="off"
            isReadOnly={disabled} onChange={set} status={validNumber(String(value)) ? undefined : { type: 'error', message: 'Enter a number.' }} />
          : <TextArea label={label} rows={1} value={String(value)} isReadOnly={disabled}
            autoComplete="off" hasAutoCorrect={false} hasSpellCheck={false} autoCapitalize="off" onChange={set} />)}
    </VStack>
  })
}
