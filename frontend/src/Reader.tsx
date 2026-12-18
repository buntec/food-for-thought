import { lazy, Suspense, useEffect, useState } from 'react'
import { Center } from '@astryxdesign/core/Center'
import { Text } from '@astryxdesign/core/Text'
import { App } from './App'

const SignIn = lazy(() => import('./SignIn'))

export function Reader() {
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

  if (status === 'ready') return <App />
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
