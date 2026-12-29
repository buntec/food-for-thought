import type { Page } from '@playwright/test'
import type { PluginInfo, Transform } from '../src/api.generated'
import { replacement } from './pluginReviews'

export const score: PluginInfo = {
  ...replacement().installed, description: 'Scores stories.', problems: [], feeds: [], remove_blocked: null,
  config: { tag: 'string', scale: 'number?', enabled: 'boolean?', token: 'string?' },
}

export async function pluginLists(page: Page, plugins: PluginInfo[], steps: Transform[] = [], globals: Transform[] = []) {
  const state = { plugins, steps, globals, revision: 1, error: '', writes: [] as string[] }
  const header = 'x-transform-revision'
  await page.route('**/api/plugins', route => route.fulfill({ json: state.plugins }))
  for (const [path, list] of [['transforms', 'globals'], ['feeds/1/transforms', 'steps']] as const) {
    await page.route('**/api/' + path, route => {
      const request = route.request()
      const revision = String(state.revision)
      if (request.method() === 'GET') return route.fulfill({ json: state[list], headers: { [header]: revision } })
      state.writes.push(request.headers()[header])
      if (request.headers()[header] !== revision) return route.fulfill({ status: 409, json: { code: 'conflict' } })
      if (state.error) return route.fulfill({ status: 400, json: { code: 'invalid_request', message: state.error } })
      const steps: Transform[] = request.postDataJSON()
      for (const [index, step] of steps.entries()) {
        const plugin = state.plugins.find(p => p.name === step.name)
        const extra = Object.keys(step.config ?? {}).find(key => plugin && !Object.hasOwn(plugin.config, key))
        if (extra) return route.fulfill({ status: 400, json: {
          code: 'invalid_request', message: `transform ${index + 1}: ${step.name}: undeclared config field "${extra}"`,
        } })
      }
      state[list] = steps
      state.revision++
      return route.fulfill({ status: 204 })
    })
  }
  return state
}
