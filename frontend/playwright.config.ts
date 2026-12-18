import { defineConfig, devices } from '@playwright/test'

export default defineConfig({
  testDir: './browser',
  testMatch: '**/*.browser.ts',
  use: { baseURL: 'http://127.0.0.1:4173' },
  projects: [
    { name: 'desktop', use: devices['Desktop Chrome'], testIgnore: '**/phone.browser.ts' },
    // The main flows by touch, with one pane at a time.
    { name: 'phone', use: devices['Pixel 7'], testMatch: ['reader', 'feeds', 'phone', 'accessibility'].map(name => `**/${name}.browser.ts`) },
    { name: 'tablet', use: devices['Galaxy Tab S9'], testMatch: '**/accessibility.browser.ts' },
  ],
  webServer: {
    command: 'npm run dev -- --port 4173 --strictPort',
    url: 'http://127.0.0.1:4173',
  },
})
