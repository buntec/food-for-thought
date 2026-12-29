import { afterEach, expect, test, vi } from 'vitest'
import { QueryClient, QueryObserver } from '@tanstack/react-query'
import { replacement, unused } from '../browser/pluginReviews'
import { canCheckUpdate, changes, diagnostic, inspect, install, refreshPlugins, removePlugin, visibleText } from './pluginInstall'
import { api, RequestError } from './reading'

afterEach(() => vi.unstubAllGlobals())

const signal = new AbortController().signal

test.each(['invalidate', 'reload'] as const)('%s discards an inventory read started before the install', async mode => {
  const client = new QueryClient()
  const queryKey = ['plugins']
  const fresh = [replacement().installed]
  let finish!: (response: Response) => void
  const old = new Promise<Response>(resolve => { finish = resolve })
  const fetch = vi.fn().mockReturnValueOnce(old).mockResolvedValueOnce(Response.json(fresh))
  vi.stubGlobal('fetch', fetch)
  const observer = new QueryObserver(client, { queryKey, queryFn: () => api('plugins') })
  const stop = observer.subscribe(() => {})
  const refresh = refreshPlugins(client, mode)
  finish(Response.json([]))
  const result = await refresh
  if (mode === 'reload') expect(result).toEqual(fresh)
  expect(client.getQueryData(queryKey)).toEqual(fresh)
  stop()
  client.clear()
})

test.each([
  [new File(['bad'], 'bad.txt'), '.lua'],
  [new File([new Uint8Array(256 * 1024 + 1)], 'big.lua'), '256 KiB'],
  [new File([new Uint8Array([0xff])], 'binary.lua'), 'UTF-8'],
] as const)('rejects invalid local input %s before sending it', async (file, reason) => {
  const fetch = vi.fn()
  vi.stubGlobal('fetch', fetch)
  await expect(inspect(file, signal)).rejects.toThrow(reason)
  expect(fetch).not.toHaveBeenCalled()
})

test('preserves a BOM and CRLF through review and confirmation of an absent destination', async () => {
  const review = unused()
  const fetch = vi.fn().mockResolvedValueOnce(Response.json(review)).mockResolvedValueOnce(new Response(null, { status: 204 }))
  vi.stubGlobal('fetch', fetch)
  const source = review.candidate.source
  const result = await inspect(new File([source], 'download.lua'), signal)
  expect(fetch).toHaveBeenCalledWith('/api/plugins/inspect', expect.objectContaining({ body: JSON.stringify({ source }) }))
  expect(result.uses).toEqual([])
  expect(changes(result)).toEqual([])
  await install(result, true)
  expect(fetch).toHaveBeenLastCalledWith('/api/plugins/install', expect.objectContaining({
    body: JSON.stringify({ candidate: review.candidate, overwrite: false }),
  }))
  expect(fetch).toHaveBeenCalledTimes(2)
})

test('an explicit update uses the recorded address and rejects a changed name', async () => {
  const fetch = vi.fn().mockResolvedValueOnce(Response.json(unused()))
  vi.stubGlobal('fetch', fetch)
  await expect(inspect({ name: 'other' }, signal)).rejects.toThrow('changed from other to score')
  expect(fetch).toHaveBeenCalledWith('/api/plugins/check-update', expect.objectContaining({ body: '{"name":"other"}', signal }))
})

test('only a recorded address and an eligible destination allow an update check', () => {
  const { installed, candidate } = replacement()
  expect(canCheckUpdate(installed)).toBe(false)
  expect(canCheckUpdate({ ...installed, origin: null })).toBe(false)
  expect(canCheckUpdate({ ...installed, origin: candidate.origin })).toBe(true)
  expect(canCheckUpdate({ ...installed, origin: candidate.origin, install_blocked: 'read-only' })).toBe(false)
})

