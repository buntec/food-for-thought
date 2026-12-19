import { expect, test, type Locator, type Page } from '@playwright/test'
import jsQR from 'jsqr'
import type { TailscaleStatus } from '../src/api.generated'
import { serve, tailscale } from './fixture'
import { openFeeds, settle } from './layout'

const { off, starting, on, problem } = tailscale
const button = (scope: Page | Locator, name: string) => scope.getByRole('button', { name, exact: true })

/** Opens one of the dialogs. Change `server.status` to what fft should answer from then on, or null if it can't be reached. */
async function open(page: Page, name: 'Settings' | 'Open on phone', status: TailscaleStatus) {
  await serve(page)
  const server = { status: status as TailscaleStatus | null, switched: starting as TailscaleStatus, puts: [] as boolean[] }
  await page.route('**/api/tailscale', async route => {
    if (!server.status) return route.abort()
    if (route.request().method() === 'PUT') {
      const { enabled } = route.request().postDataJSON()
      server.puts.push(enabled)
      server.status = enabled ? server.switched : off
    }
    await route.fulfill({ json: server.status })
  })
  await page.goto('/')
  await openFeeds(page)
  await button(page, name).click()
  return { server, dialog: page.getByRole('dialog', { name, exact: true }) }
}

/** Reads the QR code from a picture of it, as a phone's camera would. */
async function scan(page: Page, code: Locator) {
  await settle(page)
  await code.scrollIntoViewIfNeeded()
  const picture = (await code.screenshot()).toString('base64')
  const { data, width, height } = await page.evaluate(async picture => {
    const image = await createImageBitmap(await (await fetch('data:image/png;base64,' + picture)).blob())
    const context = new OffscreenCanvas(image.width, image.height).getContext('2d')!
    context.drawImage(image, 0, 0)
    return { data: [...context.getImageData(0, 0, image.width, image.height).data], width: image.width, height: image.height }
  }, picture)
  // Many scanners can't read light codes on dark, so this must not try that either.
  return jsQR(new Uint8ClampedArray(data), width, height, { inversionAttempts: 'dontInvert' })?.data
}

test('settings turn access on and off', async ({ page }) => {
  const { server, dialog } = await open(page, 'Settings', off)
  const access = dialog.getByRole('switch', { name: 'Tailscale access' })
  const state = dialog.getByRole('status', { name: 'Tailscale status' })
  await expect(state).toHaveText('Off')
  await expect(access).not.toBeChecked()
  await expect(dialog.getByText('Everyone allowed shares this library.')).toBeVisible()
  await access.click()
  await expect(state).toHaveText('Setting up…')
  await expect(access).toBeChecked()
  server.status = on
  await expect(state).toHaveText('Available on your tailnet')
  await expect(dialog.getByText(on.url)).toBeVisible()
  for (const login of on.logins) await expect(dialog.getByRole('listitem').filter({ hasText: login })).toBeVisible()
  // This page doesn't need Tailscale, so there is nothing to warn about.
  await access.click()
  await expect(state).toHaveText('Off')
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(dialog.getByText(on.url)).toHaveCount(0)
  expect(server.puts).toEqual([true, false])
})

