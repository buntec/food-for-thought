import { expect, test, type Page } from '@playwright/test'
import { button } from './fields'
import { longTitle, serve } from './fixture'
import { openInstaller, openPluginSettings } from './layout'
import { pluginLists, score } from './pluginLists'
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
  // However long the source is, it adds no elements for its lines.
  await expect(source.locator('*')).toHaveCount(0)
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
    await expect(alert(page)).toContainText(message[0].toUpperCase() + message.slice(1))
  }
  expect(requests).toEqual([])
  await file(page).setInputFiles({ name: 'invalid.lua', mimeType: '', buffer: Buffer.from('not Lua') })
  for (const [status, code, problem, message] of [
    [400, 'invalid_request', null, '<img src=x> syntax error'],
    [502, 'fetch_failed', 'unreachable', 'connection refused'],
    [400, 'invalid_request', null, 'received HTML, supply the raw Luau plugin file'],
  ] as const) {
    await page.route('**/api/plugins/inspect', route => route.fulfill({ status, json: { code, problem, message } }))
    if (problem) await address(page).fill(url)
    await button(page, 'Review').click()
    await expect(alert(page)).toContainText(message[0].toUpperCase() + message.slice(1))
    await expect(alert(page).locator('img')).toHaveCount(0)
    await expect(button(page, 'Install')).toHaveCount(0)
  }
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
    await expect(dialog).not.toContainText('The source code changes.')
    await expect(dialog).not.toContainText('What changes')
    await expect(dialog).not.toContainText('fft will delete these values')
    await expect(dialog).not.toContainText(/on the next refresh/i)
    await expect(dialog).toContainText('Replacing the plugin with this version would delete')
    await expect(dialog).toContainText('Compatible with this version.')
    await expect(dialog).toContainText('My stories')
    await expect(dialog).toContainText('7 values')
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

test('a source-only first install lists hosts plainly and preserves directional controls only in the request', async ({ page }) => {
  await start(page)
  const review = unused()
  review.manifest.transform = false
  review.manifest.hosts = review.new_hosts = ['source.test']
  review.manifest.description = 'Feed \u202Edescription'
  review.manifest.fields['score.points'].label = 'A\u2066B'
  review.candidate.source = '-- note \u202E hidden\r\n\r\n\nreturn {}'
  review.candidate.origin = { url }
  await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
  await page.route('**/api/plugins/install', route => {
    expect(route.request().postDataJSON().candidate).toEqual(review.candidate)
    return route.fulfill({ status: 204 })
  })
  await address(page).fill(url)
  await button(page, 'Review').click()
  const dialog = page.getByRole('dialog', { name: 'Review plugin' })
  await expect(dialog).toContainText('Feed \\u{202E}description')
  await expect(dialog).toContainText('A\\u{2066}B')
  await expect(dialog).toContainText('source.test')
  await expect(dialog).not.toContainText('New host')
  await expect(dialog).toContainText('Installing won’t subscribe you to a feed.')
  await button(page, 'Source code').click()
  const source = dialog.getByText('-- note \\u{202E} hidden')
  await expect(source).toBeVisible()
  // Copied code still runs, with nothing added to its empty lines.
  const selected = await source.evaluate(element => {
    getSelection()!.selectAllChildren(element)
    return getSelection()!.toString()
  })
  expect(selected.replaceAll('\r\n', '\n')).toBe('-- note \\u{202E} hidden\n\n\nreturn {}')
  await button(page, 'Install').click()
  await expect(page.getByText('Ready to use as a feed source.')).toBeVisible()
  await expect(page.getByText('Ready to turn on.')).toHaveCount(0)
})

async function openUpdate(page: Page) {
  await serve(page)
  await pluginLists(page, [{ ...score, origin: { url } }])
  await page.goto('/')
  await openPluginSettings(page)
  await button(page, 'Check for update').click()
  const dialog = page.getByRole('dialog', { name: 'Check for update' })
  await expect(dialog).toContainText('Check the recorded address for an update to score.')
  return dialog
}

