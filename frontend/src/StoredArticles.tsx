import { useLayoutEffect, useRef, useState } from 'react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { Divider } from '@astryxdesign/core/Divider'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { ExtractionPage, PluginInfo } from './api.generated'
import { ColumnPicker, columnsFor, formatField, useColumns } from './Columns'
import { assignmentProblem, count, emptyCounts, readPage, selectionChange, type Counts, type Selection } from './fillValues'
import { plural } from './management'
import { diagnostic, readPlugins, visibleText } from './pluginInstall'
import { entryPage, readTransforms, RequestError, type TransformList } from './reading'

type Apply = { plugin: string, apply: true, token: string, before?: number }
type Step =
  | { stage: 'previewing' | 'running' | 'finished' | 'stopped' | 'stale' }
  | { stage: 'preview', page: ExtractionPage, counts: Counts }
  | { stage: 'error', message: string, retryPreview?: boolean, mayHaveSaved?: boolean }
  | { stage: 'paused', message: string, retry: Apply }

type Run = Selection & { counts?: Counts, step: Step }
type Props = {
  feedId: number, subtitle: string | undefined, list: TransformList, global: TransformList, plugins: PluginInfo[],
  disabled: boolean, reload: () => void, showTop: () => void,
}

const saved = 'Completed pages stay saved. It’s safe to run again.'
const uncertain = 'The last page may also have been saved.'

