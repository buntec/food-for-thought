import { expect, test, type Page } from '@playwright/test'
import { button } from './fields'
import { longTitle, serve } from './fixture'
import { openInstaller } from './layout'
import { replacement, unused } from './pluginReviews'

const url = 'https://plugins.test/score.lua'
const alert = (page: Page) => page.getByRole('region', { name: 'Install plugin' }).getByRole('alert')
const address = (page: Page) => page.getByLabel('Plugin address')
const file = (page: Page) => page.locator('input[type=file]')
const confirm = (page: Page) => page.getByRole('checkbox', { name: /Replace the existing/ })

async function start(page: Page) {
  const { feeds } = await serve(page)
  feeds[0].custom_title = 'My stories'
  const requests: string[] = []
  page.on('request', request => {
    const target = new URL(request.url())
    if (target.hostname !== '127.0.0.1' || target.pathname.startsWith('/api/plugins')) requests.push(target.pathname)
  })
  await page.goto('/')
  await openInstaller(page)
  return requests
}

test('chooses a local file, reviews plain text and installs the exact unused candidate', async ({ page }) => {
  const requests = await start(page)
  const review = unused()
  const link = page.getByRole('link', { name: /example plugins on GitHub/ })
  await expect(link).toHaveAttribute('href', 'https://github.com/buntec/food-for-thought/tree/main/examples/plugins')
  await expect(link).toHaveAttribute('target', '_blank')
  await page.route('**/api/plugins/inspect', route => {
    expect(route.request().postDataJSON()).toEqual({ source: review.candidate.source })
    return route.fulfill({ json: review })
  })
  await page.route('**/api/plugins/install', route => {
    expect(route.request().postDataJSON()).toEqual({ candidate: review.candidate, overwrite: false })
    return route.fulfill({ status: 204 })
  })
  await address(page).fill(url)
  await file(page).setInputFiles({ name: 'my file.lua', mimeType: 'application/octet-stream', buffer: Buffer.from(review.candidate.source) })
  await expect(address(page)).toHaveValue('')
  await button(page, 'Review').press('Enter')
  const region = page.getByRole('region', { name: 'Review plugin' })
  await expect(region).toBeFocused()
  await expect(region).toContainText('<img src=x> Scores')
  for (const text of ['my file.lua', 'cannot make network requests', 'requires another review', 'scale · number, optional',
    'Points · score.points (number)', 'No current uses', 'Install only plugins you trust']) await expect(region).toContainText(text)
  const source = region.getByText(/-- <img/)
  await expect(source).toBeHidden()
  await button(page, 'Source code').press('Enter')
  await expect(source).toBeVisible()
  expect(await source.textContent()).toEqual(review.candidate.source)
  await expect(region.locator('img')).toHaveCount(0)
  await button(page, 'Install').click()
  await expect(page.getByText('Ready to turn on.')).toBeVisible()
  await button(page, 'Done').click()
  await expect(button(page, 'Install plugin')).toBeFocused()
  expect(requests).toEqual(['/api/plugins/inspect', '/api/plugins/install'])
})

test('invalid files, an unreachable server and HTML never reach confirmation', async ({ page }) => {
  const requests = await start(page)
  for (const [name, buffer, message] of [
    ['test.txt', Buffer.from(''), '.lua file'], ['test.lua', Buffer.alloc(262145), '256 KiB'],
    ['test.lua', Buffer.from([255]), 'UTF-8'],
  ] as const) {
    await file(page).setInputFiles({ name, mimeType: '', buffer })
    await button(page, 'Review').click()
    await expect(alert(page)).toContainText(message)
  }
  expect(requests).toEqual([])
  await file(page).setInputFiles({ name: 'invalid.lua', mimeType: '', buffer: Buffer.from('not Lua') })
  for (const [status, code, problem, message] of [
    [400, 'invalid_request', null, '<img src=x> syntax error'],
    [502, 'fetch_failed', 'unreachable', 'connection refused'],
    [400, 'invalid_request', null, 'received HTML, supply the raw Luau plugin file'],
    [400, 'invalid_request', null, 'update changed plugin name from score to other'],
  ] as const) {
    await page.route('**/api/plugins/inspect', route => route.fulfill({ status, json: { code, problem, message } }))
    if (problem) await address(page).fill(url)
    await button(page, 'Review').click()
    await expect(alert(page)).toContainText(message)
    await expect(alert(page).locator('img')).toHaveCount(0)
    await expect(button(page, 'Install')).toHaveCount(0)
  }
  await expect(alert(page)).toContainText('must keep the same plugin name')
})

test('restoring a missing file warns about existing assignments and OPML sources before and after', async ({ page }) => {
  await start(page)
  const review = replacement()
  review.installed = { ...unused().installed, feeds: review.installed.feeds }
  await page.route('**/api/plugins/inspect', route => {
    expect(route.request().postDataJSON()).toEqual({ url })
    return route.fulfill({ json: review })
  })
  await page.route('**/api/plugins/install', route => route.fulfill({ status: 204 }))
  await address(page).fill(url)
  await address(page).press('Enter')
  for (const step of ['Review plugin', 'Plugin installed']) {
    const dialog = page.getByRole('dialog', { name: step })
    for (const text of ['Already in use', 'All feeds', 'My stories', 'unknown option limit', 'Source for ' + longTitle,
      'OPML', 'next refresh', '7 values']) await expect(dialog).toContainText(text)
    await expect(dialog).not.toContainText('Ready to turn on')
    if (step === 'Review plugin') {
      await expect(dialog).toContainText('file is missing')
      await button(page, 'Install').click()
    }
  }
})

