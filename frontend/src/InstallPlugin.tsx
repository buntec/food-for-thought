// Dialog adapted from Astryx's DialogFormDialog, copyright Meta Platforms, Inc. and affiliates.
import { useEffect, useRef, useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { CheckboxInput } from '@astryxdesign/core/CheckboxInput'
import { Collapsible } from '@astryxdesign/core/Collapsible'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Divider } from '@astryxdesign/core/Divider'
import { FileInput } from '@astryxdesign/core/FileInput'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { Link } from '@astryxdesign/core/Link'
import { List, ListItem } from '@astryxdesign/core/List'
import { Heading, Text } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import type { Feed, Inspection, PluginInfo } from './api.generated'
import { name, plural } from './management'
import { changes, diagnostic, inspect, install, optionType, origin } from './pluginInstall'
import { api, RequestError } from './reading'

const examples = 'https://github.com/buntec/food-for-thought/tree/main/examples/plugins'

export function InstallPlugin({ feeds }: { feeds: Feed[] }) {
  const [open, setOpen] = useState(false)
  return <>
    <Button label="Install plugin" variant="secondary" onClick={() => setOpen(true)} />
    {open && <InstallPluginDialog feeds={feeds} onClose={() => setOpen(false)} />}
  </>
}

type Props = {
  feeds: Feed[],
  /** For an explicit update from this plugin's recorded address. */
  update?: string,
  /** The caller can offer to turn on the plugin after a successful installation. */
  onClose: (installedName?: string) => void,
}

