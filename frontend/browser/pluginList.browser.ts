import { expect, test, type Page } from '@playwright/test'
import { button } from './fields'
import { serve } from './fixture'
import { isPhone, openFeedPlugins } from './layout'
import { pluginLists, score } from './pluginLists'
import { unused } from './pluginReviews'

const section = (page: Page, name: string) => page.getByRole('region', { name, exact: true })
const tag = (page: Page) => page.getByRole('textbox', { name: 'tag', exact: true })
const saved = (page: Page) => expect(page.getByText('Plugins saved', { exact: true })).toBeVisible()

test('feed plugins wait for all data and retry a failed inventory', async ({ page }) => {
  await serve(page)
  await pluginLists(page, [])
  let finish!: () => void
  const wait = new Promise<void>(resolve => { finish = resolve })
  let failed = true
  await page.route('**/api/plugins', async route => {
    await wait
    return failed ? route.fulfill({ status: 500 }) : route.fallback()
  })
  await page.goto('/')
  await openFeedPlugins(page)
  await expect(page.getByText('Loading plugins…')).toBeVisible()
  finish()
  await expect(page.getByText('Couldn’t load plugins')).toBeVisible()
  failed = false
  await button(page, 'Try again').press('Enter')
  await expect(page.getByText(/No plugins installed/)).toBeVisible()
  await expect(section(page, 'Plugins')).toBeFocused()
  await expect(button(page, 'Install a plugin…')).toBeEnabled()
})

test('feed plugins keep edits when a comparison gets a malformed inventory', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score])
  await page.goto('/')
  await openFeedPlugins(page)
  await button(page, 'Turn on').click()
  await tag(page).fill('draft')
  state.revision++
  await button(page, 'Save').click()
  await page.route('**/api/plugins', route => route.fulfill({ json: {} }), { times: 1 })
  await button(page, 'Reload and compare').click()
  await expect(page.getByText('Couldn’t load plugins')).toBeVisible()
  await expect(tag(page)).toHaveValue('draft')
  await button(page, 'Try again').click()
  await expect(button(page, 'Replace saved list')).toBeEnabled()
  await expect(tag(page)).toHaveValue('draft')
  expect(state.writes).toEqual(['1'])
})

test('feed plugins return from installing unused and restoring assigned plugins', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [])
  const review = unused()
  await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
  await page.route('**/api/plugins/install', route => {
    state.plugins = [score]
    state.revision++
    return route.fulfill({ status: 204 })
  })
  await page.goto('/')
  await openFeedPlugins(page)
  async function install() {
    await button(page, 'Install a plugin…').click()
    await page.getByLabel('Plugin address').fill('https://plugins.test/score.lua')
    await button(page, 'Review').click()
    await button(page, 'Install').click()
    await page.getByRole('dialog', { name: 'Plugin installed' }).getByRole('button', { name: 'Done' }).click()
    await expect(page.getByText('score installed', { exact: true })).toBeVisible()
  }
  await install()
  await button(page, 'Turn on').click()
  await tag(page).fill('custom')
  await button(page, 'Save').click()
  await saved(page)
  expect(state.writes).toEqual(['2'])
  await button(page, 'Done').click()
  state.plugins = [review.installed]
  review.uses = [{ usage: { global: false, id: 1, url: null, hook: 'transform' }, problem: null }]
  await openFeedPlugins(page)
  await expect(page.getByText('Plugin missing.')).toBeVisible()
  await install()
  await expect(page.getByText(/Already in this list/)).toBeVisible()
  await expect(tag(page)).toHaveValue('custom')
  await expect(button(page, 'Turn on')).toHaveCount(0)
  expect(state.writes).toHaveLength(1)
})

test('feed plugins preserve blank, false, zero and unset through repeated uses and moves', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score, { ...score, name: 'first', config: {} },
    { ...score, name: 'sourceOnly', hooks: ['fetch'] }], [], [{ name: 'first' }])
  await page.goto('/')
  await openFeedPlugins(page)
  await expect(page.getByText('Every feed · runs first')).toBeVisible()
  await expect(page.getByText('sourceOnly')).toHaveCount(0)
  await expect(section(page, 'score')).toContainText('Points')
  await button(page, 'Turn on').click()
  await tag(page).fill('private-option')
  for (const option of ['enabled', 'scale', 'token']) await page.getByLabel('Set ' + option).check()
  const scale = page.getByRole('textbox', { name: 'scale' })
  await scale.fill('1e999')
  await expect(button(page, 'Save')).toBeDisabled()
  await scale.fill('0')
  await button(page, 'Add again').click()
  await tag(page).last().fill('second')
  const up = button(page, 'Move score up').last()
  if (isPhone(page)) await up.tap()
  else await up.press('Enter')
  await expect(tag(page).first()).toHaveValue('second')
  await button(page, 'Save').click()
  await saved(page)
  expect(state.steps).toEqual([{ name: 'score', config: { tag: 'second' } },
    { name: 'score', config: { tag: 'private-option', enabled: false, scale: 0, token: '' } }])
  expect(page.url()).not.toContain('private-option')
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))).not.toContain('private-option')
  await button(page, 'Remove').first().click()
  await button(page, 'Save').click()
  await saved(page)
  expect(state.writes).toEqual(['1', '2'])
})

