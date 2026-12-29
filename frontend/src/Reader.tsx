import { MutationCache, QueryCache, QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { Theme } from '@astryxdesign/core/theme'
import { defaultThemeSlug, themes } from './astryx-themes'
import { useCallback, useEffect, useState } from 'react'
import { Center } from '@astryxdesign/core/Center'
import { Button } from '@astryxdesign/core/Button'
import { EmptyState } from '@astryxdesign/core/EmptyState'
import { Icon } from '@astryxdesign/core/Icon'
import { Text } from '@astryxdesign/core/Text'
import type { Health } from './api.generated'
import { RequestError } from './reading'
import { watchSignOut } from './session'
import SignIn from './SignIn'
import { App } from './App'
import { ColumnPreferences } from './Columns'
import { Refresh } from './icons'

const modes = ['system', 'light', 'dark'] as const
export type Mode = typeof modes[number]

export function Reader() {
  const [mode, setMode] = useState(() => {
    try {
      const stored = localStorage.getItem('appearance')
      return modes.find(m => m === stored) ?? 'system'
    } catch {
      return 'system'
    }
  })
  // The browser's bars follow the system. An override picks one of the two colors.
  useEffect(() => {
    for (const scheme of ['light', 'dark']) {
      document.querySelector('meta[name="theme-color"][data-scheme="' + scheme + '"]')?.setAttribute('media',
        mode === 'system' ? `(prefers-color-scheme: ${scheme})` : mode === scheme ? 'all' : 'not all')
    }
  }, [mode])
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

function Session({ mode, cycle }: { mode: Mode, cycle: () => void }) {
  const [status, setStatus] = useState<'checking' | 'ready' | 'login' | 'error'>('checking')
  const [hasPassword, setHasPassword] = useState(false)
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
    const unwatch = watchSignOut(() => {
      // Its answer may be from before.
      controller.abort()
      setStatus('login')
    })
    fetch('/api/health', { signal: controller.signal })
      .then(async response => {
        if (response.ok) setHasPassword((await response.json() as Health).password)
        setStatus(response.ok ? 'ready' : response.status === 401 ? 'login' : 'error')
      })
      .catch(() => {
        if (!controller.signal.aborted) setStatus('error')
      })
    return () => {
      unwatch()
      controller.abort()
    }
  }, [])

  // Keep nothing of the library once the session is over.
  useEffect(() => {
    if (status === 'login') client.clear()
  }, [status, client])

  if (status === 'ready') return <QueryClientProvider client={client}>
    <ColumnPreferences>
      <App mode={mode} cycle={cycle} hasPassword={hasPassword} onExpired={expire} />
    </ColumnPreferences>
  </QueryClientProvider>
  // Not a chunk of its own, as it must also show without a connection.
  if (status === 'login') return <SignIn onSignedIn={() => window.location.reload()} />
  return (
    <Center role="main" height="100dvh" padding={6}>
      {status === 'checking' ? <Text>Opening reader…</Text>
        // An app on the home screen has no browser button to reload.
        : <EmptyState role="alert" headingLevel={1} title="Unable to open the reader" icon={<Icon icon="warning" size="lg" />}
          description="Check that fft is running and that you can reach it from here."
          actions={<Button label="Try again" icon={<Icon icon={Refresh} />} onClick={() => location.reload()} />} />}
    </Center>
  )
}
