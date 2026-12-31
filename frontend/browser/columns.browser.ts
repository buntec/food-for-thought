import { expect, test, type Locator, type Page } from '@playwright/test'
import { serve } from './fixture'
import { isPhone } from './layout'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const option = (page: Page, name: string) => page.getByRole('checkbox', { name, exact: true })
const list = (page: Page) => page.getByRole('region', { name: 'Entries' })
const row = (page: Page, index = 0) => list(page).locator(`[data-index="${index}"] a`)

test('column choices follow the feed across views and reloads', async ({ page }) => {
  await serve(page, { fields: true })
  const columns = button(page, 'Columns')
  await page.goto('/#feed-1/all')
  await expect(row(page)).not.toHaveAccessibleName(/Points/)
  if (isPhone(page)) {
    await columns.tap()
    await page.getByText('Points', { exact: true }).tap()
    await expect(option(page, 'Points')).toBeChecked()
    await button(page, 'Close').tap()
  } else {
    await columns.press('Enter')
    await expect(page.getByRole('dialog', { name: 'Article columns' })).toBeVisible()
    await option(page, 'Points').press('Space')
    await expect(option(page, 'Points')).toBeChecked()
    await page.keyboard.press('Escape')
    await expect(columns).toBeFocused()
  }
  await expect(row(page)).toHaveAccessibleName(/Points 0/)
  await expect(row(page, 1)).toHaveAccessibleName(/Points Missing/)
  await page.goto('/#feed-2/all')
  await expect(row(page)).toHaveAttribute('href', /feed-2/)
  await columns.click()
  await expect(option(page, 'Points')).not.toBeChecked()
  await option(page, 'Verified').check()
  await page.keyboard.press('Escape')
  await expect(row(page)).toHaveAccessibleName(/Verified Missing/)
  await page.goto('/#feed-1/unread')
  await expect(row(page)).toHaveAccessibleName(/Points 0/)
  await expect(row(page)).not.toHaveAccessibleName(/Verified/)
  await page.reload()
  await expect(row(page)).toHaveAccessibleName(/Points 0/)
  await columns.click()
  await option(page, 'Points').uncheck()
  await page.keyboard.press('Escape')
  await page.reload()
  await expect(row(page)).not.toHaveAccessibleName(/Points/)
  await page.goto('/#feed-5/unread')
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await expect(columns).toBeVisible()
  await page.goto('/#feed-3/unread')
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await expect(columns).toHaveCount(0)
  await page.goto('/#library/all')
  await expect(row(page)).toHaveAttribute('href', /library/)
  await expect(columns).toHaveCount(0)
})

test('compact values are text, wrap within measured rows and survive navigation', async ({ page }) => {
  await serve(page, { fields: true })
  await page.goto('/#feed-1/all')
  await button(page, 'Columns').click()
  for (const name of ['Verified', 'Deadline', '<Note>', 'Score (other.points)', 'Score (test.score)']) {
    await option(page, name).check()
  }
  await page.keyboard.press('Escape')
  const first = row(page)
  await expect(first).toHaveAccessibleName(/Verified No.*Deadline .*19(69|70).*<Note> <img src=x>.*Score \(other.points\) 1,234.*Score \(test.score\) 3.5/)
  await expect(first.locator('img[src=x]')).toHaveCount(0)
  await expect.poll(() => list(page).locator('[data-index]').evaluateAll(items => items.every((item, i) =>
    i === 0 || item.getBoundingClientRect().top >= items[i - 1].getBoundingClientRect().bottom - 1))).toBe(true)
  await list(page).evaluate(el => el.parentElement!.scrollTop = 1600)
  const target = row(page, 13)
  await target.evaluate(el => el.scrollIntoView({ block: 'center' }))
  await target.click()
  await expect(page.getByText('The end')).toBeAttached()
  await page.goBack()
  await expect(target).toBeInViewport()
  await expect(target).toBeFocused()
  await page.keyboard.press('n')
  await expect(row(page, 14)).toBeFocused()
  await expect(row(page, 14)).toBeInViewport()
})

test('wide headers align with values and give way to inline labels in a narrow split view', async ({ page }) => {
  await page.setViewportSize({ width: 1680, height: 900 })
  await serve(page, { fields: true })
  await page.goto('/#feed-1/all')
  await button(page, 'Columns').click()
  for (const name of ['Points', 'Comments']) await option(page, name).check()
  await page.keyboard.press('Escape')
  const heading = list(page).getByText('Article', { exact: true })
  await expect(heading).toBeVisible()
  await expect(row(page)).toHaveAccessibleName(/Points 0.*Comments 27/)
  for (const [name, value] of [['Points', '0'], ['Comments', '27']]) {
    const label = list(page).getByText(name, { exact: true }).first()
    const cell = row(page).getByText(value, { exact: true })
    const right = (el: Element) => el.getBoundingClientRect().right
    expect(Math.abs(await label.evaluate(right) - await cell.evaluate(right))).toBeLessThan(1)
  }
  await list(page).evaluate(el => el.parentElement!.scrollTop = 900)
  await expect(heading).toBeInViewport()
  await row(page, 16).focus()
  await page.setViewportSize({ width: 820, height: 900 })
  await expect(heading).toHaveCount(0)
  await expect(row(page, 16)).toBeFocused()
  await expect(row(page, 16).getByText('Points')).toBeVisible()
  const title = await row(page, 16).getByText('Story 88').boundingBox()
  expect(title!.width).toBeGreaterThan(240)
  await page.keyboard.press('n')
  await expect(row(page, 17)).toBeFocused()
  await expect(row(page, 17)).toBeInViewport()
})

