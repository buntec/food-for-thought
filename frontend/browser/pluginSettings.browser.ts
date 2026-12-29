import { expect, test, type Page } from '@playwright/test'
import { button } from './fields'
import { serve } from './fixture'
import { openPluginSettings } from './layout'
import { pluginLists, score } from './pluginLists'
import { replacement, unused } from './pluginReviews'

const manager = (page: Page) => page.getByRole('dialog', { name: 'Manage plugins' })
const plugin = (page: Page, name: string) => manager(page).getByRole('region', { name, exact: true })
const every = (page: Page) => page.getByRole('dialog', { name: 'Plugins for every feed' })

test('empty plugin settings open the installer and reload silent changes on each visit', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [])
  await page.goto('/')
  await openPluginSettings(page)
  await expect(manager(page)).toContainText('No plugins installed')
  await manager(page).getByRole('button', { name: 'Install plugin' }).click()
  await expect(page.getByLabel('Plugin address')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(manager(page).getByRole('button', { name: 'Install plugin' })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(button(page, 'Manage plugins…')).toBeFocused()

  state.plugins = Array.from({ length: 80 }, (_, i) => ({ ...score, name: 'plugin' + i }))
  await button(page, 'Manage plugins…').press('Enter')
  await plugin(page, 'plugin79').getByRole('button', { name: 'Remove…' }).click()
  await expect(page.getByRole('alertdialog')).toContainText('plugin79')
  await button(page, 'Cancel').click()
  await expect(plugin(page, 'plugin79').getByRole('button', { name: 'Remove…' })).toBeFocused()
  await manager(page).getByRole('button', { name: 'Done' }).click()
  await expect(button(page, 'Manage plugins…')).toBeFocused()
})

test('plugin settings show broken, missing, source and read-only files, plain problems and all uses', async ({ page }) => {
  const { feeds } = await serve(page)
  feeds[0].custom_title = 'My news'
  feeds[1].custom_title = 'Weather'
  const uses = replacement().installed.feeds
  const missing = { ...unused().installed, name: 'gone', feeds: [...uses, uses[1]] }
  await pluginLists(page, [
    missing,
    { ...unused().installed, state: 'unmanaged', name: 'bad', remove_blocked: null, version: 'hash',
      problems: ['bad.lua:2: <img src=x> syntax error'] },
    { ...score, state: 'symlink', origin: null, approved_hosts: null, name: 'linked',
      install_blocked: 'symbolic link', remove_blocked: 'symbolic link' },
    { ...score, state: 'managed', origin: { url: 'https://example.org/test.lua' }, name: 'locked',
      install_blocked: 'plugins directory is read-only', remove_blocked: 'plugins directory is read-only' },
    { ...score, name: 'source', hooks: ['fetch'], approved_hosts: ['allowed.test', 'other.test'] },
    { ...score, feeds: uses, problems: ['score.lua:1: feed 1 transform: invalid option', 'score.lua:1: feed 2 source: missing fetch hook',
      'score.lua:1: global transform: missing option', 'feed 2, last refresh: <script>bad</script>'] },
  ], [{ name: 'gone' }], [{ name: 'gone' }])
  await page.goto('/')
  await openPluginSettings(page)
  await expect(manager(page).getByRole('link', { name: /Plugin documentation/ })).toHaveAttribute('href', /docs\/plugins.md$/)
  await expect(plugin(page, 'bad')).toContainText('bad.lua:2: <img src=x> syntax error')
  await expect(plugin(page, 'bad')).toContainText('Added outside the reader')
  await expect(manager(page).locator('img, script')).toHaveCount(0)
  await expect(plugin(page, 'linked')).toContainText('Home Manager')
  await expect(plugin(page, 'locked')).toContainText('directory is read-only')
  for (const key of ['linked', 'locked', 'score', 'gone']) {
    await expect(plugin(page, key).getByRole('button', { name: /Check for update|Remove/ })).toHaveCount(0)
  }
  const source = plugin(page, 'source')
  for (const text of ['Scores stories.', 'Uploaded file', 'Allowed hosts · allowed.test', 'Points · score.points (text)',
    'Approved if declared · other.test', 'Subscribe from the command line']) await expect(source).toContainText(text)
  await expect(source).not.toContainText('old.test')
  await expect(source.getByRole('button', { name: 'Remove…' })).toBeVisible()
  for (const text of ['My news · Articles · invalid option', 'Weather · Source · missing fetch hook',
    'Every feed · missing option', 'Weather · Last refresh · <script>bad</script>']) await expect(plugin(page, 'score')).toContainText(text)
  const gone = plugin(page, 'gone')
  await expect(gone).toContainText('missing plugin')
  await expect(gone).toContainText('Source for Weather')
  await gone.getByRole('button', { name: 'Every feed' }).press('Enter')
  await expect(every(page)).toContainText('1. gone')
  await page.keyboard.press('Escape')
  await gone.getByRole('button', { name: 'Articles in My news' }).click()
  const editor = page.getByRole('dialog', { name: 'Plugins', exact: true })
  await expect(editor).toContainText('My news')
  await expect(editor).toContainText('1. gone')
  await page.keyboard.press('Escape')
  await expect(gone.getByRole('button', { name: 'Articles in My news' })).toBeFocused()
})

