// Draws fft's logo, a pizza slice seen from above at an angle, into public/icon.svg
// and public/favicon.svg, then renders the PNG and ICO sizes that home screens and
// older browsers need. Run `npm run icons` after changing it.
//
// Two versions share one drawing: a detailed one with outlined cheese running over
// the slice's front edge, for 96 px and up, and a small one for favicons, with
// thicker lines and a solid crust, which still reads as a pizza slice at 16 px.
import { writeFile } from 'node:fs/promises'
import { chromium } from '@playwright/test'

const f = n => +n.toFixed(1)
const pt = p => `${f(p[0])} ${f(p[1])}`
const add = (p, d) => [p[0] + d[0], p[1] + d[1]]
const lerp = (a, b, t) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
const atX = (P, Q, x) => lerp(P, Q, (x - P[0]) / (Q[0] - P[0]))
const unit = (P, Q) => {
  const d = [Q[0] - P[0], Q[1] - P[1]], l = Math.hypot(...d)
  return [d[0] / l, d[1] / l]
}

// Cheese hanging from edge P→Q (left to right), centred at x=cx, w wide and
// reaching len below the edge. It flares into the edge with fillets of size k,
// narrows a little and ends in a round bulb. Returns the part of the edge's path
// that dips down, and the closed shape it covers.
function drip(P, Q, cx, w, len, k) {
  const r = w / 2
  const A = atX(P, Q, cx - r), B = atX(P, Q, cx + r)
  const u = unit(P, Q)
  const along = (p, d) => [p[0] + u[0] * d, p[1] + u[1] * d]
  const bulb = r * .26, neck = r * .22
  const y = Math.max(A[1], B[1]) + len - r - bulb
  const edge = `L${pt(along(A, -k))}Q${pt(A)} ${pt([A[0], A[1] + k])}` +
    `C${pt([A[0], A[1] + k + (y - A[1]) * .4])} ${pt([A[0] + neck, y - (y - A[1]) * .3])} ${pt([A[0] - bulb * .3, y])}` +
    `A${f(r + bulb)} ${f(r + bulb)} 0 0 0 ${pt([B[0] + bulb * .3, y])}` +
    `C${pt([B[0] - neck, y - (y - B[1]) * .3])} ${pt([B[0], B[1] + k + (y - B[1]) * .4])} ${pt([B[0], B[1] + k])}` +
    `Q${pt(B)} ${pt(along(B, k))}`
  return { edge, shape: `M${edge.slice(1)}Z` }
}

const ellipse = ([x, y, rx, ry, angle], extra = '') =>
  `<ellipse cx="${x}" cy="${y}" rx="${rx}" ry="${ry}" transform="rotate(${angle} ${x} ${y})"${extra}/>`

const mask = (id, content) => `<mask id="${id}" maskUnits="userSpaceOnUse" x="0" y="0" width="512" height="512">` +
  `<rect width="512" height="512" fill="#fff"/>${content}</mask>`

// One version of the logo in a 512 box, drawn in currentColor. Mask ids start with
// `id`, so that several versions can share a page.
function slice(v, id) {
  const { tip, back, front, depth, crust, crustWidth: W, stroke: s, k } = v
  // The slice's top: from the tip to the back and to the front, both ending under
  // the crust. Cheese runs over the front edge.
  const drips = v.drips.map(([cx, w, len]) => drip(tip, front, cx, w, len, k))
  const top = `<path d="M${pt(back)}L${pt(tip)}${drips.map(d => d.edge).join('')}L${pt(front)}"/>`
  // The slice's front side, which shows its thickness. The cheese covers it.
  const side = depth ? mask(`${id}-drips`, `<path d="${drips.map(d => d.shape).join('')}" fill="#000"/>`) +
    `<path d="M${pt(tip)}Q${pt(add(tip, [-4, depth * .7]))} ${pt(add(tip, [10, depth * .8]))}L${pt(add(front, [0, depth]))}"` +
    ` mask="url(#${id}-drips)"/>` : ''
  const pepperoni = v.pepperoni.map(p => ellipse(p, v.solid ? ' fill="currentColor" stroke="none"' : '')).join('')
  // The crust: a tube along a curve, which hides what lies behind it. Outlined,
  // with a curl where its end shows and a line along its top, or solid.
  const [c0, c1, c2] = crust
  const tube = `M${pt(c0)}Q${pt(c1)} ${pt(c2)}`
  const tubeMask = (name, width) => mask(`${id}-${name}`, `<path d="${tube}" stroke="#000" stroke-width="${width}" stroke-linecap="round" fill="none"/>`)
  let crustShape = `<path d="${tube}" stroke-width="${W + s}"/>`
  if (!v.solidCrust) {
    const e = unit(c1, c2), n = [-e[1], e[0]], r = W * .26
    const curl = `M${pt(add(c2, [n[0] * r, n[1] * r]))}` +
      `A${f(r)} ${f(r)} 0 0 1 ${pt(add(c2, [-e[0] * r * .2 - n[0] * r * .98, -e[1] * r * .2 - n[1] * r * .98]))}`
    const line = `M${pt(lerp(c0, c1, .3))}Q${pt(lerp(c1, add(c1, [-10, 10]), .5))} ${pt(lerp(c1, c2, .45))}`
    crustShape = tubeMask('inside', W - s) + `<path d="${tube}" stroke-width="${W + s}" mask="url(#${id}-inside)"/>` +
      `<path d="${curl}"/><path d="${line}" transform="translate(${f(-W * .18)} ${f(-W * .02)})" stroke-width="${s * .8}"/>`
  }
  const drawing = tubeMask('behind', W + s) +
    `<g fill="none" stroke="currentColor" stroke-width="${s}" stroke-linecap="round" stroke-linejoin="round">` +
    `<g mask="url(#${id}-behind)">${top}${side}${pepperoni}</g>${crustShape}</g>`
  return v.rotate ? `<g transform="rotate(${v.rotate} 256 256)">${drawing}</g>` : drawing
}

