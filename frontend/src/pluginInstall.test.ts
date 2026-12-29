import { afterEach, expect, test, vi } from 'vitest'
import { replacement, unused } from '../browser/pluginReviews'
import { changes, diagnostic, inspect, install } from './pluginInstall'
import { RequestError } from './reading'

afterEach(() => vi.unstubAllGlobals())

const signal = new AbortController().signal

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

test('shows download and validation diagnostics including retry time', () => {
  expect(diagnostic(new RequestError(502, {
    code: 'fetch_failed', message: 'connection failed', problem: 'unreachable', retry_after_seconds: 34,
  }))).toContain('couldn’t reach this address. connection failed Wait at least 34 seconds')
  for (const message of ['received HTML', '<b>parse error</b>', 'update changed plugin name from score to other']) {
    expect(diagnostic(new RequestError(400, { code: 'invalid_request', message, problem: null, retry_after_seconds: null }))).toContain(message)
  }
})
