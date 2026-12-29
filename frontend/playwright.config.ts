import { defineConfig, devices } from '@playwright/test'

// Playwright checks Vite using no_proxy first. The fft subprocess fetching
// the local RSS fixture checks NO_PROXY first. Keep both on loopback.
function withLoopback(hosts = '') {
  if (!hosts) return '127.0.0.1'
  if (hosts === '*' || hosts.split(',').includes('127.0.0.1')) return hosts
  return hosts + ',127.0.0.1'
}
const { NO_PROXY, no_proxy } = process.env
process.env.NO_PROXY = withLoopback(NO_PROXY || no_proxy)
process.env.no_proxy = withLoopback(no_proxy || NO_PROXY)

export default defineConfig({
  testDir: './browser',
  testMatch: '**/*.browser.ts',
  // Lets CI split the tests evenly, also within a file.
  fullyParallel: true,
  // A test that only passes the second time is listed as flaky. Fix those too.
  retries: process.env.CI ? 1 : 0,
  use: { baseURL: 'http://127.0.0.1:4173' },
  projects: [
    { name: 'desktop', use: devices['Desktop Chrome'], testIgnore: '**/phone.browser.ts' },
    // The main flows by touch, with one pane at a time.
    { name: 'phone', use: devices['Pixel 7'], testMatch: ['reader', 'columns', 'fields', 'feeds', 'library', 'plugins', 'pluginList', 'pluginSettings', 'values', 'phone', 'icons', 'tailscale', 'accessibility'].map(name => `**/${name}.browser.ts`) },
    // The preset's 640 pixels would show the phone layout. This is the size of a common iPad held upright.
    { name: 'tablet', use: { ...devices['Galaxy Tab S9'], viewport: { width: 820, height: 1180 } }, testMatch: '**/accessibility.browser.ts' },
  ],
  webServer: {
    // The build that users get. With the development server, Astryx shows no tooltip on the first hover,
    // which is when it loads them.
    command: 'npm run build && npx vite preview --port 4173 --strictPort',
    url: 'http://127.0.0.1:4173',
    // Nothing listens there. Requests without a mocked answer must not reach an installed fft on the default port.
    env: { FFT_BACKEND_PORT: '1' },
  },
})