test('feed plugins preserve unknown data and identify a rejected row before removing a broken plugin', async ({ page }) => {
  await serve(page)
  await page.route('**/api/entries?*', route => {
    if (!route.request().url().includes('feed_id=1')) return route.fallback()
    return route.fulfill({ json: { entries: [], snapshot: 0, next_before: null,
      field_definitions: { 'broken.old': { label: 'Old', type: 'number' } } } })
  })
  const unknown = { name: 'broken', config: { old: 'keep' }, future: true }
  const state = await pluginLists(page, [score, { ...unused().installed, name: 'broken', problems: ['broken.lua failed'] }],
    [{ name: 'score', config: { tag: 'old' } }, unknown])
  state.error = 'transform 2: broken.lua is missing'
  const rejected = page.waitForRequest(request => request.method() === 'PUT' && request.url().endsWith('/transforms'))
  await page.goto('/')
  await openFeedPlugins(page)
  await tag(page).fill('new')
  await button(page, 'Save').click()
  const broken = section(page, '2. broken')
  await expect(broken.getByRole('alert')).toContainText(state.error)
  expect((await rejected).postDataJSON()[1]).toEqual(unknown)
  await expect(tag(page)).toHaveValue('new')
  state.error = ''
  await broken.getByRole('button', { name: 'Remove' }).click()
  await button(page, 'Save').click()
  await expect(page.getByRole('alertdialog')).toContainText('broken')
  expect(state.writes).toEqual(['1'])
  await button(page, 'Turn off and save').click()
  await saved(page)
  expect(state.steps).toEqual([{ name: 'score', config: { tag: 'new' } }])
})

test('feed plugins scroll to the rejected option list even when it spans several screens', async ({ page }) => {
  await serve(page)
  const config = Object.fromEntries(Array.from({ length: 18 }, (_, i) => ['option' + i, 'string']))
  const state = await pluginLists(page, [{ ...score, config }])
  state.error = 'transform 1: invalid option'
  await page.goto('/')
  await openFeedPlugins(page)
  await button(page, 'Turn on').click()
  await button(page, 'Save').click()
  const row = section(page, '1. score')
  await expect(row).toBeFocused()
  await expect(row.getByText(state.error)).toBeInViewport()
})

test('feed plugins keep the draft across a missed live event and a second conflict after comparison', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score], [{ name: 'score', config: { tag: 'before' } }])
  await page.goto('/')
  await openFeedPlugins(page)
  await tag(page).fill('mine')
  state.revision++
  state.steps = [{ name: 'score', config: { tag: 'other' } }]
  await button(page, 'Save').click()
  await expect(page.getByText('The plugin list changed')).toBeVisible()
  await button(page, 'Reload and compare').click()
  await expect(page.getByText('tag = "other"')).toBeVisible()
  await expect(tag(page)).toHaveValue('mine')
  expect(state.writes).toEqual(['1'])
  state.revision++
  await button(page, 'Replace saved list').click()
  await button(page, 'Reload and compare').click()
  await button(page, 'Replace saved list').click()
  await saved(page)
  expect(state.writes).toEqual(['1', '2', '3'])
  expect(state.steps).toEqual([{ name: 'score', config: { tag: 'mine' } }])
})

test('feed plugins keep the draft when the stored fields cannot be checked', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score])
  await page.goto('/')
  await openFeedPlugins(page)
  await button(page, 'Turn on').click()
  await tag(page).fill('draft')
  await page.route('**/api/entries?*feed_id=1*', route => route.fulfill({ json: {} }), { times: 1 })
  await button(page, 'Save').click()
  await expect(page.getByText('Couldn’t check stored fields.')).toBeVisible()
  await expect(tag(page)).toHaveValue('draft')
  expect(state.writes).toHaveLength(0)
  await button(page, 'Save').click()
  await saved(page)
  expect(state.writes).toEqual(['1'])
})

test('feed plugins confirm deletion when a plugin that stays has changed its fields', async ({ page }) => {
  await serve(page, { fields: true })
  const hn = { ...score, name: 'hn', fields: {
    'hn.points': { label: 'Points', type: 'number' as const },
    'hn.comments': { label: 'Comments', type: 'number' as const },
  } }
  const state = await pluginLists(page, [hn], [{ name: 'hn', config: { tag: 'old' } }])
  await page.goto('/')
  await openFeedPlugins(page)
  await tag(page).fill('new')
  // A manual edit to the installed file sends no event and keeps the same revision.
  state.plugins = [{ ...hn, fields: { 'hn.comments': hn.fields['hn.comments'] } }]
  await button(page, 'Save').click()
  const warning = page.getByRole('alertdialog')
  await expect(warning).toContainText('hn.points')
  await expect(warning).not.toContainText('hn.comments')
  state.plugins = [{ ...hn, fields: {} }]
  await button(page, 'Delete values and save').click()
  await expect(warning).toContainText('hn.comments')
  expect(state.writes).toHaveLength(0)
  await button(page, 'Delete values and save').click()
  await saved(page)
  expect(state.writes).toEqual(['1'])
})

