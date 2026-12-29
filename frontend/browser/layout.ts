import { expect, type Page } from '@playwright/test'

// The same flows run at phone and desktop sizes. These do what only the
// smaller layouts need and nothing on a desktop.

export const isPhone = (page: Page) => page.viewportSize()!.width < 768

/** The page's main heading. Playwright's `level` ignores aria-level. */
export const title = (page: Page) => page.locator('h1:not([aria-level="2"]), [aria-level="1"]')

const drawer = (page: Page) => page.getByRole('dialog', { name: 'Navigation' })

/** Waits until nothing moves or fades, as positions and colors are only final then. */
export const settle = (page: Page) => expect.poll(() => page.evaluate(() =>
  document.getAnimations().filter(({ playState, effect }) => playState === 'running' && effect?.getTiming().iterations !== Infinity)
    .map(animation => [(animation as CSSAnimation).animationName, animation.currentTime]))).toEqual([])

/** Opens the drawer with the feeds. */
export async function openFeeds(page: Page) {
  if (page.viewportSize()!.width >= 1024) return
  const toggle = page.getByTestId('mobile-nav-toggle')
  if (await toggle.getAttribute('aria-expanded') === 'false') {
    // It may still be sliding out.
    await expect(drawer(page)).toHaveCount(0)
    await toggle.click()
  }
  await expect(drawer(page).getByRole('link', { name: /^All feeds/ })).toBeInViewport({ ratio: 1 })
  await settle(page)
}

export async function closeFeeds(page: Page) {
  const toggle = page.getByTestId('mobile-nav-toggle')
  if (await toggle.count() && await toggle.getAttribute('aria-expanded') === 'true') await drawer(page).getByRole('button', { name: 'Close' }).click()
  await expect(drawer(page)).toHaveCount(0)
}

/** Leaves an article that covers the list. */
export async function showList(page: Page) {
  if (isPhone(page)) await page.getByRole('button', { name: 'Back to list' }).click()
}

export async function openInstaller(page: Page) {
  await openFeeds(page)
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.getByRole('button', { name: 'Install plugin' }).click()
}

export async function openPluginSettings(page: Page) {
  await openFeeds(page)
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.getByRole('button', { name: 'Manage plugins…' }).click()
  await expect(page.getByRole('dialog', { name: 'Manage plugins' })).toBeVisible()
}

export async function openFeedPlugins(page: Page, feed = 'Feed 1') {
  await openFeeds(page)
  await page.getByRole('button', { name: 'Actions for ' + feed, exact: true }).click()
  await page.getByRole('menuitem', { name: 'Plugins…' }).click()
  await expect(page.getByRole('dialog', { name: 'Plugins' })).toBeVisible()
}