test('a proxy response cannot confirm removal or trigger another attempt', async () => {
  const fetch = vi.fn().mockResolvedValueOnce(Response.json({ error: 'Sign in' }))
  vi.stubGlobal('fetch', fetch)
  await expect(removePlugin({ name: 'score', version: 'old' })).rejects.toThrow('removal confirmation')
  expect(fetch).toHaveBeenCalledTimes(1)
})

test('a stale update does not cause a download or an install retry', async () => {
  const review = replacement()
  const fetch = vi.fn().mockResolvedValueOnce(Response.json(review))
    .mockResolvedValueOnce(Response.json({ code: 'conflict' }, { status: 409 }))
  vi.stubGlobal('fetch', fetch)
  const result = await inspect(' https://plugins.test/score.lua ', signal)
  expect(fetch).toHaveBeenCalledWith('/api/plugins/inspect', expect.objectContaining({ body: '{"url":"https://plugins.test/score.lua"}', signal }))
  await expect(install(result, true)).rejects.toMatchObject({ status: 409 })
  expect(fetch).toHaveBeenCalledTimes(2)
  expect(fetch).toHaveBeenLastCalledWith('/api/plugins/install', expect.objectContaining({
    body: JSON.stringify({ candidate: review.candidate, overwrite: true }),
  }))
})

test('declining overwrite or a managed destination prevents a write', async () => {
  const fetch = vi.fn()
  vi.stubGlobal('fetch', fetch)
  const review = replacement()
  await expect(install(review, false)).rejects.toThrow()
  review.installed.install_blocked = 'symbolic link'
  await expect(install(review, true)).rejects.toThrow()
  expect(fetch).not.toHaveBeenCalled()
})

test('compares declarations and approvals even for the same bytes, and recognizes missing files in use', () => {
  const review = replacement()
  review.changed = false
  expect(changes(review)).toEqual(expect.arrayContaining([
    'The source code is unchanged.', 'Hosts removed · old.test', 'Can now provide feeds.',
    'Option limit · number, required → removed', 'Field score.points · Points (text) → Points (number)',
  ]))
  review.installed = unused().installed
  expect(changes(review)).toEqual(['The plugin file is missing.'])
})

test('makes directional controls visible without changing the original source on install', async () => {
  const review = unused()
  const source = '-- مرحبا \u061c\u200e\u200f\u202a\u202b\u202c\u202d\u202e\u2066\u2067\u2068\u2069'
  review.candidate.source = source
  const fetch = vi.fn().mockResolvedValueOnce(new Response(null, { status: 204 }))
  vi.stubGlobal('fetch', fetch)
  expect(visibleText(review.candidate.source)).toBe('-- مرحبا \\u{061C}\\u{200E}\\u{200F}\\u{202A}\\u{202B}\\u{202C}'
    + '\\u{202D}\\u{202E}\\u{2066}\\u{2067}\\u{2068}\\u{2069}')
  await install(review, false)
  expect(JSON.parse(fetch.mock.calls[0][1].body).candidate.source).toBe(source)
})

test('separates validation and download diagnostics from the retry time', () => {
  expect(diagnostic(new RequestError(502, {
    code: 'fetch_failed', message: 'connection failed.', problem: 'unreachable', retry_after_seconds: 34,
  }))).toBe('fft couldn’t reach this address. Connection failed. Wait at least 34 seconds before trying again.')
  expect(diagnostic(new RequestError(400, {
    code: 'invalid_url', message: 'invalid HTTP URL', problem: null, retry_after_seconds: null,
  }))).toBe('Enter a full address, such as https://example.org/plugin.lua.')
  for (const [message, expected] of [
    ['received HTML', 'Received HTML.'], ['<b>parse error</b>', '<b>parse error</b>.'],
    ['error \u202Ehere', 'Error \\u{202E}here.'], ['', ''],
    ['update changed plugin name from score to other', 'An update must keep the same plugin name. Update changed plugin name from score to other.'],
  ]) {
    expect(diagnostic(new RequestError(400, { code: 'invalid_request', message, problem: null, retry_after_seconds: null }))).toBe(expected)
  }
})
