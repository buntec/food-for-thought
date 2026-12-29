import type { ExtractionCode, ExtractionEntry, ExtractionPage, ExtractionRequest, PluginInfo } from './api.generated'
import { limited, send, type TransformList } from './reading'

export type Selection = { plugin: PluginInfo, revision: string }

export function assignmentProblem(name: string, list: TransformList, global: TransformList) {
  const local = list.steps.filter(step => step.name === name).length
  const inherited = global.steps.filter(step => step.name === name).length
  if (!local && !inherited) return 'This plugin was turned off for this feed.'
  if (local + inherited === 1) return
  const where = local && inherited ? 'both for every feed and for this feed'
    : inherited ? 'more than once for every feed' : 'more than once on this feed'
  return `This plugin runs ${where}. Keep just one use to fill in existing articles.`
}

// Report the most specific known change. The server also checks changes that
// the editor cannot observe, including file edits with no live event.
export function selectionChange({ plugin, revision }: Selection, plugins: PluginInfo[], list: TransformList, global: TransformList) {
  const current = plugins.find(p => p.name === plugin.name)
  if (!current || current.state === 'missing') return 'The plugin file was removed.'
  if (!current.hooks.includes('transform')) return 'The plugin can no longer change articles.'
  if (current.version !== plugin.version || JSON.stringify(current.fields) !== JSON.stringify(plugin.fields)) {
    return 'The plugin file or its fields changed.'
  }
  return assignmentProblem(plugin.name, list, global)
    ?? (list.revision !== revision || global.revision !== revision ? 'A plugin or its assignment changed in the library.' : undefined)
}

export type Counts = Record<Exclude<ExtractionCode, 'page_conflict'>, number>
export const emptyCounts: Counts = { updated: 0, unchanged: 0, no_values: 0, drop_ignored: 0, plugin_error: 0 }

export function count(entries: ExtractionEntry[], previous = emptyCounts) {
  const counts = { ...previous }
  for (const { code } of entries) {
    if (code === 'page_conflict' || !Object.hasOwn(counts, code)) throw new Error('Unexpected article result.')
    counts[code]++
  }
  return counts
}

function validEntry(entry: ExtractionEntry, before: number) {
  if (typeof entry?.title !== 'string' || !Number.isSafeInteger(entry.id) || entry.id <= 0 || entry.id >= before) return false
  switch (entry.code) {
    case 'updated': {
      if (entry.status !== 'updated' || !entry.fields || typeof entry.fields !== 'object' || Array.isArray(entry.fields)) return false
      const values = Object.values(entry.fields)
      return values.length > 0 && values.every(value => typeof value === 'string' || typeof value === 'boolean' || Number.isFinite(value))
    }
    case 'plugin_error':
    case 'page_conflict':
      return entry.status === 'failed' && typeof entry.error === 'string'
    case 'no_values':
    case 'drop_ignored':
    case 'unchanged':
      return entry.status === 'skipped'
    default:
      return false
  }
}

export async function readPage(feed: number, body: ExtractionRequest, signal: AbortSignal) {
  const page = await send<ExtractionPage>('POST', `feeds/${feed}/extract-fields`, body, limited(signal))
  signal.throwIfAborted()
  // Never let an unexpected response authorize a write or restart pagination.
  if (page?.feed_id !== feed || page.plugin !== body.plugin || page.preview !== !body.apply
    || typeof page.token !== 'string' || !page.token || (body.apply && page.token !== body.token)
    || typeof page.retryable !== 'boolean' || (page.preview && page.retryable) || !Array.isArray(page.entries)
    || !page.entries.every((entry, index, entries) => validEntry(entry, index ? entries[index - 1].id : body.before ?? Infinity))
    || (!page.retryable && page.next_before !== null && (!page.entries.length || page.next_before !== page.entries.at(-1)?.id))) {
    throw new Error('fft didn’t return the expected article results.')
  }
  return page
}