test('settings follow changes made elsewhere and lead to the code', async ({ page }) => {
  const { server, dialog } = await open(page, 'Settings', on)
  await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toHaveText('Available on your tailnet')
  server.status = off
  await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toHaveText('Off', { timeout: 10_000 })
  server.status = on
  await button(dialog, 'Open on phone').click({ timeout: 10_000 })
  await expect(page.getByRole('dialog', { name: 'Open on phone' }).getByRole('img', { name: /^QR code/ })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(await page.getByRole('dialog', { name: 'Navigation' }).count())
})

test('a problem says what to do and goes away once solved', async ({ page }) => {
  const { server, dialog } = await open(page, 'Settings', problem)
  const state = dialog.getByRole('status', { name: 'Tailscale status' })
  await expect(state).toContainText('Not available yet')
  await expect(state).toContainText('HTTPS is off for your tailnet')
  await expect(state).toContainText(problem.problem.message)
  await expect(dialog.getByRole('switch', { name: 'Tailscale access' })).toBeChecked()
  const link = dialog.getByRole('link', { name: /^Enable HTTPS/ })
  await expect(link).toHaveAttribute('href', problem.problem.link)
  await expect(link).toHaveAttribute('target', '_blank')
  // Without a link, and with words from Tailscale that must stay text.
  server.status = { ...problem, problem: { code: 'failed', link: null, message: 'Tailscale reported a problem: <b>odd</b>' } }
  await expect(state).toContainText('<b>odd</b>')
  await expect(state.getByRole('link')).toHaveCount(0)
  server.switched = on
  await button(dialog, 'Try again').click()
  await expect(state).toHaveText('Available on your tailnet')
  expect(server.puts).toEqual([true])
  // The button is gone, but the keyboard stays where it was.
  await expect(state).toBeFocused()
})

test('every problem has a title of its own', async ({ page }) => {
  const { server, dialog } = await open(page, 'Settings', problem)
  const titles = {
    missing: 'Tailscale wasn’t found', outdated: 'Tailscale is too old', stopped: 'Tailscale isn’t running',
    signed_out: 'Tailscale is signed out', needs_approval: 'This machine needs approval', permission: 'fft needs permission',
    no_owner: 'Nobody is allowed yet', no_port: 'No port is free', failed: 'Tailscale access failed',
  } as const
  test.slow()
  for (const [code, title] of Object.entries(titles)) {
    server.status = { ...problem, problem: { code: code as keyof typeof titles, link: null, message: 'Do this: ' + code } }
    await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toContainText(title)
    await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toContainText('Do this: ' + code)
  }
})

test('turning access off while connected through it warns first', async ({ page, baseURL }) => {
  const { server, dialog } = await open(page, 'Settings', { ...on, url: baseURL! })
  const access = dialog.getByRole('switch', { name: 'Tailscale access' })
  const warning = page.getByRole('alertdialog', { name: 'Turn off Tailscale access?' })
  for (const leave of [() => button(warning, 'Cancel').click(), () => page.keyboard.press('Escape')]) {
    await access.click()
    await expect(warning).toContainText('it will stop working here')
    await leave()
    await expect(warning).toHaveCount(0)
    await expect(dialog).toBeVisible()
    await expect(access).toBeChecked()
  }
  expect(server.puts).toEqual([])
  await access.click()
  await button(warning, 'Turn off').click()
  await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toContainText('This page is now disconnected')
  expect(server.puts).toEqual([false])
  // It can't be reached any more, which is no surprise by now.
  server.status = null
  await expect(access).toBeDisabled()
  await page.waitForTimeout(6000)
  await expect(dialog.getByRole('alert')).toHaveCount(0)
})

test('the code holds only the address and scans in both color schemes', async ({ page, context }) => {
  const { dialog } = await open(page, 'Open on phone', on)
  const code = dialog.getByRole('img', { name: 'QR code for ' + on.url })
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    expect(await scan(page, code), colorScheme).toBe(on.url)
  }
  await page.emulateMedia({ forcedColors: 'active', colorScheme: 'dark' })
  expect(await scan(page, code), 'high contrast').toBe(on.url)
  await page.emulateMedia({ forcedColors: 'none' })
  await expect(dialog.getByText('same tailnet')).toBeVisible()
  await expect(dialog.getByText('Everyone allowed shares this library.')).toBeVisible()
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await dialog.getByRole('button', { name: /^Copy/ }).click()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(on.url)
})

test('opening on a phone offers to turn access on', async ({ page }) => {
  const { server, dialog } = await open(page, 'Open on phone', off)
  await expect(dialog.getByRole('img')).toHaveCount(0)
  await button(dialog, 'Turn on Tailscale access').click()
  const state = dialog.getByRole('status', { name: 'Tailscale status' })
  await expect(state).toHaveText('Setting up…')
  await expect(state).toBeFocused()
  server.status = problem
  await expect(button(dialog, 'Try again')).toBeVisible()
  server.status = on
  await expect(dialog.getByRole('img', { name: /^QR code/ })).toBeVisible()
  expect(server.puts).toEqual([true])
})

test('what is shown goes away while fft can’t be reached', async ({ page }) => {
  for (const name of ['Open on phone', 'Settings'] as const) {
    const { server, dialog } = await open(page, name, on)
    const state = dialog.getByRole('status', { name: 'Tailscale status' })
    await expect(dialog.getByText(on.url)).toBeVisible()
    server.status = null
    await expect(dialog.getByRole('alert')).toContainText('Couldn’t reach fft', { timeout: 10_000 })
    await expect(state).toHaveText('Current state unknown')
    await expect(dialog.getByText(on.url)).toHaveCount(0)
    await expect(dialog.getByRole('img', { name: /^QR code/ })).toHaveCount(0)
    if (name === 'Settings') await expect(dialog.getByRole('switch', { name: 'Tailscale access' })).toBeDisabled()
    server.status = on
    await expect(state).toHaveText('Available on your tailnet')
    await expect(dialog.getByRole('alert')).toHaveCount(0)
    await expect(dialog.getByText(on.url)).toBeVisible()
    await page.unrouteAll()
    await page.goto('about:blank')
  }
})

