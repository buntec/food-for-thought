import { expect, test } from 'vitest'
import { every, trouble } from './management'
import type { Feed } from './api.generated'

const feed = { source: 'feed', last_error: 'failed', problem: 'server_error', gone_at: null, retry_after_until: null } as Feed

test('describes the state of a failing feed', () => {
  expect(trouble({ ...feed, last_error: null, problem: null })).toBeNull()
  expect(trouble(feed)?.title).toBe('The site has a problem')
  // A removed feed stays removed whatever the last retry said.
  expect(trouble({ ...feed, gone_at: 1 })?.help).toContain('no longer checks')
  const later = Math.floor(Date.now() / 1000) + 600
  expect(trouble({ ...feed, retry_after_until: later })?.help).toContain('fft tries again after')
  expect(trouble({ ...feed, problem: 'rate_limited', retry_after_until: 1 })?.help).not.toContain('tries again after')
  expect(trouble({ ...feed, source: 'plugin:news', problem: 'other' })?.title).toContain('plugin')
  expect(trouble({ ...feed, source: 'plugin:news', problem: 'other' })?.help).not.toContain('address')
  expect(trouble({ ...feed, source: 'css', problem: 'other' })?.help).toContain('selectors')
  expect(trouble({ ...feed, source: 'css' })?.title).toBe('The site has a problem')
})

test('names any refresh interval the CLI can set', () => {
  expect(every(7200)).toBe('Every 2 hours')
  expect(every(86400)).toBe('Every day')
  expect(every(5400)).toBe('Every 90 minutes')
  expect(every(61)).toBe('Every 61 seconds')
  expect(every(1)).toBe('Every second')
})