// Keep the run outside the individual rows. A live event can remove the
// assignment or the plugin itself while the reader is reviewing the results.
export function StoredArticles({ feedId, subtitle, list, global, plugins, disabled, reload, showTop }: Props) {
  const [run, setRun] = useState<Run>()
  const active = useRef<AbortController>(null)
  const content = useRef<HTMLElement>(null)
  const step = run?.step
  const stage = step?.stage
  const changed = run && selectionChange(run, plugins, list, global)
  // Only a run that can still write depends on the preview. An unrelated
  // library revision must not replace the result or close the column picker.
  if (changed && run && (stage === 'previewing' || stage === 'preview' || stage === 'running' || stage === 'paused')) {
    setRun({ ...run, step: { stage: 'stale' } })
  }
  useLayoutEffect(() => () => active.current?.abort(), [])
  useLayoutEffect(() => {
    if (stage === 'stale') active.current?.abort()
    if (stage && stage !== 'previewing') {
      content.current?.focus({ preventScroll: true })
      content.current?.scrollIntoView({ block: 'start' })
    }
  }, [stage])

  const work = useMutation({
    gcTime: 0, retry: false,
    mutationFn: async ({ selection, start, signal, apply }: {
      selection: Selection, start: Counts, signal: AbortSignal, apply?: Apply,
    }) => {
      let counts = start
      let request = apply
      function show(step: Step) {
        if (!signal.aborted) setRun({ ...selection, counts: apply && counts, step })
      }
      try {
        if (!request) {
          const page = await readPage(feedId, { plugin: selection.plugin.name }, signal)
          // The token covers changes after preview. Check for missed changes
          // since opening the editor before labeling the snapshot or offering
          // Apply. Both scopes share a revision. Manual file edits need inventory.
          const [current, files] = await Promise.all([readTransforms(feedId, signal), readPlugins(signal)])
          signal.throwIfAborted()
          if (selectionChange(selection, files, current, global)) {
            show({ stage: 'stale' })
            reload()
            return
          }
          show({ stage: 'preview', page, counts: count(page.entries) })
          return
        }
        for (;;) {
          signal.throwIfAborted()
          const page: ExtractionPage = await readPage(feedId, request, signal)
          if (page.retryable) {
            show({ stage: 'paused', retry: request, message: 'An article changed. Nothing on this page was saved.' })
            return
          }
          counts = count(page.entries, counts)
          if (page.next_before === null) {
            show({ stage: 'finished' })
            return
          }
          show({ stage: 'running' })
          request = { ...request, before: page.next_before }
        }
      } catch (error) {
        if (signal.aborted) return
        const code = error instanceof RequestError && error.detail?.code
        // A proxy can lose fft's reply after a commit and send its own 5xx.
        const lost = error instanceof RequestError ? error.status >= 500 && !error.detail
          : error instanceof TypeError || error instanceof DOMException || error instanceof SyntaxError
        if (code === 'conflict') {
          show({ stage: 'stale' })
          reload()
        } else if (code === 'busy' || lost) {
          const reason = lost ? 'Lost the connection to fft.' : 'fft is busy.'
          if (request) {
            show({ stage: 'paused', retry: request, message: reason + ' ' + (lost ? uncertain : 'Nothing on this page was saved.') })
          } else {
            show({ stage: 'error', retryPreview: true, message: reason + ' Nothing was saved.' })
          }
        } else {
          const message = code === 'not_found' ? 'You no longer follow this feed.' : diagnostic(error as Error)
          const mayHaveSaved = !!request && (!(error instanceof RequestError) || error.status >= 500)
          show({ stage: 'error', message, mayHaveSaved })
          if (code === 'invalid_request') reload()
        }
        throw error
      }
    },
  })

  function start(plugin: PluginInfo, apply?: Apply) {
    active.current?.abort()
    const controller = active.current = new AbortController()
    const selection = { plugin, revision: apply && run ? run.revision : list.revision }
    const counts = run?.step.stage === 'paused' ? run.counts ?? emptyCounts : emptyCounts
    setRun({ ...selection, counts: apply && counts, step: { stage: apply ? 'running' : 'previewing' } })
    work.mutate({ selection, start: counts, signal: controller.signal, apply })
  }
  function stop() {
    active.current?.abort()
    work.reset()
    setRun(previous => previous?.step.stage === 'running' ? { ...previous, step: { stage: 'stopped' } } : previous)
  }
  function close() {
    active.current?.abort()
    work.reset()
    setRun(undefined)
    // A removed launcher cannot receive the dialog's restored focus.
    if (changed) requestAnimationFrame(showTop)
  }

  const assigned = new Set([...list.steps, ...global.steps].map(step => step.name))
  const options = plugins.filter(p => assigned.has(p.name) && p.hooks.includes('transform') && Object.keys(p.fields).length)
  const current = options.find(plugin => plugin.name === run?.plugin.name)
  const previewDisabled = disabled || list.revision !== global.revision
  if (!options.length && !run) return null
  return <>
    {!!options.length && <VStack gap={2} as="section" aria-label="Existing articles">
      <Heading level={3}>Existing articles</Heading>
      {!disabled && list.revision !== global.revision && <>
        <Text role="alert">The plugin lists changed while loading.</Text>
        <Button label="Reload lists" onClick={reload} />
      </>}
      {options.map(plugin => {
        const problem = assignmentProblem(plugin.name, list, global)
        const label = visibleText(plugin.name)
        return <VStack key={plugin.name} gap={1} as="section" aria-label={`Values from ${label}`}>
          <Text wordBreak="break-word">{label} · {Object.values(plugin.fields).map(field => visibleText(field.label)).join(', ')}</Text>
          {problem ? <Text>{problem}</Text> :
            <Button label="Preview values…" aria-haspopup="dialog" isDisabled={previewDisabled}
              onClick={() => start(plugin)} />}
        </VStack>
      })}
      <Divider />
    </VStack>}
    <Dialog isOpen={!!run} purpose="form" width={500} onOpenChange={open => { if (!open) close() }}>
      {run && <Layout header={<DialogHeader title="Fill in values" subtitle={subtitle} onOpenChange={close} />}
        content={<LayoutContent>
          <VStack gap={3} as="section" ref={content} tabIndex={-1} aria-label="Article values"
            style={{ overflowWrap: 'anywhere', outlineOffset: 'var(--spacing-1)' }}>
            <Heading level={3} wordBreak="break-word">{visibleText(run.plugin.name)}</Heading>
            {step?.stage === 'previewing' && <Text role="status">Checking the newest articles…</Text>}
            {step?.stage === 'preview' && <Preview page={step.page} counts={step.counts} plugin={run.plugin} />}
            {step?.stage === 'stale' && <Banner role="alert" status="warning" title="This preview is out of date"
              description={(changed ?? 'A plugin or its assignment may have changed, or fft restarted.') + ' Close this dialog and preview again before filling in values.'} />}
            {step?.stage === 'error' && <Banner role="alert" status="error" title="Couldn’t finish" description={step.message} />}
            {changed && (stage === 'error' || (!current && (stage === 'finished' || stage === 'stopped'))) &&
              <Text role="status">{changed}</Text>}
            {step?.stage === 'paused' && <Banner role="alert" status="warning" title="Paused" description={step.message} />}
            {run.counts && <Results counts={run.counts} step={run.step} />}
            {stage === 'finished' && <ChooseColumns feed={feedId} />}
            <HStack gap={2} wrap="wrap" hAlign="end">
              {stage === 'running' ? <Button label="Stop" onClick={stop} /> :
                <Button label={stage === 'preview' || stage === 'previewing' ? 'Cancel' : 'Done'} onClick={close} />}
              {step?.stage === 'preview' && !!step.page.entries.length &&
                <Button label="Fill in values" variant="primary" onClick={() => {
                  start(run.plugin, { plugin: run.plugin.name, apply: true, token: step.page.token })
                }} />}
              {step?.stage === 'paused' && <Button label="Retry page" variant="primary" onClick={() => {
                start(run.plugin, step.retry)
              }} />}
              {step?.stage === 'error' && step.retryPreview && current && !assignmentProblem(current.name, list, global) &&
                <Button label="Try again" variant="primary" isDisabled={previewDisabled} onClick={() => start(current)} />}
            </HStack>
          </VStack>
        </LayoutContent>} />}
    </Dialog>
  </>
}

