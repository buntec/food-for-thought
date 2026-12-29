import { afterEach, expect, test, vi } from 'vitest'
import { readTransforms, saveTransforms } from './reading'

afterEach(() => { vi.unstubAllGlobals() })

test.each([null, 7])('transform writes keep the opening revision for feed %s', async feed => {
  const header = 'X-Transform-Revision'
  const path = feed === null ? '/api/transforms' : '/api/feeds/7/transforms'
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json([], { headers: { [header]: '9007199254740993' } }))
    .mockResolvedValueOnce(Response.json([], { headers: { [header]: '9007199254740994' } }))
    .mockResolvedValueOnce(Response.json({ code: 'conflict' }, { status: 409 }))
  vi.stubGlobal('fetch', fetch)
  const original = await readTransforms(feed)
  await readTransforms(feed)
  const steps = [{ name: 'label' }]
  await expect(saveTransforms(original, steps)).rejects.toMatchObject({ status: 409, detail: { code: 'conflict' } })
  expect(fetch).toHaveBeenCalledTimes(3)
  expect(fetch).toHaveBeenLastCalledWith(path, expect.objectContaining({
    method: 'PUT', body: JSON.stringify(steps),
    headers: { 'Content-Type': 'application/json', [header]: '9007199254740993' },
  }))
})

test('a missing revision cannot start an unconditional edit', async () => {
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json([])))
  await expect(readTransforms(null)).rejects.toThrow('Missing transform revision')
})

test('a revision alone cannot make malformed assignments editable', async () => {
  for (const body of [{}, [null], [{ name: 'label', config: 'private' }]]) {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json(body, { headers: { 'X-Transform-Revision': '1' } })))
    await expect(readTransforms(1)).rejects.toThrow('fft didn’t return a valid plugin list.')
  }
})

test('an empty list loads with its revision and a proxy response cannot confirm a save', async () => {
  const fetch = vi.fn().mockResolvedValueOnce(Response.json([], { headers: { 'X-Transform-Revision': '0' } }))
    .mockResolvedValueOnce(Response.json({}))
  vi.stubGlobal('fetch', fetch)
  const original = await readTransforms(1)
  expect(original).toEqual({ feed: 1, steps: [], revision: '0' })
  await expect(saveTransforms(original, [])).rejects.toThrow('confirm')
})
