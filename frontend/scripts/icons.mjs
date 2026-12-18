// Renders public/icon.svg to the PNG sizes that home screens need. Run `npm run icons` after changing it.
import { readFile } from 'node:fs/promises'
import { chromium } from '@playwright/test'

const svg = await readFile('public/icon.svg', 'utf8')
// Systems cut their own shape out of these, so fill the corners and keep the
// mark within the middle 80 percent.
const full = svg.replace(' rx="112"', '')
  .replace('<g id="mark">', '<g id="mark" transform="translate(256 256) scale(.74) translate(-256 -262)">')

const browser = await chromium.launch()
for (const [name, size, image] of [
  ['icon-192', 192, svg], ['icon-512', 512, svg],
  ['icon-maskable-512', 512, full], ['apple-touch-icon', 180, full],
]) {
  const page = await browser.newPage({ viewport: { width: size, height: size } })
  await page.setContent(`<style>body { margin: 0 } svg { display: block }</style>${image}`)
  await page.screenshot({ path: `public/${name}.png`, omitBackground: true })
}
await browser.close()