test('a stale replacement requires explicit review and a fresh overwrite choice even for identical bytes', async ({ page }) => {
  const requests = await start(page)
  const review = replacement()
  await page.route('**/api/plugins', route => route.fulfill({ json: [review.installed] }))
  await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
  await page.route('**/api/plugins/install', route => {
    expect(route.request().postDataJSON()).toEqual({ candidate: review.candidate, overwrite: true })
    if (review.candidate.token === 'fresh') return route.fulfill({ status: 204 })
    return route.fulfill({ status: 409, json: { code: 'conflict', message: 'affected uses changed' } })
  })
  await address(page).fill(url)
  await button(page, 'Review').click()
  const dialog = page.getByRole('dialog', { name: 'Review update' })
  for (const text of [url, 'source code changes', 'New host · new.test', 'Hosts removed · old.test', 'send data',
    'Option limit', 'Field score.points', 'text → number', '7 values', 'My stories']) await expect(dialog).toContainText(text)
  await expect(button(page, 'Update')).toBeDisabled()
  await confirm(page).check()
  await button(page, 'Update').click()
  await expect(alert(page)).toContainText('out of date')
  await expect(button(page, 'Update')).toHaveCount(0)
  await expect.poll(() => requests).toEqual(['/api/plugins/inspect', '/api/plugins/install', '/api/plugins'])
  review.candidate.token = 'fresh'
  review.installed.state = 'unmanaged'
  review.changed = false
  review.new_hosts = review.manifest.hosts = ['another.test']
  await button(page, 'Review again').click()
  await expect(dialog).toContainText('New host · another.test')
  await expect(dialog).toContainText('source code is unchanged')
  await expect(dialog).toContainText('fft didn’t install')
  await expect(confirm(page)).not.toBeChecked()
  await expect(button(page, 'Update')).toBeDisabled()
  await confirm(page).check()
  await button(page, 'Update').click()
  await expect(button(page, 'Done')).toBeVisible()
  expect(requests.slice(3)).toEqual(['/api/plugins/inspect', '/api/plugins/install'])
})

test('external management and a read-only directory preclude replacement', async ({ page }) => {
  const requests = await start(page)
  const review = replacement()
  await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
  await address(page).fill(url)
  for (const [state, reason] of [['symlink', 'symbolic link'], ['managed', 'plugins directory is read-only']] as const) {
    review.installed.state = state
    review.installed.install_blocked = reason
    await address(page).press('Enter')
    const dialog = page.getByRole('dialog', { name: 'Review update' })
    await expect(dialog).toContainText(reason)
    await expect(confirm(page)).toHaveCount(0)
    await expect(button(page, 'Update')).toHaveCount(0)
    await button(page, 'Back').click()
  }
  await page.keyboard.press('Escape')
  await expect(button(page, 'Install plugin')).toBeFocused()
  expect(requests).toEqual(['/api/plugins/inspect', '/api/plugins/inspect'])
})

test('a fresh review cannot silently switch to another plugin after a lost response', async ({ page }) => {
  const requests = await start(page)
  const review = replacement()
  review.installed.overwrite_required = false
  review.installed.state = 'managed'
  review.installed.approved_hosts = []
  review.new_hosts = review.manifest.hosts
  review.manifest.fetch = false
  review.uses[2].problem = 'missing fetch hook'
  await page.route('**/api/plugins', route => route.fulfill({ json: [review.installed] }))
  await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
  await page.route('**/api/plugins/install', route => route.abort())
  await address(page).fill(url)
  await button(page, 'Review').click()
  await expect(page.getByText('The current approval allows no network requests.')).toBeVisible()
  await expect(page.getByText('This version can’t provide a feed.')).toBeVisible()
  await button(page, 'Update').click()
  await expect(page.getByText(/Couldn’t confirm installation/)).toBeVisible()
  await expect.poll(() => requests).toEqual(['/api/plugins/inspect', '/api/plugins/install', '/api/plugins'])
  review.candidate.name = review.manifest.name = 'different'
  await button(page, 'Review again').click()
  await expect(page.getByText(/name changed from score to different/)).toBeVisible()
  await expect(button(page, 'Install')).toHaveCount(0)
  expect(requests.slice(3)).toEqual(['/api/plugins/inspect'])
})

test('cancelling a download aborts the review and returns to Settings', async ({ page }) => {
  await start(page)
  await page.route('**/api/plugins/inspect', () => {})
  const download = page.waitForRequest('**/api/plugins/inspect')
  await address(page).fill(url)
  await button(page, 'Review').click()
  const request = await download
  await page.keyboard.press('Escape')
  await expect(button(page, 'Install plugin')).toBeFocused()
  await expect.poll(() => request.failure()?.errorText).toContain('ABORTED')
})
