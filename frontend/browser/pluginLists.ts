import type { Page } from '@playwright/test'
import type { PluginInfo, Transform } from '../src/api.generated'
import { replacement } from './pluginReviews'

export const score: PluginInfo = {
  ...replacement().installed, description: 'Scores stories.', problems: [], feeds: [],
  config: { tag: 'string', scale: 'number?', enabled: 'boolean?', token: 'string?' },
}

export async function pluginLists(page: Page, plugins: PluginInfo[], steps: Transform[] = [], globals: Transform[] = []) {
  const state = { plugins, steps, revision: 1, error: '', writes: [] as string[] }
  const header = 'x-transform-revision'
  await page.route('**/api/plugins', route => route.fulfill({ json: state.plugins }))
  await page.route('**/api/transforms', route => route.fulfill({ json: globals, headers: { [header]: String(state.revision) } }))
  await page.route('**/api/feeds/1/transforms', route => {
    const request = route.request()
    const revision = String(state.revision)
    if (request.method() === 'GET') return route.fulfill({ json: state.steps, headers: { [header]: revision } })
    state.writes.push(request.headers()[header])
    if (request.headers()[header] !== revision) return route.fulfill({ status: 409, json: { code: 'conflict' } })
    if (state.error) return route.fulfill({ status: 400, json: { code: 'invalid_request', message: state.error } })
    state.steps = request.postDataJSON()
    state.revision++
    return route.fulfill({ status: 204 })
  })
  return state
}
