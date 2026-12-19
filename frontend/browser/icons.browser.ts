import { expect, test, type Locator } from '@playwright/test'
import { serve } from './fixture'
import { closeFeeds, openFeeds, settle } from './layout'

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

test('black and white icons stand out in both color schemes', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/all')
  await openFeeds(page)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await settle(page)
    for (const icon of ['black', 'white']) {
      const image = page.getByRole('link', { name: /^Feed / }).locator(`img[src$="${icon}"]`).first()
      await expect(image).toHaveJSProperty('complete', true)
      const picture = (await image.screenshot()).toString('base64')
      // The strongest contrast with the background, which shows in the corner.
      const contrast = await page.evaluate(async picture => {
        const bitmap = await createImageBitmap(await (await fetch('data:image/png;base64,' + picture)).blob())
        const context = new OffscreenCanvas(bitmap.width, bitmap.height).getContext('2d')!
        context.drawImage(bitmap, 0, 0)
        const { data } = context.getImageData(0, 0, bitmap.width, bitmap.height)
        const luminance = (at: number) => [0.2126, 0.7152, 0.0722].reduce((sum, weight, i) => {
          const value = data[at + i] / 255
          return sum + weight * (value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
        }, 0.05)
        const background = luminance(0)
        return Math.max(...Array.from({ length: data.length / 4 }, (_, i) => {
          const pixel = luminance(i * 4)
          return Math.max(pixel, background) / Math.min(pixel, background)
        }))
      }, picture)
      // As WCAG asks of graphics.
      expect(contrast, `${icon} in ${colorScheme}`).toBeGreaterThan(3)
    }
  }
})