test('feed plugins clear only the local list and keep the global use', async ({ page }) => {
  await serve(page)
  const step = { name: 'score', config: { tag: 'local' } }
  const state = await pluginLists(page, [score], [step], [{ ...step, config: { tag: 'global' } }])
  await page.goto('/')
  await openFeedPlugins(page)
  await expect(tag(page)).toHaveValue('local')
  await button(page, 'Remove').click()
  await button(page, 'Save').click()
  await saved(page)
  expect(state.steps).toEqual([])
  expect(state.writes).toEqual(['1'])
  await expect(button(page, 'Add again on this feed')).toBeVisible()
})

test('feed plugins return focus to the feed actions on Escape, Done and discarding edits', async ({ page }) => {
  await serve(page)
  await pluginLists(page, [score])
  await page.goto('/')
  const actions = button(page, 'Actions for Feed 1')
  await openFeedPlugins(page)
  await page.keyboard.press('Escape')
  await expect(actions).toBeFocused()
  await openFeedPlugins(page)
  await button(page, 'Done').press('Enter')
  await expect(actions).toBeFocused()
  await openFeedPlugins(page)
  await button(page, 'Turn on').click()
  await page.keyboard.press('Escape')
  await button(page, 'Discard').click()
  await expect(actions).toBeFocused()
})

test('feed plugins move repeatedly by keyboard and switch direction at the end', async ({ page }) => {
  await serve(page)
  const steps = ['one', 'two', 'three'].map(tag => ({ name: 'score', config: { tag } }))
  await pluginLists(page, [score], steps)
  await page.goto('/')
  await openFeedPlugins(page)
  await button(page, 'Move score up').last().press('Enter')
  await expect(button(page, 'Move score up').nth(1)).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(tag(page).first()).toHaveValue('three')
  await expect(button(page, 'Move score down').first()).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(tag(page).nth(1)).toHaveValue('three')
  await expect(button(page, 'Move score down').nth(1)).toBeFocused()
})

test('feed plugins removing the only plugin with no stored fields saves without a deletion warning', async ({ page }) => {
  await serve(page)
  const mute = { ...score, name: 'mute', fields: {}, config: {} }
  const state = await pluginLists(page, [mute], [{ name: 'mute' }])
  await page.goto('/')
  await openFeedPlugins(page)
  await button(page, 'Remove').press('Enter')
  await expect(section(page, 'Plugins')).toBeFocused()
  await button(page, 'Save').click()
  await saved(page)
  expect(state.steps).toEqual([])
})

test('feed plugins focus a newly required option and return to the editor after discarding a draft', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [{ ...score, config: { limit: 'number' } }], [{ name: 'score' }])
  await page.goto('/')
  await openFeedPlugins(page)
  await page.getByLabel('Set limit (required)').press('Space')
  const input = page.getByRole('textbox', { name: 'limit' })
  await expect(input).toBeFocused()
  await expect(button(page, 'Save')).toBeDisabled()
  await input.fill('0')
  state.revision++
  await button(page, 'Save').click()
  await button(page, 'Reload and compare').click()
  await button(page, 'Discard my edits').press('Enter')
  await expect(section(page, 'Plugins')).toBeFocused()
  await expect(page.getByLabel('Set limit (required)')).not.toBeChecked()
})

test('feed plugins keep an undeclared option until the reader removes it after rejection', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score], [{ name: 'score', config: { tag: 'old', extra: 0 } }])
  await page.goto('/')
  await openFeedPlugins(page)
  await expect(page.getByText(/extra .*Remove it before saving/)).toBeVisible()
  await tag(page).fill('new')
  await button(page, 'Save').click()
  const row = section(page, '1. score')
  await expect(row.getByRole('alert')).toContainText('undeclared config field "extra"')
  await button(page, 'Remove option').press('Enter')
  await expect(row).toBeFocused()
  await button(page, 'Save').click()
  await saved(page)
  expect(state.steps).toEqual([{ name: 'score', config: { tag: 'new' } }])
})

test('feed plugins only show applicable problems once across repeated uses', async ({ page }) => {
  await serve(page)
  const plugin = { ...score, problems: [
    'feed 7, last refresh: other feed', 'score.lua:1: feed 7 transform: other feed',
    'feed 1, last refresh: timeout', 'score.lua:1: global transform: invalid options', 'unapproved host',
  ] }
  await pluginLists(page, [plugin, { ...score, name: 'another', problems: ['feed 7, last refresh: other feed'] }],
    [{ name: 'score' }, { name: 'score' }], [{ name: 'score' }])
  await page.goto('/')
  await openFeedPlugins(page)
  await expect(page.getByText('Last refresh · timeout')).toHaveCount(1)
  await expect(page.getByText('Every feed · invalid options')).toHaveCount(1)
  await expect(page.getByText('unapproved host')).toHaveCount(1)
  await expect(section(page, 'Plugins')).not.toContainText('other feed')
})