/** Mount over the calling dialog so that its draft and focus survive. */
export function InstallPluginDialog({ feeds, onClose, update }: Props) {
  const client = useQueryClient()
  const [file, setFile] = useState<File | null>(null)
  const [url, setUrl] = useState('')
  const [expected, setExpected] = useState<string>()
  const [overwrite, setOverwrite] = useState(false)
  const controller = useRef<AbortController>(null)
  useEffect(() => () => controller.current?.abort(), [])

  function reload() {
    void client.fetchQuery({
      queryKey: ['plugins'], queryFn: ({ signal }) => api<PluginInfo[]>('plugins', { signal }), retry: false,
    }).catch(() => client.invalidateQueries({ queryKey: ['plugins'], refetchType: 'none' }))
  }
  const check = useMutation({
    gcTime: 0, retry: false,
    mutationFn: (signal: AbortSignal) => inspect(update ? { name: update } : file ?? url, signal, expected),
    onSuccess: review => setExpected(review.candidate.name),
    onError: error => { if (error instanceof RequestError && error.status === 409) reload() },
  })
  const save = useMutation({
    gcTime: 0, retry: false,
    mutationFn: (review: Inspection) => install(review, overwrite),
    onSuccess: () => { void client.invalidateQueries({ queryKey: ['plugins'] }) },
    onError: () => {
      // Even a lost response can mean the file was published. Discard approval
      // and refresh local inventory, never the candidate or its remote URL.
      check.reset()
      setOverwrite(false)
      reload()
    },
  })
  function change() {
    setExpected(undefined)
    save.reset()
    check.reset()
  }
  const review = check.data
  function close() {
    if (!save.isPending) onClose(save.isSuccess ? review?.candidate.name : undefined)
  }
  const error = save.error ?? check.error
  const stale = error instanceof RequestError && error.status === 409
  const updating = update || (review && review.installed.state !== 'missing')
  const ready = !!(update || file || url.trim())
  const title = save.isSuccess ? 'Plugin installed'
    : review ? updating ? 'Review update' : 'Review plugin'
    : update ? 'Check for update' : 'Install plugin'

  const content = useRef<HTMLElement>(null)
  useEffect(() => {
    if (review || error || expected) {
      content.current?.focus({ preventScroll: true })
      content.current?.scrollIntoView({ block: 'start' })
    }
  }, [review, error, expected, save.isSuccess])

  return <Dialog isOpen onOpenChange={open => { if (!open) close() }}
    purpose={save.isPending ? 'required' : 'form'} width={520}>
    <Layout header={<DialogHeader title={title} onOpenChange={save.isPending ? undefined : close} />}
      content={<LayoutContent key={title}>
        <VStack gap={4} as="section" aria-label={title} ref={content} tabIndex={-1}
          style={{ overflowWrap: 'anywhere', outlineOffset: 'var(--spacing-1)' }}>
          {!review ? <form noValidate onSubmit={event => {
            event.preventDefault()
            if (check.isPending || !ready) return
            save.reset()
            controller.current = new AbortController()
            check.mutate(controller.current.signal)
          }}>
            <VStack gap={4}>
              {error && <Banner role="alert" status="error"
                title={stale ? 'The review is out of date. Review again before confirming.'
                  : save.error ? 'Couldn’t confirm installation. Review again to check the current file.'
                  : 'Couldn’t review this plugin'}
                description={<Text color="inherit" wordBreak="break-word">{diagnostic(error)}</Text>} />}
              {update ? <Text>Check the recorded address for an update to {update}.</Text> : <>
                {/* An accept filter can hide Lua files on phones. Check the extension before reading. */}
                <FileInput label="Plugin file" value={file} description="Choose a .lua file on this device, up to 256 KiB."
                  isDisabled={check.isPending} onChange={value => {
                    change()
                    setFile(value as File | null)
                    if (value) setUrl('')
                  }} />
                <Divider label="or" />
                <TextInput label="Plugin address" type="url" autoComplete="off" placeholder="https://"
                  description="The server downloads the file when you review it." value={url}
                  isReadOnly={check.isPending} onChange={value => {
                    change()
                    setUrl(value)
                    if (value) setFile(null)
                  }} />
                <Link href={examples} isExternalLink hasUnderline>Find example plugins on GitHub</Link>
              </>}
              <HStack hAlign="end" gap={2} wrap="wrap">
                <Button label="Cancel" variant="secondary" onClick={close} />
                <Button label={expected ? 'Review again' : update ? 'Check for update' : 'Review'} type="submit"
                  variant="primary" isLoading={check.isPending} isDisabled={!ready} />
              </HStack>
            </VStack>
          </form> : save.isSuccess ? <>
            <Banner status="success" title={review.manifest.name + ' is installed.'}
              description={!review.uses.length ? 'Ready to turn on.' : undefined} />
            <Uses review={review} feeds={feeds} />
            <HStack hAlign="end"><Button label="Done" variant="primary" onClick={close} /></HStack>
          </> : <>
            <Review review={review} feeds={feeds} file={file} />
            {review.installed.install_blocked === null && review.installed.overwrite_required &&
              <CheckboxInput label={review.installed.state === 'missing' ? 'Replace the damaged install record' : 'Replace the existing file'} value={overwrite}
                isDisabled={save.isPending} onChange={setOverwrite}
                description={review.installed.state === 'unmanaged' ? 'fft didn’t install this file. Replacing it discards the original.'
                  : review.installed.state === 'missing' ? 'The install record is damaged.'
                  : 'The file was edited or installation was interrupted. Replacing it discards local changes.'} />}
            <HStack gap={2} hAlign="end" wrap="wrap">
              <Button label="Back" variant="secondary" isDisabled={save.isPending}
                onClick={() => { check.reset(); setOverwrite(false) }} />
              {review.installed.install_blocked === null &&
                <Button label={updating ? 'Update' : 'Install'} variant="primary"
                  isLoading={save.isPending} isDisabled={review.installed.overwrite_required && !overwrite}
                  onClick={() => save.mutate(review)} />}
            </HStack>
          </>}
        </VStack>
      </LayoutContent>} />
  </Dialog>
}

