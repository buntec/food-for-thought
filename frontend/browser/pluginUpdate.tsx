// Test entry point for the recorded-address flow until Settings has its own launcher.
import { createRoot } from 'react-dom/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import '@astryxdesign/core/reset.css'
import '@astryxdesign/core/astryx.css'
import '@astryxdesign/theme-neutral/fonts.css'
import { Theme } from '@astryxdesign/core/theme'
import { defaultThemeSlug, themes } from '../src/astryx-themes'
import { InstallPluginDialog } from '../src/InstallPlugin'

const root = createRoot(document.getElementById('root')!)
root.render(
  <Theme theme={themes[defaultThemeSlug]}>
    <QueryClientProvider client={new QueryClient()}>
      <InstallPluginDialog update="score" feeds={[]} onClose={name => root.render(name ?? 'Cancelled')} />
    </QueryClientProvider>
  </Theme>,
)
