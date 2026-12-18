import { renderToStaticMarkup } from 'react-dom/server'
import { expect, test } from 'vitest'
import SignIn from './SignIn'

test('requests the current password and starts with sign-in disabled', () => {
  const html = renderToStaticMarkup(<SignIn />)
  expect(html).toContain('type="password"')
  expect(html).toContain('current-password')
  expect(html).toContain('aria-disabled="true"')
  expect(html).toContain('Sign in')
})