function Uses({ review, feeds }: { review: Inspection, feeds: Feed[] }) {
  const { uses, losses, manifest } = review
  const names = new Map(feeds.map(feed => [feed.id, name(feed)]))
  const sources = uses.some(({ usage }) => usage.hook === 'fetch')
  return <>
    {uses.length > 0 && <VStack gap={2}>
      <Heading level={3}>Already in use</Heading>
      <List edge="flush" density="compact">
        {uses.map(({ usage, problem }, index) => {
          const feed = usage.id === null ? null : names.get(usage.id) ?? usage.url ?? `Feed ${usage.id}`
          const source = usage.hook === 'fetch'
          const label = usage.global ? 'All feeds' : (source ? 'Source for ' : 'Feed · ') + feed
          const effect = source && !manifest.fetch ? 'This version can’t provide a feed.'
            : !source && !manifest.transform ? 'This version can’t change articles.'
            : problem ? 'Can’t run · ' + problem
            : source ? 'Can fetch articles on the next refresh.'
            : 'On the next refresh, it can process new articles and those the publisher changed.'
          return <ListItem key={index} label={<Text wordBreak="break-word">{label}</Text>}
            description={<Text wordBreak="break-word" color="secondary">{effect}</Text>} />
        })}
      </List>
      {sources && <Text>Restoring a compatible plugin can also restart source subscriptions imported through OPML.</Text>}
    </VStack>}
    {!!losses.length && <Banner status="warning" title="Stored field values at risk"
      description={<VStack gap={1}>
        <Text color="inherit">fft will delete these values when it next updates the field definitions.</Text>
        {losses.map(loss => <Text key={loss.feed + ':' + loss.key} color="inherit" wordBreak="break-word">
          {names.get(loss.feed) ?? `Feed ${loss.feed}`} · {loss.key} ({loss.previous} → {loss.replacement ?? 'removed'}) · {plural(loss.values, 'value')}
        </Text>)}
      </VStack>} />}
  </>
}

function Review({ review, feeds, file }: { review: Inspection, feeds: Feed[], file: File | null }) {
  const { candidate, manifest, installed, new_hosts } = review
  const differences = changes(review)
  const options = Object.entries(manifest.config)
  const fields = Object.entries(manifest.fields)
  return <>
    <VStack gap={1}>
      <Heading level={3} wordBreak="break-word">{manifest.name}</Heading>
      <Text>{manifest.description || 'No description'}</Text>
      <Text>{[manifest.fetch && 'Provides feeds', manifest.transform && 'Changes articles'].filter(Boolean).join(' · ')}</Text>
      <Text color="secondary">Origin · {origin(candidate.origin)}{candidate.origin === 'file' && file && ' · ' + file.name}</Text>
    </VStack>
    {installed.install_blocked !== null && <Banner status="warning"
      title={installed.state === 'symlink' ? 'Managed elsewhere, for example by Home Manager' : 'fft can’t install this file'}
      description={installed.install_blocked} />}
    <VStack gap={2}>
      <Heading level={3}>Network access</Heading>
      {installed.approved_hosts?.length === 0 && manifest.hosts.length > 0 &&
        <Text>The current approval allows no network requests.</Text>}
      {manifest.hosts.length === 0 ? <Text>This plugin cannot make network requests.</Text>
        : manifest.hosts.map(host => new_hosts.includes(host)
          ? <Text key={host} weight="semibold">New host · {host}</Text>
          : <Text key={host}>{host}</Text>)}
      <Text>Adding hosts requires another review.</Text>
      <Banner status="warning" title="Install only plugins you trust"
        description={'A plugin can read or drop the articles it runs on'
          + (manifest.hosts.length ? ' and send data to the hosts above.' : '.')} />
    </VStack>
    {!!differences.length && <VStack gap={1}>
      <Heading level={3}>What changes</Heading>
      {differences.map((item, index) => <Text key={index}>{item}</Text>)}
    </VStack>}
    <Uses review={review} feeds={feeds} />
    {!review.uses.length && <Text>No current uses. Installing won’t turn this plugin on.</Text>}
    <VStack gap={1}>
      <Heading level={3}>Options</Heading>
      {options.length ? options.map(([key, type]) => <Text key={key}>{key} · {optionType(type)}</Text>) : <Text>None</Text>}
    </VStack>
    <VStack gap={1}>
      <Heading level={3}>Article fields</Heading>
      {fields.length ? fields.map(([key, field]) => <Text key={key}>{field.label} · {key} ({field.type})</Text>) : <Text>None</Text>}
    </VStack>
    <Collapsible defaultIsOpen={false} trigger="Source code">
      <Text type="code" style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{candidate.source}</Text>
    </Collapsible>
  </>
}