test('explicit plugin update checks only on request and distinguishes an empty catalog field from lost values', async ({ page }) => {
  const calls: string[] = []
  page.on('request', request => {
    if (request.url().endsWith('/api/plugins/check-update')) calls.push('check')
    if (request.url().endsWith('/api/plugins/install')) calls.push('install')
  })
  const check = await openUpdate(page)
  const review = replacement()
  review.candidate.update = true
  review.installed.origin = review.candidate.origin
  review.installed.state = 'managed'
  review.installed.overwrite_required = false
  review.losses[0].values = 0
  await page.route('**/api/plugins/check-update', route => {
    expect(route.request().postDataJSON()).toEqual({ name: 'score' })
    return route.fulfill({ json: review })
  })
  await page.route('**/api/plugins/install', route => {
    expect(route.request().postDataJSON()).toEqual({ candidate: review.candidate, overwrite: false })
    return route.fulfill({ status: 204 })
  })
  expect(calls).toEqual([])
  await check.getByRole('button', { name: 'Check for update' }).click()
  for (const step of ['Review update', 'Plugin installed']) {
    const dialog = page.getByRole('dialog', { name: step })
    await expect(dialog).toContainText('Field changes without stored values')
    await expect(dialog).toContainText('score.points (text → number)')
    await expect(dialog).not.toContainText('Stored field values at risk')
    if (step === 'Review update') await button(page, 'Update').click()
  }
  await page.getByRole('dialog', { name: 'Plugin installed' }).getByRole('button', { name: 'Done' }).click()
  await expect(button(page, 'Check for update')).toBeFocused()
  expect(calls).toEqual(['check', 'install'])
})

test('a changed name and a blocked plugin update explain why no review is available', async ({ page }) => {
  const dialog = await openUpdate(page)
  const { installed } = replacement()
  installed.origin = { url }
  installed.install_blocked = 'plugins directory is read-only or unavailable'
  await page.route('**/api/plugins/check-update', route => route.fulfill({
    status: 409, json: { code: 'conflict', message: installed.install_blocked },
  }))
  await page.route('**/api/plugins/check-update', route => route.fulfill({
    status: 400, json: { code: 'invalid_request', message: 'update changed plugin name from score to different' },
  }), { times: 1 })
  await page.route('**/api/plugins', route => route.fulfill({ json: [installed] }))
  await dialog.getByRole('button', { name: 'Check for update' }).click()
  await expect(dialog).toContainText('must keep the same plugin name')
  await expect(dialog).toContainText('from score to different')
  await dialog.getByRole('button', { name: 'Check for update' }).click()
  await expect(dialog).toContainText('Couldn’t check for an update')
  await expect(dialog).toContainText('directory is read-only or unavailable')
  await expect(dialog).not.toContainText('out of date')
  await expect(button(page, 'Check for update')).toHaveCount(0)
  await expect(button(page, 'Update')).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Done' }).click()
  await expect(page.getByRole('dialog', { name: 'Manage plugins' })).toContainText('directory is read-only')
})

test('a stale plugin update can be checked again when inventory still allows it', async ({ page }) => {
  const dialog = await openUpdate(page)
  const review = replacement()
  review.candidate.update = true
  review.installed.origin = review.candidate.origin
  let checks = 0
  await page.route('**/api/plugins/check-update', route => {
    checks++
    return route.fulfill({ json: review })
  })
  await page.route('**/api/plugins/install', route => route.fulfill({
    status: 409, json: { code: 'conflict', message: 'affected uses changed' },
  }))
  await dialog.getByRole('button', { name: 'Check for update' }).click()
  await confirm(page).check()
  await button(page, 'Update').click()
  await expect(dialog).toContainText('out of date')
  await expect(button(page, 'Review again')).toBeEnabled()
  expect(checks).toBe(1)
  await button(page, 'Review again').click()
  await expect(confirm(page)).not.toBeChecked()
  await expect(button(page, 'Update')).toBeDisabled()
  expect(checks).toBe(2)
})

test('an unexpected install response cannot report success or reuse the review', async ({ page }) => {
  const requests = await start(page)
  await page.route('**/api/plugins/inspect', route => route.fulfill({ json: unused() }))
  await page.route('**/api/plugins/install', route => route.fulfill({ status: 200, json: { error: 'Sign in' } }))
  await page.route('**/api/plugins', route => route.fulfill({ json: [] }))
  await file(page).setInputFiles({ name: 'score.lua', mimeType: '', buffer: Buffer.from(unused().candidate.source) })
  await button(page, 'Review').click()
  await button(page, 'Install').click()
  await expect(alert(page)).toContainText('Couldn’t confirm installation')
  await expect(button(page, 'Review again')).toBeEnabled()
  await expect.poll(() => requests).toEqual(['/api/plugins/inspect', '/api/plugins/install', '/api/plugins'])
})

test('an unrecognized proxy error keeps the plugin chooser usable', async ({ page }) => {
  await start(page)
  await page.route('**/api/plugins/inspect', route => route.fulfill({ status: 502, json: { code: 'bad_gateway' } }))
  await address(page).fill(url)
  await button(page, 'Review').click()
  await expect(alert(page)).toContainText('Request failed (502)')
  await expect(address(page)).toBeEditable()
})
