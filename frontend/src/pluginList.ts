import type { FieldDefinition, PluginInfo, Transform } from './api.generated'
import type { TransformList } from './reading'

/** Keep the complete assignment, including options from older or unknown declarations.
 * Numbers retain the spelling being typed (including incomplete input like "1e-"). */
export type Row = { id: number, step: Transform, numbers: Record<string, string> }
export type Draft = { original: TransformList, rows: Row[] }

export function rowsFor(list: TransformList): Row[] {
  return list.steps.map((step, id) => ({ step, id, numbers: {} }))
}

export function optionKind(type: string) {
  const kind = type.endsWith('?') ? type.slice(0, -1) : type
  return kind === 'number' || kind === 'boolean' || kind === 'string' ? kind : null
}

export function initialValue(type: string) {
  return type === 'boolean' ? false : ''
}

export function newRow(id: number, plugin: PluginInfo) {
  let row: Row = { id, step: { name: plugin.name }, numbers: {} }
  for (const [key, type] of Object.entries(plugin.config)) {
    if (optionKind(type) && !type.endsWith('?')) row = changeOption(row, key, type, initialValue(type))
  }
  return row
}

export function changeOption(row: Row, key: string, kind: string, value: string | boolean | undefined): Row {
  const numbers = { ...row.numbers }
  const config = { ...row.step.config }
  delete numbers[key]
  delete config[key]
  if (kind === 'number' && typeof value === 'string') {
    return { ...row, numbers: { ...numbers, [key]: value }, step: { ...row.step, config } }
  }
  return { ...row, numbers, step: { ...row.step, config: value === undefined ? config : { ...config, [key]: value } } }
}

export function validNumber(text: string) {
  return /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(text.trim()) && Number.isFinite(Number(text))
}

export function assignment({ step, numbers }: Row): Transform {
  const edits = Object.entries(numbers)
  if (!edits.length) return step
  if (!edits.every(([, text]) => validNumber(text))) throw new Error('Enter a number for each enabled numeric option.')
  return { ...step, config: { ...step.config, ...Object.fromEntries(edits.map(([key, text]) => [key, Number(text)])) } }
}

export function move(rows: Row[], index: number, offset: number) {
  const copy = rows.slice()
  copy.splice(index, 1)
  copy.splice(index + offset, 0, rows[index])
  return copy
}

/** A broken or missing file can still own values from an older declaration. */
export function removedPlugins(saved: TransformList, rows: Row[], globals: Transform[],
  catalog: Record<string, FieldDefinition>, source?: string) {
  const kept = new Set(rows.map(row => row.step.name))
  if (saved.feed !== null) {
    for (const step of globals) kept.add(step.name)
    if (source?.startsWith('plugin:')) kept.add(source.slice('plugin:'.length))
  }
  const owners = new Set(Object.keys(catalog).map(key => key.split('.')[0]))
  return [...new Set(saved.steps.map(step => step.name))]
    .filter(name => !kept.has(name) && (saved.feed === null || owners.has(name)))
}

// Saving also reconciles changed declarations of plugins that stay on the list.
// Labels can change freely, but a removed or retyped key loses its observations.
export function changedFields(catalog: Record<string, FieldDefinition>, plugins: PluginInfo[], rows: Row[]) {
  const active = new Set(rows.map(row => row.step.name))
  const observed = new Map(plugins.filter(p => active.has(p.name) && p.hooks.includes('transform')).map(p => [p.name, p.fields]))
  return Object.keys(catalog).filter(key => {
    const fields = observed.get(key.split('.')[0])
    return fields && fields[key]?.type !== catalog[key].type
  })
}

// T540 reports validation errors using the one-based position, including for repeated plugins.
export function rejectedRow(message: string, rows: Row[]) {
  const match = /^(?:invalid )?transform (\d+)\b/i.exec(message)
  return match ? rows[Number(match[1]) - 1] : undefined
}

/** Recognize the scope prefixes from plugins/inventory.rs. A feed name
 * lookup selects the whole inventory, which also explains blocked actions. */
export function pluginProblems(plugin: PluginInfo, feed: number | null | ((id: number) => string)) {
  const result = new Set<string>()
  for (const problem of plugin.problems) {
    const refresh = /^feed (\d+), last refresh: /.exec(problem)
    const assignment = /^(?:.*?\.lua:1: )?feed (\d+) (source|transform): /.exec(problem)
    const scoped = refresh ?? assignment
    if (scoped) {
      const id = Number(scoped[1])
      if (typeof feed === 'function') {
        const scope = refresh ? 'Last refresh' : scoped[2] === 'source' ? 'Source' : 'Articles'
        result.add(feed(id) + ' · ' + scope + ' · ' + problem.slice(scoped[0].length))
        continue
      }
      if (id !== feed) continue
      const label = refresh ? 'Last refresh' : scoped[2] === 'source' ? 'Feed source' : 'This feed'
      result.add(label + ' · ' + problem.slice(scoped[0].length))
    } else {
      // Match only file diagnostics. A refresh error with the same text
      // still belongs to its feed and must remain visible.
      const reason = problem.replace(/^.*?\.lua:1: /, '')
      if (typeof feed === 'function' && (reason === plugin.install_blocked || reason === plugin.remove_blocked)) continue
      if (plugin.state === 'missing' && reason === 'missing plugin, reinstall to restore it'
        && (typeof feed === 'function' || plugin.install_blocked !== null)) continue
      result.add(problem.replace(/^(?:.*?\.lua:1: )?global transform: /, 'Every feed · '))
    }
  }
  return [...result]
}
