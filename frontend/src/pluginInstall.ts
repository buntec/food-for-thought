import { useQuery, type QueryClient } from '@tanstack/react-query'
import type { CheckUpdateRequest, Inspection, InspectRequest, InstallRequest, Origin, PluginInfo, PluginUsage, RemoveRequest } from './api.generated'
import { api, RequestError, limited, send } from './reading'
import { plural, sentence } from './management'

type Input = File | string | CheckUpdateRequest

export function validUses(uses: unknown): uses is PluginUsage[] {
  return Array.isArray(uses) && uses.every(use =>
    (use?.hook === 'fetch' || use?.hook === 'transform')
    && (use.global === true ? use.id === null : use.global === false && Number.isInteger(use.id))
    && (use.url === null || typeof use.url === 'string'))
}

function strings(value: unknown) {
  return Array.isArray(value) && value.every(text => typeof text === 'string')
}

export async function readPlugins(signal: AbortSignal) {
  const plugins = await api<PluginInfo[]>('plugins', { signal })
  // A proxy can return JSON with a 200. Reject unusable declarations before
  // they replace the last good inventory and break an open editor.
  if (!Array.isArray(plugins) || !plugins.every(p =>
    typeof p?.name === 'string' && (p.description === null || typeof p.description === 'string')
    && strings(p.hooks) && strings(p.problems) && validUses(p.feeds)
    && strings(p.hosts) && (p.approved_hosts === null || strings(p.approved_hosts))
    && (p.origin === null || p.origin === 'file' || typeof p.origin?.url === 'string')
    && [p.install_blocked, p.remove_blocked, p.version].every(value => value === null || typeof value === 'string')
    && p.config && typeof p.config === 'object' && !Array.isArray(p.config)
    && Object.values(p.config).every(type => typeof type === 'string')
    && p.fields && typeof p.fields === 'object' && !Array.isArray(p.fields)
    && Object.values(p.fields).every(field => typeof field?.label === 'string' && typeof field.type === 'string'))) {
    throw new Error('fft didn’t return a valid plugin inventory.')
  }
  return plugins
}

export function usePlugins() {
  return useQuery({
    queryKey: ['plugins'], queryFn: ({ signal }) => readPlugins(signal),
    gcTime: 0, structuralSharing: false, refetchOnMount: 'always',
  })
}

export function canCheckUpdate(plugin: PluginInfo) {
  return plugin.install_blocked === null && !!plugin.origin && plugin.origin !== 'file'
}

export async function removePlugin(request: RemoveRequest) {
  const result = await send<unknown>('POST', 'plugins/remove', request, limited())
  if (result !== undefined) throw new Error('fft didn’t return the expected removal confirmation.')
}

export async function refreshPlugins(client: QueryClient, mode: 'invalidate' | 'reload') {
  const queryKey = ['plugins']
  // A pending first load can otherwise satisfy both invalidation and fetchQuery
  // with inventory from before the install or conflict.
  await client.cancelQueries({ queryKey })
  await client.invalidateQueries({ queryKey, refetchType: mode === 'reload' ? 'none' : 'active' })
  if (mode === 'reload') {
    return client.fetchQuery({
      queryKey, queryFn: ({ signal }) => readPlugins(signal), retry: false,
    })
  }
}

export async function inspect(input: Input, signal: AbortSignal, expected?: string) {
  let review: Inspection
  if (typeof input === 'string') {
    review = await send<Inspection>('POST', 'plugins/inspect', { url: input.trim() } satisfies InspectRequest, signal)
  } else if (!(input instanceof File)) {
    review = await send<Inspection>('POST', 'plugins/check-update', input, signal)
    expected = input.name
  } else {
    if (!/\.lua$/i.test(input.name)) throw new Error('Choose a .lua file.')
    if (input.size > 256 * 1024) throw new Error('Choose a file no larger than 256 KiB.')
    const bytes = await input.arrayBuffer()
    let source: string
    try {
      source = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes)
    } catch {
      throw new Error('Save the plugin as UTF-8 text and choose it again.')
    }
    signal.throwIfAborted()
    review = await send<Inspection>('POST', 'plugins/inspect', { source } satisfies InspectRequest, limited(signal))
  }
  // A fresh review of the same input may have downloaded different code.
  if (expected && review.manifest.name !== expected) {
    throw new Error(`The plugin name changed from ${expected} to ${review.manifest.name}. An update must keep the same name.`)
  }
  return review
}

