// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import { Reader } from './Reader'
import SignIn from './SignIn'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

function mockFetch(status: number | 'offline', body: object | null = null) {
  const request = vi.fn()
  if (status === 'offline') request.mockRejectedValue(new TypeError('offline'))
  else request.mockResolvedValue(new Response(body && JSON.stringify(body), { status }))
  vi.stubGlobal('fetch', request)
  return request
}

test.each([
  [200, 'All feeds'],
  [401, 'Password'],
  [403, 'Unable to open the reader'],
  ['offline', 'Unable to open the reader'],
] as const)('Reader handles health response %s', async (status, text) => {
  const request = mockFetch(status, status === 200 ? { password: true } : null)
  // jsdom has no event streams.
  vi.stubGlobal('EventSource', class extends EventTarget { close() {} })
  render(<Reader />)
  await screen.findAllByText(text)
  expect(request).toHaveBeenCalledWith('/api/health', expect.anything())
})

test.each([
  [204, null],
  [401, 'Incorrect password.'],
  [429, 'Too many attempts. Try again in a minute.'],
  [500, 'Unable to sign in. Try again.'],
  ['offline', 'Unable to reach the server. Try again.'],
] as const)('SignIn handles login response %s', async (status, error) => {
  const request = mockFetch(status)
  const signedIn = vi.fn()
  render(<SignIn onSignedIn={signedIn} />)
  const input = screen.getByLabelText('Password')
  expect(input.getAttribute('type')).toBe('password')
  expect(input.getAttribute('autocomplete')).toBe('current-password')
  const submit = screen.getByRole('button', { name: 'Sign in' })
  expect(submit.getAttribute('aria-disabled')).toBe('true')
  fireEvent.change(input, { target: { value: 'test password' } })
  fireEvent.click(submit)
  expect(request).toHaveBeenCalledWith('/api/login', { method: 'POST', body: 'test password' })
  if (error) {
    await screen.findAllByText(error)
    expect(signedIn).not.toHaveBeenCalled()
  } else {
    await waitFor(() => expect(signedIn).toHaveBeenCalledOnce())
  }
})
