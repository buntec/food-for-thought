import { MutationCache, QueryCache, QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { Theme } from '@astryxdesign/core/theme'
import { defaultThemeSlug, themes } from './astryx-themes'
import { lazy, Suspense, useCallback, useEffect, useState } from 'react'
import { Center } from '@astryxdesign/core/Center'
import { Text } from '@astryxdesign/core/Text'
import { RequestError } from './reading'
import { App } from './App'

const SignIn = lazy(() => import('./SignIn'))

const modes = ['system', 'light', 'dark'] as const

export function Reader() {
  const [mode, setMode] = useState(() => {
    try {
      const stored = localStorage.getItem('appearance')
      return modes.find(m => m === stored) ?? 'system'
    } catch {
      return 'system'
    }
  })
  function cycle() {
    const next = modes[(modes.indexOf(mode) + 1) % modes.length]
    setMode(next)
    try {
      localStorage.setItem('appearance', next)
    } catch {
      // The override still applies to this tab when storage is unavailable.
    }
  }
  return <Theme theme={themes[defaultThemeSlug]} mode={mode}>
    <Session mode={mode} cycle={cycle} />
  </Theme>
}

function Session({ mode, cycle }: { mode: string, cycle: () => void }) {
  const [status, setStatus] = useState<'checking' | 'ready' | 'login' | 'error'>('checking')
  const expire = useCallback(() => setStatus('login'), [])

  const [client] = useState(() => {
    function onError(error: Error) {
      if (error instanceof RequestError && error.status === 401) setStatus('login')
    }
    return new QueryClient({
      queryCache: new QueryCache({ onError }),
      mutationCache: new MutationCache({ onError }),
      // The local server remains reachable when the browser reports offline.
      defaultOptions: {
        queries: { networkMode: 'always', retry: false, refetchOnWindowFocus: false, refetchOnReconnect: false },
        mutations: { networkMode: 'always' },
      },
    })
  })

  useEffect(() => {
    const controller = new AbortController()
    fetch('/api/health', { signal: controller.signal })
      .then(response => setStatus(response.ok ? 'ready' : response.status === 401 ? 'login' : 'error'))
      .catch(() => {
        if (!controller.signal.aborted) setStatus('error')
      })
    return () => controller.abort()
  }, [])

  if (status === 'ready') return <QueryClientProvider client={client}>
    <App mode={mode} cycle={cycle} onExpired={expire} />
  </QueryClientProvider>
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
