// Adapted from the Astryx login template, copyright Meta Platforms, Inc. and affiliates.
import { useEffect, useState } from 'react'
import { VStack } from '@astryxdesign/core/Layout'
import { Center } from '@astryxdesign/core/Center'
import { Text, Heading } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import { Button } from '@astryxdesign/core/Button'
import { Card } from '@astryxdesign/core/Card'
import { Banner } from '@astryxdesign/core/Banner'

export default function SignIn({ onSignedIn }: { onSignedIn: () => void }) {
  const [password, setPassword] = useState('')
  const [pending, setPending] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => { document.title = 'Sign in · Food for Thought' }, [])

  async function signIn() {
    setPending(true)
    setError('')
    try {
      const response = await fetch('/api/login', { method: 'POST', body: password })
      if (response.ok) {
        onSignedIn()
        return
      }
      if (response.status === 429) setError('Too many attempts. Try again in a minute.')
      else if (response.status === 401) setError('Incorrect password.')
      else setError('Unable to sign in. Try again.')
    } catch {
      setError('Unable to reach the server. Try again.')
    } finally {
      setPending(false)
    }
  }

  return (
    // Center has no prop for its background.
    <Center role="main" axis="both" padding={6} minHeight="100dvh" style={{ backgroundColor: 'var(--color-background-body)' }}>
      <VStack gap={4} hAlign="center" width="100%" maxWidth="25rem">
        <Text type="body" weight="bold" size="lg">Food for Thought</Text>
        <Card padding={8} width="100%">
          <form onSubmit={event => {
            event.preventDefault()
            if (password && !pending) void signIn()
          }}>
            <VStack gap={4} hAlign="stretch">
              <Heading level={2} accessibilityLevel={1}>Sign in</Heading>
              {error && <Banner role="alert" status="error" title={error} container="card" />}
              <TextInput label="Password" value={password} onChange={setPassword}
                autoComplete="current-password" type="password" size="lg" />
              <Button type="submit" label="Sign in" variant="primary" size="lg"
                isLoading={pending} isDisabled={!password} />
            </VStack>
          </form>
        </Card>
      </VStack>
    </Center>
  )
}