const detailed = {
  tip: [50, 384], back: [300, 150], front: [420, 316], depth: 28,
  crust: [[296, 118], [432, 140], [446, 318]], crustWidth: 60, stroke: 16, k: 18,
  drips: [[180, 44, 50], [352, 46, 76]],
  pepperoni: [[252, 252, 36, 23, -18], [346, 262, 26, 17, -18], [168, 324, 24, 15, -18], [286, 310, 17, 11, -18]],
}

// For 64 px and less: thicker lines, a solid crust and no cheese running off,
// turned so that the slice runs along the square's diagonal and fills it.
const small = {
  tip: [40, 404], back: [300, 150], front: [430, 334], depth: 0,
  crust: [[298, 132], [440, 144], [444, 336]], crustWidth: 34, stroke: 36, k: 18,
  drips: [], solidCrust: true, rotate: -16,
  pepperoni: [[200, 314, 38, 25, -18], [318, 262, 30, 19, -18]], solid: true,
}
// The square around the small version's drawing.
const smallBox = { x: 4.9, y: 30.5, size: 481.9 }

const schemes = (light, dark) => `<style>${light}@media (prefers-color-scheme:dark){${dark}}</style>`

// The detailed logo on a rounded ground: black on white, or white on black in dark
// mode. It stays within the middle 80 percent, which systems never cut off.
const icon = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">` +
  schemes('#ground{fill:#fff}#mark{color:#000}', '#ground{fill:#000}#mark{color:#fff}') +
  `<rect id="ground" width="512" height="512" rx="112"/>` +
  `<g id="mark" transform="translate(256 256) scale(.78) translate(-263 -248)">${slice(detailed, 'fft-icon')}</g></svg>\n`

// The small logo alone, for browser tabs: black, or white in dark mode.
const { x, y, size } = smallBox
const favicon = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${x} ${y} ${size} ${size}">` +
  `${schemes('g{color:#000}', 'g{color:#fff}')}${slice(small, 'fft-favicon')}</svg>\n`
// The same on a white ground, for favicon.ico.
const ico = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512"><rect width="512" height="512" rx="96" fill="#fff"/>` +
  `<g color="#000" transform="translate(256 256) scale(${f(452 / size)}) translate(${f(-x - size / 2)} ${f(-y - size / 2)})">` +
  `${slice(small, 'fft-ico')}</g></svg>`

await writeFile('public/icon.svg', icon)
await writeFile('public/favicon.svg', favicon)

// Systems cut their own shape out of these, so fill the corners.
const full = icon.replace(' rx="112"', '')
const browser = await chromium.launch()
const render = async (svg, size) => {
  const page = await browser.newPage({ viewport: { width: size, height: size } })
  await page.setContent(`<style>body { margin: 0 } svg { display: block; width: ${size}px; height: ${size}px }</style>${svg}`)
  const png = await page.screenshot({ omitBackground: true })
  await page.close()
  return png
}
for (const [name, size, svg] of [
  ['icon-192', 192, icon], ['icon-512', 512, icon],
  ['icon-maskable-512', 512, full], ['apple-touch-icon', 180, full],
]) await writeFile(`public/${name}.png`, await render(svg, size))

// An ICO file that holds a PNG for each size.
const sizes = [16, 32, 48]
const pngs = []
for (const n of sizes) pngs.push(await render(ico, n))
const header = Buffer.alloc(6 + 16 * sizes.length)
header.writeUInt16LE(1, 2)
header.writeUInt16LE(sizes.length, 4)
let offset = header.length
sizes.forEach((n, i) => {
  const entry = 6 + 16 * i
  header[entry] = header[entry + 1] = n
  header.writeUInt16LE(1, entry + 4)
  header.writeUInt16LE(32, entry + 6)
  header.writeUInt32LE(pngs[i].length, entry + 8)
  header.writeUInt32LE(offset, entry + 12)
  offset += pngs[i].length
})
await writeFile('public/favicon.ico', Buffer.concat([header, ...pngs]))
await browser.close()