/** Shortens the time limit that only requests about Tailscale have. */
const hurry = (page: Page) => page.addInitScript(() => {
  const timeout = AbortSignal.timeout.bind(AbortSignal)
  AbortSignal.timeout = limit => timeout(limit === 10_000 ? 1000 : limit)
})

test('an address goes away when fft stops answering', async ({ page }) => {
  await hurry(page)
  const { dialog } = await open(page, 'Open on phone', on)
  await expect(dialog.getByRole('img', { name: /^QR code/ })).toBeVisible()
  let stalls = true
  await page.route('**/api/tailscale', route => stalls ? undefined : route.fallback())
  await expect(dialog.getByRole('alert')).toContainText('Couldn’t reach fft', { timeout: 10_000 })
  await expect(dialog.getByRole('img', { name: /^QR code/ })).toHaveCount(0)
  stalls = false
  await expect(dialog.getByRole('img', { name: /^QR code/ })).toBeVisible({ timeout: 10_000 })
  await expect(dialog.getByRole('alert')).toHaveCount(0)
})

/** Loses every answer to a change. Returns how to answer the next status requests, which fail until then. */
async function lose(page: Page, { stalls = false } = {}) {
  let status: TailscaleStatus | null = null
  let puts = 0
  await page.route('**/api/tailscale', route => {
    if (route.request().method() === 'PUT') {
      puts++
      return stalls ? undefined : route.abort()
    }
    return status ? route.fulfill({ json: status }) : route.abort()
  })
  return { answer: (next: TailscaleStatus) => { status = next }, puts: () => puts }
}

for (const stalls of [false, true]) test(`a change whose answer ${stalls ? 'never comes' : 'gets lost'} is checked afterwards`, async ({ page }) => {
  if (stalls) await hurry(page)
  const { dialog } = await open(page, 'Settings', off)
  const access = dialog.getByRole('switch', { name: 'Tailscale access' })
  const state = dialog.getByRole('status', { name: 'Tailscale status' })
  const alert = dialog.getByRole('alert')
  await expect(access).toBeEnabled()
  const server = await lose(page, { stalls })
  await access.click()
  await expect(alert).toContainText('It may have made the change or not')
  await expect(state).toHaveText('Current state unknown')
  // It did arrive.
  server.answer(on)
  await expect(state).toHaveText('Available on your tailnet')
  await expect(access).toBeChecked()
  await expect(alert).toHaveCount(0)
  // This one didn't.
  await access.click()
  await expect(alert).toContainText('Tailscale access didn’t change')
  await expect(state).toHaveText('Available on your tailnet')
  // Or it only took longer.
  server.answer(off)
  await expect(state).toHaveText('Off', { timeout: 10_000 })
  await expect(alert).toHaveCount(0)
  // That is settled, so a later change elsewhere is no failure.
  server.answer(on)
  await expect(state).toHaveText('Available on your tailnet', { timeout: 10_000 })
  await expect(alert).toHaveCount(0)
  expect(server.puts()).toBe(2)
})

test('losing the answer when turning access off through it', async ({ page, baseURL }) => {
  const { dialog } = await open(page, 'Settings', { ...on, url: baseURL! })
  await expect(dialog.getByText(baseURL!)).toBeVisible()
  const server = await lose(page)
  await dialog.getByRole('switch', { name: 'Tailscale access' }).click()
  await button(page.getByRole('alertdialog'), 'Turn off').click()
  await expect(dialog.getByRole('alert')).toContainText('Tailscale access may be off by now')
  server.answer(off)
  await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toContainText('This page is now disconnected')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
})

test('a change that fft refuses says so', async ({ page }) => {
  const { dialog } = await open(page, 'Settings', off)
  const access = dialog.getByRole('switch', { name: 'Tailscale access' })
  await expect(access).toBeEnabled()
  await page.route('**/api/tailscale', route => route.request().method() === 'PUT' ? route.fulfill({ status: 500,
    json: { code: 'internal', message: '', problem: null, retry_after_seconds: null } }) : route.fallback())
  await access.click()
  await expect(dialog.getByRole('alert')).toContainText('fft couldn’t do that')
  await expect(dialog.getByRole('status', { name: 'Tailscale status' })).toHaveText('Off')
  await expect(access).not.toBeChecked()
})