export async function install({ installed, candidate }: Inspection, overwrite: boolean) {
  if (installed.install_blocked !== null || (installed.overwrite_required && !overwrite)) {
    throw new Error('This replacement hasn’t been approved.')
  }
  const body = { candidate, overwrite: installed.overwrite_required && overwrite } satisfies InstallRequest
  const result = await send<unknown>('POST', 'plugins/install', body, limited())
  // Only a 204 returns undefined. A proxy can return JSON with a 200 instead.
  if (result !== undefined) throw new Error('fft didn’t return the expected installation confirmation.')
}

/** Make directional controls visible in the review without changing the installed bytes. */
export function visibleText(text: string) {
  return text.replace(/\p{Bidi_Control}/gu, char => '\\u{' + char.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0') + '}')
}

export function diagnostic(error: Error) {
  if (!(error instanceof RequestError)) {
    return error instanceof TypeError ? 'Check the connection to fft.' : visibleText(error.message)
  }
  const detail = error.detail
  if (typeof detail?.message !== 'string') return visibleText(error.message)
  if (detail.code === 'invalid_url') return 'Enter a full address, such as https://example.org/plugin.lua.'
  const help = detail.problem === 'unreachable' ? 'fft couldn’t reach this address.'
    : detail.code === 'fetch_failed' ? 'fft couldn’t download the plugin.'
    : detail.code === 'invalid_request' && detail.message.startsWith('update changed plugin name')
      ? 'An update must keep the same plugin name.' : ''
  const after = detail.retry_after_seconds
  const message = detail.message.trim().replace(/\.$/, '')
  const reason = message && !/[!?]$/.test(message) ? sentence(message) : message
  const wait = typeof after === 'number' && after > 0 ? `Wait at least ${plural(after, 'second')} before trying again.` : ''
  return [help, visibleText(reason), wait].filter(Boolean).join(' ')
}

export function origin(from: Origin | null) {
  return !from ? 'No recorded origin' : from === 'file' ? 'Local file' : from.url
}

export function changes({ installed, candidate, manifest, changed, uses }: Inspection) {
  if (installed.install_blocked !== null) return []
  const result: string[] = []
  if (installed.state === 'missing') {
    if (installed.origin || uses.length) result.push('The plugin file is missing.')
  } else {
    result.push(changed ? 'The source code changes.' : 'The source code is unchanged.')
  }
  if (installed.origin && origin(installed.origin) !== origin(candidate.origin)) {
    result.push('Previous origin · ' + origin(installed.origin))
  }
  const removed = (installed.approved_hosts ?? installed.hosts).filter(host => !manifest.hosts.includes(host))
  if (removed.length) result.push('Hosts removed · ' + removed.join(', '))
  if (installed.api_version === null) {
    if (installed.state !== 'missing') result.push('fft couldn’t read the current plugin to compare its options and fields.')
    return result
  }
  if (installed.description !== manifest.description) result.push('Previous description · ' + (installed.description ?? 'None'))
  if (installed.hooks.includes('fetch') !== manifest.fetch) result.push(manifest.fetch ? 'Can now provide feeds.' : 'Can no longer provide feeds.')
  if (installed.hooks.includes('transform') !== manifest.transform) result.push(manifest.transform ? 'Can now change articles.' : 'Can no longer change articles.')

  function compare<T>(label: string, before: Record<string, T>, after: Record<string, T>, describe: (value: T) => string) {
    for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
      const previous = Object.hasOwn(before, key) ? describe(before[key]) : null
      const next = Object.hasOwn(after, key) ? describe(after[key]) : null
      if (previous !== next) result.push(`${label} ${key} · ${previous ?? 'added'} → ${next ?? 'removed'}`)
    }
  }
  compare('Option', installed.config, manifest.config, optionType)
  compare('Field', installed.fields, manifest.fields, field => `${field.label} (${field.type})`)
  return result
}

export function optionType(type: string) {
  return type.endsWith('?') ? type.slice(0, -1) + ', optional' : type + ', required'
}