async function openWideList(page: Page, keys: string[]) {
  await page.setViewportSize({ width: 1680, height: 900 })
  await serve(page, { fields: true })
  await page.addInitScript(keys => localStorage.setItem('columns:1', JSON.stringify(keys)), keys)
  await page.goto('/#feed-1/all')
  await expect(list(page).getByText('Article', { exact: true })).toBeVisible()
  await list(page).evaluate(el => el.parentElement!.scrollTop = 900)
  await expect(row(page, 16)).toBeInViewport()
}

test('two-line headings stay flush with the scroller and clear of upward keyboard navigation', async ({ page }) => {
  await openWideList(page, ['test.long'])
  const header = list(page).getByRole('group', { name: 'Article columns' })
  const wrapped = await header.getByText('Long'.repeat(32)).boundingBox()
  const single = await header.getByText('Article').boundingBox()
  expect(wrapped!.height).toBeGreaterThan(single!.height)
  await row(page, 16).focus()
  for (let i = 0; i < 4; i++) await page.keyboard.press('p')
  await expect(row(page, 12)).toBeFocused()
  const edge = await list(page).evaluate(el => el.parentElement!.getBoundingClientRect().top)
  const headings = await header.boundingBox()
  const focused = await list(page).locator('[data-index="12"]').boundingBox()
  expect.soft(headings!.y).toBeCloseTo(edge, 0)
  expect(focused!.y).toBeGreaterThan(headings!.y + headings!.height)
})

test('Back restores the wide list offset after row measurement', async ({ page }) => {
  await openWideList(page, ['hn.points', 'hn.comments'])
  // The virtualizer measures on the frame after ResizeObserver fires.
  const offset = () => list(page).evaluate(async el => {
    for (let i = 0; i < 3; i++) await new Promise(requestAnimationFrame)
    return el.parentElement!.scrollTop
  })
  const before = await offset()
  expect(before).toBeGreaterThan(0)
  await page.goto('/#feed-2/all')
  await expect(row(page)).toHaveAttribute('href', /feed-2/)
  await page.goBack()
  await expect(list(page).getByText('Article', { exact: true })).toBeVisible()
  expect(await offset()).toBe(before)
})

test('Shift+Tab keeps focused links below the sticky headings', async ({ page }) => {
  await openWideList(page, ['test.long'])
  const header = list(page).getByRole('group', { name: 'Article columns' })
  await row(page, 16).focus()
  for (let i = 15; i >= 12; i--) {
    await page.keyboard.press('Shift+Tab')
    await expect(row(page, i)).toBeFocused()
    const box = await header.boundingBox()
    expect((await row(page, i).boundingBox())!.y).toBeGreaterThan(box!.y + box!.height)
  }
})

test('keyboard navigation shows the headline when compact metadata is taller than the pane', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 256 })
  await serve(page, { fields: true })
  await page.goto('/#feed-1/all')
  await button(page, 'Columns').click()
  for (const box of await page.getByRole('checkbox').all()) await box.check()
  await page.keyboard.press('Escape')
  await page.keyboard.press('n')
  await expect(row(page)).toBeFocused()
  for (const [next, previous] of [['n', 'p'], ['Tab', 'Shift+Tab']]) {
    await page.keyboard.press(next)
    await expect(row(page, 1)).toBeFocused()
    await expect(row(page, 1).getByText('Story 118')).toBeInViewport({ ratio: 1 })
    await page.keyboard.press(previous)
    await expect(row(page)).toBeFocused()
    await expect(row(page).getByText('Story 120')).toBeInViewport({ ratio: 1 })
  }
})

const lines = (text: Locator) => text.evaluate(el => Math.round(el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight)))

