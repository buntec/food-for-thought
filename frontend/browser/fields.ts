import { expect, type Page } from '@playwright/test'

export const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
export const controls = (page: Page) => button(page, 'Sort and filter')
export const list = (page: Page) => page.getByRole('region', { name: 'Entries' })
export const row = (page: Page, index: number) => list(page).locator(`[data-index="${index}"] a`)

export async function choose(page: Page, label: string, name: string) {
  await page.getByRole('combobox', { name: new RegExp(label) }).click()
  await page.getByRole('option', { name, exact: true }).click()
}

export async function add(page: Page, field: string, value: string) {
  await controls(page).press('Enter')
  await choose(page, 'Filter by', field)
  if (field === 'Verified') await choose(page, 'Value', value)
  else await page.getByRole('textbox', { name: 'Value' }).fill(value)
  await button(page, 'Add filter').click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
}