function Breakdown({ counts }: { counts: Counts }) {
  return <>
    {!!counts.no_values && <Text>No values found for {plural(counts.no_values, 'article')}.</Text>}
    {!!counts.drop_ignored && <Text>Ignored requests to drop {plural(counts.drop_ignored, 'article')}.</Text>}
  </>
}

function Preview({ page, counts, plugin }: { page: ExtractionPage, counts: Counts, plugin: PluginInfo }) {
  const size = page.entries.length
  const columns = columnsFor(plugin.fields)
  if (!size) return <Text role="status">There are no stored articles in this feed.</Text>
  return <>
    <Text role="status" weight="semibold">{size === 1
      ? (counts.updated ? 'The newest article would get new values.' : 'The newest article would stay as it is.')
      : `${counts.updated} of the ${size} newest articles would get new values.`}</Text>
    <Text>Counts come from stored text and are only as recent as the last fetch. Missing values are normal.</Text>
    {page.entries.filter(entry => entry.status === 'updated').slice(0, 3).map(entry =>
      <VStack key={entry.id} gap={1}>
        <Text weight="semibold" wordBreak="break-word" maxLines={2}>{visibleText(entry.title.trim() || 'Untitled')}</Text>
        {Object.entries(entry.fields).map(([key, value]) => {
          const column = columns.find(column => column.key === key)
          const formatted = column && formatField(column.type, value)
          return <Text key={key} wordBreak="break-word">{visibleText(column?.label ?? key)} · {visibleText(formatted ?? String(value))}</Text>
        })}
      </VStack>)}
    {!!counts.unchanged && <Text>{counts.unchanged} unchanged.</Text>}
    <Breakdown counts={counts} />
    {!!counts.plugin_error && <Text>{counts.plugin_error} failed.</Text>}
    {page.entries.filter(entry => entry.status === 'failed').slice(0, 2).map(entry =>
      <Text key={entry.id} wordBreak="break-word">{visibleText(entry.title.trim() || 'Untitled')} · {visibleText(entry.error)}</Text>)}
    <Text>Nothing saved yet. If you continue, fft checks all stored articles in this feed, newest first. Only field values can change.</Text>
  </>
}

function Results({ counts, step }: { counts: Counts, step: Step }) {
  const total = Object.values(counts).reduce((sum, value) => sum + value, 0)
  const description = step.stage === 'finished' ? 'Finished' : step.stage === 'running' ? 'Filling in values…'
    : step.stage === 'paused' ? 'So far' : 'Stopped'
  return <>
    <VStack gap={1} role="status" aria-atomic>
      <Text weight="semibold">{description} · {plural(total, 'article')} checked</Text>
      <Text>{counts.updated} updated · {counts.unchanged} unchanged · {counts.plugin_error} failed</Text>
      <Breakdown counts={counts} />
    </VStack>
    {step.stage === 'stale' && <Text>These counts cover confirmed pages only. Turning off a plugin can delete previously saved values.</Text>}
    {step.stage === 'running' && <Text>Stopping or closing keeps completed pages. The current page may still finish.</Text>}
    {(step.stage === 'paused' || step.stage === 'error' || step.stage === 'stopped') &&
      <Text>{saved} {(step.stage === 'stopped' || (step.stage === 'error' && step.mayHaveSaved)) && uncertain}</Text>}
  </>
}

function ChooseColumns({ feed }: { feed: number }) {
  const [picker, setPicker] = useState<'closed' | 'open' | { error: string }>('closed')
  const open = picker === 'open'
  const catalog = useQuery({
    // Release the old choices on close. Each opening needs a fresh catalog.
    queryKey: ['columnOptions', open ? feed : null], gcTime: 0, enabled: open,
    queryFn: async ({ signal }) => {
      const page = await entryPage({ feed_id: feed, limit: 1 }, signal)
      const fields = page?.field_definitions
      if (!Array.isArray(page?.entries) || Object.values(fields ?? {}).some(field => typeof field?.label !== 'string'
        || typeof field.type !== 'string')) throw new Error('Couldn’t load columns.')
      return fields ?? {}
    },
  })
  const columns = useColumns(feed, catalog.data)
  if (open && catalog.isError) setPicker({ error: diagnostic(catalog.error) })
  if (open && catalog.isSuccess && !columns.available.length) setPicker({ error: 'This feed no longer has article fields.' })
  return <>
    <Text>Choose which fields to show in this feed. New columns stay hidden until you select them.</Text>
    {typeof picker === 'object' && <Text role="alert">{picker.error}</Text>}
    <Button label="Choose columns…" aria-haspopup="dialog" isLoading={catalog.isLoading} onClick={() => setPicker('open')} />
    <ColumnPicker {...columns} isOpen={open && !!columns.available.length} close={() => setPicker('closed')} />
  </>
}
