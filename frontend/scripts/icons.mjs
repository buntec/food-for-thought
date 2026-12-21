// Draws fft's logo, a pizza slice seen from above at an angle, into public/icon.svg
// and public/favicon.svg, then renders the PNG and ICO sizes that home screens and
// older browsers need. Run `npm run icons` after changing it.
//
// The app icon shows a slice at an angle. The favicon uses its own 16 px grid
// to keep the curved crust, three pepperoni and a single drip legible in a tab.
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
// reaching len below the edge. The rounded shoulders and semicircle meet the
// vertical sides tangentially, even on the shorter drip.
function drip(P, Q, cx, w, len, k) {
  const r = w / 2
  const A = atX(P, Q, cx - r), B = atX(P, Q, cx + r)
  const u = unit(P, Q)
  const along = (p, d) => [p[0] + u[0] * d, p[1] + u[1] * d]
  const y = Math.max(A[1], B[1]) + len - r
  return `L${pt(along(A, -k))}Q${pt(A)} ${pt(add(A, [0, k]))}` +
    `V${f(y)}A${r} ${r} 0 0 0 ${pt([B[0], y])}` +
    `V${f(B[1] + k)}Q${pt(B)} ${pt(along(B, k))}`
}

const ellipse = ([x, y, rx, ry, angle]) =>
  `<ellipse cx="${x}" cy="${y}" rx="${rx}" ry="${ry}" transform="rotate(${angle} ${x} ${y})"/>`

function appSlice(v) {
  const { tip, back, front, depth, crust, crustWidth: W, stroke: s, k } = v
  // Draw the side first so the opaque cheese overlaps it without seams.
  const side = `<path d="M${pt(tip)}Q${pt(add(tip, [-4, depth * .7]))} ${pt(add(tip, [10, depth * .8]))}L${pt(add(front, [0, depth]))}"/>`
  const drips = v.drips.map(([cx, w, len]) => drip(tip, front, cx, w, len, k)).join('')
  const top = `<path class="cheese" d="M${pt(back)}L${pt(tip)}${drips}L${pt(front)}"/>`
  const pepperoni = `<g fill="currentColor" stroke="none">${v.pepperoni.map(ellipse).join('')}</g>`
  // The crust hides the ends of the slice, with a curl at the near end.
  const [c0, c1, c2] = crust
  const tube = `M${pt(c0)}Q${pt(c1)} ${pt(c2)}`
  const e = unit(c1, c2), n = [-e[1], e[0]], r = W * .26
  const curl = `M${pt(add(c2, [n[0] * r, n[1] * r]))}` +
    `A${f(r)} ${f(r)} 0 0 1 ${pt(add(c2, [-e[0] * r * .2 - n[0] * r * .98, -e[1] * r * .2 - n[1] * r * .98]))}`
  const line = `M${pt(lerp(c0, c1, .3))}Q${pt(lerp(c1, add(c1, [-10, 10]), .5))} ${pt(lerp(c1, c2, .45))}`
  const crustShape = `<path d="${tube}" stroke-width="${W + s}"/>` +
    `<path class="crust" d="${tube}" stroke-width="${W - s}"/>` +
    `<path d="${curl}"/><path d="${line}" transform="translate(${f(-W * .18)} ${f(-W * .02)})" stroke-width="${s * .8}"/>`
  return `<g fill="none" stroke="currentColor" stroke-width="${s}" stroke-linecap="round" stroke-linejoin="round">` +
    `${side}${top}${pepperoni}${crustShape}</g>`
}

const detailed = {
  tip: [50, 384], back: [300, 150], front: [420, 316], depth: 28,
  crust: [[296, 118], [432, 140], [446, 318]], crustWidth: 60, stroke: 16, k: 18,
  drips: [[180, 44, 50], [352, 46, 76]],
  pepperoni: [[266, 249, 36, 23, -18], [348, 263, 28, 18, -18], [178, 319, 26, 17, -18], [280, 305, 20, 13, -18]],
}

const schemes = (light, dark) => `<style>${light}@media (prefers-color-scheme:dark){${dark}}</style>`

// The cheese and the centre of the crust match the background in both schemes.
const colors = (ink, paper) => `#ground,.cheese{fill:${paper}}.crust{stroke:${paper}}#mark{color:${ink}}`
const appIcon = (radius, scale) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">` +
  schemes(colors('#000', '#fff'), colors('#fff', '#000')) +
  `<rect id="ground" width="512" height="512" rx="${radius}"/>` +
  `<g id="mark" transform="translate(256 256) scale(${scale}) translate(-263 -248)">${appSlice(detailed)}</g></svg>\n`
const icon = appIcon(112, .78)

// Draw both edges of the crust so its centre stays transparent on any tab.
// The slice meets the inside of the crust with flat stroke ends.
const small = `<g fill="none" stroke="currentColor" stroke-linejoin="round">` +
  `<path stroke-width="1.5" d="M5.2 2.6L1 14.55L7 12.3Q7.7 12 7.7 12.75V13.6` +
  `A1.2 1.2 0 0 0 10.1 13.6V11.85Q10.1 11.15 10.85 10.88L13.4 9.9"/>` +
  `<path stroke-width="1.1" d="M4.5 .6Q14 1 15.4 10.1A1 1 0 0 1 13.4 10.4` +
  `Q12.35 3.35 4.4 2.6A1 1 0 0 1 4.5 .6Z"/></g>` +
  `<g fill="currentColor"><circle cx="6.7" cy="5.55" r="1.1"/><circle cx="10.3" cy="8" r="1.15"/>` +
  `<circle cx="5.5" cy="9.75" r="1.2"/></g>`
const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">'
const favicon = `${svg}${schemes('g{color:#000}', 'g{color:#fff}')}${small}</svg>\n`
// The same artwork inset on white for browsers that use the ICO fallback.
const ico = `${svg}<rect width="16" height="16" rx="3" fill="#fff"/>` +
  `<g color="#000" transform="translate(.8 .8) scale(.9)">${small}</g></svg>`

await writeFile('public/icon.svg', icon)
await writeFile('public/favicon.svg', favicon)

// Systems cut their own shape out of these, so fill the corners. Keep the
// maskable artwork inside the safe circle of radius 40% of the canvas.
const maskable = appIcon(0, .75)
const apple = appIcon(0, .78)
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
  ['icon-maskable-512', 512, maskable], ['apple-touch-icon', 180, apple],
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
