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
  await button(page, 'Try again').click()
  await expect(page.getByText(/No plugins installed/)).toBeVisible()
  await expect(button(page, 'Install a plugin…')).toBeEnabled()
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
  const unknown = { name: 'broken', config: { old: 'keep' }, future: true }
  const state = await pluginLists(page, [score, { ...unused().installed, name: 'broken', problems: ['broken.lua failed'] }],
    [{ name: 'score', config: { tag: 'old', extra: 0 } }, unknown])
  state.error = 'transform 2: broken.lua is missing'
  await page.goto('/')
  await openFeedPlugins(page)
  await tag(page).fill('new')
  await button(page, 'Save').click()
  const broken = section(page, '2. broken')
  await expect(broken.getByRole('alert')).toContainText(state.error)
  await expect(tag(page)).toHaveValue('new')
  state.error = ''
  await broken.getByRole('button', { name: 'Remove' }).click()
  await button(page, 'Save').click()
  await expect(page.getByRole('alertdialog')).toContainText('broken')
  expect(state.writes).toEqual(['1'])
  await button(page, 'Turn off and save').click()
  await saved(page)
  expect(state.steps).toEqual([{ name: 'score', config: { tag: 'new', extra: 0 } }])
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

test('feed plugins confirm deletion when a plugin that stays has changed its fields', async ({ page }) => {
  await serve(page, { fields: true })
  const state = await pluginLists(page, [{ ...score, name: 'hn', fields: {} }], [{ name: 'hn', config: { tag: 'old' } }])
  await page.goto('/')
  await openFeedPlugins(page)
  await tag(page).fill('new')
  await button(page, 'Save').click()
  await expect(page.getByRole('alertdialog')).toContainText('hn.points')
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