test('plugin removal binds confirmation to the displayed file and requires another after a replacement', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score])
  const versions: string[] = []
  await page.route('**/api/plugins/remove', route => {
    const request = route.request()
    expect(request.method()).toBe('POST')
    const { name, version } = request.postDataJSON()
    expect(name).toBe('score')
    versions.push(version)
    if (version !== state.plugins[0].version) return route.fulfill({ status: 409, json: { code: 'conflict', message: 'file changed' } })
    state.plugins = []
    return route.fulfill({ status: 204 })
  })
  await page.goto('/')
  await openPluginSettings(page)
  const alert = page.getByRole('alertdialog')
  await button(page, 'Remove…').click()
  await expect(alert).toContainText('score')
  state.plugins = [{ ...score, description: 'Replacement', version: 'new' }]
  await alert.getByRole('button', { name: 'Remove' }).click()
  await expect(manager(page)).toContainText('File changed')
  await expect(plugin(page, 'score')).toContainText('Replacement')
  await expect(alert).toHaveCount(0)
  expect(versions).toEqual(['old'])
  await button(page, 'Remove…').click()
  await alert.getByRole('button', { name: 'Remove' }).click()
  await expect(manager(page)).toContainText('score removed.')
  await expect(page.getByRole('region', { name: 'Manage plugins' })).toBeFocused()
  await expect(manager(page)).toContainText('No plugins installed')
  expect(versions).toEqual(['old', 'new'])
})

test('a new use blocks plugin removal and leads to its editor', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score])
  await page.route('**/api/plugins/remove', route => {
    const uses = [replacement().installed.feeds[1]]
    state.plugins = [{ ...score, feeds: uses, remove_blocked: 'in use' }]
    state.steps = [{ name: 'score' }]
    return route.fulfill({ status: 409, json: { code: 'conflict', message: 'plugin in use', uses } })
  })
  await page.goto('/')
  await openPluginSettings(page)
  await button(page, 'Remove…').click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove' }).click()
  await expect(manager(page)).toContainText('Plugin in use')
  await expect(button(page, 'Remove…')).toHaveCount(0)
  await button(page, 'Articles in Feed 1').click()
  await expect(page.getByRole('dialog', { name: 'Plugins', exact: true })).toContainText('1. score')
})

test('plugin settings hide stale actions on failed reload and show the conflicting uses', async ({ page }) => {
  await serve(page)
  await pluginLists(page, [score])
  await page.goto('/')
  await openPluginSettings(page)
  await button(page, 'Remove…').click()
  await page.route('**/api/plugins/remove', route => route.fulfill({
    status: 409, json: { code: 'conflict', message: 'in use', uses: replacement().installed.feeds },
  }))
  await page.route('**/api/plugins', route => route.fulfill({ json: [{ ...score, feeds: [null] }] }), { times: 1 })
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove' }).click()
  await expect(manager(page)).toContainText('Couldn’t load plugins')
  await expect(button(page, 'Articles in Feed 1')).toBeVisible()
  await expect(button(page, 'Remove…')).toHaveCount(0)
  await button(page, 'Try again').click()
  await expect(button(page, 'Remove…')).toBeVisible()
})

test('forgetting a plugin record warns about linked code and sends the record version', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [{ ...score, state: 'symlink', install_blocked: 'symbolic link', version: 'record:old' }])
  await page.route('**/api/plugins/remove', route => {
    expect(route.request().postDataJSON()).toEqual({ name: 'score', version: 'record:old' })
    state.plugins[0].version = null
    return route.fulfill({ status: 204 })
  })
  await page.goto('/')
  await openPluginSettings(page)
  await button(page, 'Forget install record…').click()
  const alert = page.getByRole('alertdialog')
  await expect(alert).toContainText('link and its target stay')
  await expect(alert).toContainText('contact all hosts it declares')
  await alert.getByRole('button', { name: 'Forget install record' }).click()
  await expect(manager(page)).toContainText('score install record forgotten.')
  await expect(button(page, 'Forget install record…')).toHaveCount(0)
})

test('plugins for every feed preserve edits after a competing save and confirm clearing the list', async ({ page }) => {
  await serve(page)
  const state = await pluginLists(page, [score])
  await page.goto('/')
  await openPluginSettings(page)
  await button(page, 'Plugins for every feed…').click()
  const editor = every(page)
  await expect(editor).toContainText('including future subscriptions')
  await expect(editor).toContainText('permanently drop articles from any')
  await button(page, 'Turn on').click()
  const tag = editor.getByRole('textbox', { name: 'tag', exact: true })
  await tag.fill('local')
  state.globals = [{ name: 'score', config: { tag: 'remote' } }]
  state.revision++
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(editor).toContainText('The plugin list changed')
  await button(page, 'Reload and compare').click()
  await expect(editor).toContainText('tag = "remote"')
  await expect(tag).toHaveValue('local')
  await button(page, 'Replace saved list').click()
  await expect(editor).toContainText('Plugins saved')
  expect(state.globals).toEqual([{ name: 'score', config: { tag: 'local' } }])
  await editor.getByRole('button', { name: 'Remove' }).click()
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('alertdialog')).toContainText('feeds with no other use')
  await button(page, 'Turn off and save').click()
  await expect(editor).toContainText('Plugins saved')
  expect(state.globals).toEqual([])
  expect(state.writes).toEqual(['1', '2', '3'])
})
