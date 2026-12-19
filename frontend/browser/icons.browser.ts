import { expect, test, type Locator } from '@playwright/test'
import { serve } from './fixture'
import { closeFeeds, openFeeds } from './layout'

const boxes = (locator: Locator) => locator.evaluateAll(nodes => nodes.map(node => {
  const { x, y, width, height } = node.getBoundingClientRect()
  return [x, y, width, height]
}))

test('feeds show their site’s icon or a placeholder of the same size', async ({ page }) => {
  const requests: string[] = []
  page.on('request', request => { requests.push(request.url()) })
  await serve(page)
  await page.goto('/#library/all')
  const rows = page.getByRole('region', { name: 'Entries' }).getByRole('listitem')
  // Entries alternate between feed 1, with an icon, and feed 2, without.
  await expect(rows.nth(0).locator('img')).toHaveAttribute('src', '/api/icons/black')
  await expect(rows.nth(1).locator('img')).toHaveCount(0)
  await expect(rows.nth(1).locator('svg.lucide-rss')).toBeVisible()
  // The feed's name says it already.
  await expect(rows.nth(0).getByRole('img', { name: /./ })).toHaveCount(0)
  await expect(rows.nth(0)).toContainText('Unread · Feed 1 · ')

  await openFeeds(page)
  const feed = (number: number) => page.getByRole('link', { name: new RegExp(`^Feed ${number}\\b`) })
  await expect(feed(1).locator('img')).toHaveJSProperty('complete', true)
  await expect(feed(3).locator('img')).toHaveAttribute('src', '/api/icons/white')
  // Feed 4's doesn't load.
  await expect(feed(4).locator('img')).toHaveCount(0)
  const places = await Promise.all([1, 3, 4, 6].map(async number => {
    const [[x, , width, height]] = await boxes(feed(number).locator('img, svg').first())
    return [x, width, height]
  }))
  expect(new Set(places.map(String)).size).toBe(1)
  expect(places[0].slice(1)).toEqual([16, 16])
  await expect(feed(1)).toHaveAccessibleName(/^Feed 1 /)
  const origin = new URL(page.url()).origin
  expect(requests.filter(url => !url.startsWith(origin) && !url.startsWith('data:'))).toEqual([])
})

test('nothing moves when an icon arrives', async ({ page }) => {
  const { feeds } = await serve(page)
  const [{ icon }] = feeds
  feeds[0].icon = null
  await page.goto('/#library/all')
  const list = page.getByRole('region', { name: 'Entries' })
  const inList = list.locator('li, li *:not(svg, svg *, img)')
  await expect(list.locator('svg.lucide-rss').first()).toBeVisible()
  const listed = await boxes(inList)
  await openFeeds(page)
  const first = page.getByRole('link', { name: /^Feed 1\b/ })
  const inFeeds = page.getByRole('link', { name: /^Feed / })
  const before = await boxes(inFeeds)
  feeds[0].icon = icon
  await page.getByRole('button', { name: 'Refresh all' }).click()
  await expect(first.locator('img')).toBeVisible()
  // The result of the refresh takes some space above the feeds.
  await page.getByRole('button', { name: 'Dismiss' }).click()
  await expect.poll(() => boxes(inFeeds)).toEqual(before)
  await closeFeeds(page)
  await expect(list.locator('img').first()).toBeVisible()
  expect(await boxes(inList)).toEqual(listed)
})
