import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { Theme } from '@astryxdesign/core/theme'
import { defaultThemeSlug, themes } from './astryx-themes'
import { lazy, Suspense, useEffect, useState } from 'react'
import { Center } from '@astryxdesign/core/Center'
import { Text } from '@astryxdesign/core/Text'
import { App } from './App'

const SignIn = lazy(() => import('./SignIn'))

const client = new QueryClient({
  defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false, refetchOnReconnect: false } },
})

const modes = ['system', 'light', 'dark'] as const

export function Reader() {
  const [mode, setMode] = useState(() => modes.find(m => m === localStorage.getItem('appearance')) ?? 'system')
  function cycle() {
    const next = modes[(modes.indexOf(mode) + 1) % modes.length]
    localStorage.setItem('appearance', next)
    setMode(next)
  }
  return <Theme theme={themes[defaultThemeSlug]} mode={mode}>
    <QueryClientProvider client={client}><Session mode={mode} cycle={cycle} /></QueryClientProvider>
  </Theme>
}

function Session({ mode, cycle }: { mode: string, cycle: () => void }) {
  const [status, setStatus] = useState<'checking' | 'ready' | 'login' | 'error'>('checking')

  useEffect(() => {
    const controller = new AbortController()
    fetch('/api/health', { signal: controller.signal })
      .then(response => setStatus(response.ok ? 'ready' : response.status === 401 ? 'login' : 'error'))
      .catch(() => {
        if (!controller.signal.aborted) setStatus('error')
      })
    return () => controller.abort()
  }, [])

  if (status === 'ready') return <App mode={mode} cycle={cycle} />
  if (status === 'login') {
    return (
      <Suspense fallback={<Center height="100%"><Text>Loading sign-in…</Text></Center>}>
        <SignIn onSignedIn={() => window.location.reload()} />
      </Suspense>
    )
  }
  return (
    <Center height="100%">
      <Text>{status === 'checking' ? 'Opening reader…' : 'Unable to open the reader. Reload to try again.'}</Text>
    </Center>
  )
}
