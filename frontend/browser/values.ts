import type { ExtractionCode, ExtractionEntry, ExtractionPage, PluginInfo } from '../src/api.generated'
import { score } from './pluginLists'

export const hn: PluginInfo = { ...score, name: 'hn', config: {}, fields: {
  'hn.points': { label: 'Points', type: 'number' }, 'hn.comments': { label: 'Comments', type: 'number' },
} }
export const endpoint = '**/api/feeds/1/extract-fields'
export const token = 'opaque-preview-token'

export function valuePage(preview: boolean, codes: ExtractionCode[], first = 20, more = false): ExtractionPage {
  const entries = codes.map((code, index): ExtractionEntry => {
    const id = first - index
    const title = id === 20 ? '' : 'Snapshot ' + id
    if (code === 'updated') return { id, title, code, status: 'updated', fields: { 'hn.points': 42, 'hn.comments': 0 } }
    if (code === 'plugin_error' || code === 'page_conflict') return { id, title, code, status: 'failed', error: 'Failed' }
    return { id, title, code, status: 'skipped', reason: 'Skipped' }
  })
  const updated = entries.filter(e => e.status === 'updated').length
  const failed = entries.filter(e => e.status === 'failed').length
  return {
    token, plugin: 'hn', feed_id: 1, preview, entries, updated, failed, skipped: entries.length - updated - failed,
    retryable: codes.includes('page_conflict'), next_before: more ? entries.at(-1)!.id : null,
  }
}