test('sort headings keep their label in line with the values and room around the arrow', async ({ page }) => {
  // Two number columns also fit on a common laptop. The larger buttons for touch need more room.
  await page.setViewportSize({ width: isPhone(page) ? 1680 : 1440, height: 900 })
  await serve(page, { fields: true })
  await page.addInitScript(() => localStorage.setItem('columns:1', '["hn.points","hn.comments"]'))
  await page.goto('/#feed-1/all')
  const header = list(page).getByRole('group', { name: 'Article columns' })
  await expect(header.getByRole('button')).toHaveCount(2)
  const box = async (locator: Locator) => (await locator.boundingBox())!
  const size = await page.evaluate(() => matchMedia('(pointer: coarse)').matches) ? 44 : 28
  async function check(name: string, value: string, state: string) {
    const label = await box(header.getByText(name, { exact: true }))
    const cell = await box(row(page).getByText(value, { exact: true }))
    const control = header.getByRole('button', { name: name + state, exact: true })
    const press = await box(control)
    const arrow = await box(control.locator('svg'))
    expect(label.x + label.width).toBeCloseTo(cell.x + cell.width, 0)
    expect(await lines(header.getByText(name, { exact: true })), name + ' fits in one line').toBe(1)
    expect(press.x + press.width).toBeLessThanOrEqual(label.x)
    expect([press.width, press.height]).toEqual([size, size])
    // As much room on the left of the arrow as on the right.
    expect(arrow.x - press.x).toBeCloseTo(press.x + press.width - arrow.x - arrow.width, 0)
    expect(arrow.x - press.x).toBeGreaterThan(4)
  }
  await check('Points', '0', '. Sort descending')
  await check('Comments', '27', '. Sort descending')
  // The label sorts too.
  await header.getByText('Comments', { exact: true }).click()
  await expect(button(page, 'Comments, sorted descending. Sort ascending')).toBeVisible()
  await check('Comments', '27', ', sorted descending. Sort ascending')
  await check('Points', '0', '. Sort descending')
  await button(page, 'Comments, sorted descending. Sort ascending').press('Enter')
  await check('Comments', '27', ', sorted ascending. Sort descending')
})

test('text headings mirror number headings and wrap within their column', async ({ page }) => {
  await openWideList(page, ['test.long'])
  await list(page).evaluate(el => el.parentElement!.scrollTop = 0)
  const header = list(page).getByRole('group', { name: 'Article columns' })
  const label = (await header.getByText('Long'.repeat(32)).boundingBox())!
  const press = (await header.getByRole('button').boundingBox())!
  const outer = (await header.boundingBox())!
  const value = (await row(page).getByText('Missing', { exact: true }).last().locator('..').boundingBox())!
  expect(label.x).toBeCloseTo(value.x, 0)
  expect(await lines(header.getByText('Long'.repeat(32)))).toBe(2)
  expect(press.x).toBeGreaterThanOrEqual(label.x + label.width)
  expect(press.x + press.width).toBeLessThanOrEqual(outer.x + outer.width)
})

test('every line of a wrapped number heading ends where its values do', async ({ page }) => {
  // Only the larger button for touch leaves too little room for one line.
  const count = isPhone(page) ? 2 : 1
  await page.setViewportSize({ width: 1680, height: 900 })
  await serve(page, { fields: true })
  await page.addInitScript(() => localStorage.setItem('columns:1', '["other.points"]'))
  await page.goto('/#feed-1/all')
  // The label's box can be in line while the text within it isn't.
  const ends = (text: Locator) => text.evaluate(el => {
    const range = document.createRange()
    range.selectNodeContents(el)
    return [...range.getClientRects()].map(line => Math.round(line.right))
  })
  const label = list(page).getByRole('group', { name: 'Article columns' }).getByText('Score (other.points)', { exact: true })
  for (const state of ['. Sort descending', ', sorted descending. Sort ascending']) {
    await expect(button(page, 'Score (other.points)' + state)).toBeVisible()
    const [end] = await ends(row(page).getByText('1,234', { exact: true }))
    expect(await ends(label)).toEqual(Array(count).fill(end))
    await label.click()
  }
})

test('each click of a double click on a heading sorts', async ({ page }) => {
  await page.setViewportSize({ width: 1680, height: 900 })
  await serve(page, { fields: true })
  await page.addInitScript(() => {
    localStorage.setItem('columns:1', '["hn.comments"]')
    // Sorted from the start, as the first sort adds a row above that moves the heading.
    localStorage.setItem('sort:1', JSON.stringify({ key: 'hn.comments', type: 'number', descending: true }))
  })
  await page.goto('/#feed-1/all')
  const heading = list(page).getByRole('group', { name: 'Article columns' })
  await expect(button(page, 'Comments, sorted descending. Sort ascending')).toBeVisible()
  await heading.getByText('Comments', { exact: true }).click()
  await expect(button(page, 'Comments, sorted ascending. Sort descending')).toBeVisible()
  // The second click of a double click, which selects text.
  await page.mouse.down({ clickCount: 2 })
  await page.mouse.up({ clickCount: 2 })
  await expect(button(page, 'Comments, sorted descending. Sort ascending')).toBeVisible()
})

test('the button for the columns keeps its width on the narrowest screens', async ({ page }) => {
  await serve(page, { fields: true })
  await page.goto('/#feed-1/all')
  const width = async () => (await button(page, 'Columns').boundingBox())!.width
  const usual = await width()
  await page.setViewportSize({ width: 320, height: 800 })
  await expect(button(page, 'Sort and filter')).toBeInViewport({ ratio: 1 })
  expect(await width()).toBeCloseTo(usual, 0)
})
