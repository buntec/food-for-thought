import { AppShell } from '@astryxdesign/core/AppShell'
import { Center } from '@astryxdesign/core/Center'
import { EmptyState } from '@astryxdesign/core/EmptyState'

export function App() {
  return (
    <AppShell>
      <Center height="100%" padding={4}>
        <EmptyState
          headingLevel={1}
          title="food-for-thought"
          description="Your feed reader is running."
          icon={
            <svg width="44" height="44" viewBox="0 0 44 44">
              <circle cx="8" cy="36" r="4" fill="currentColor" />
              <path d="M8 21a15 15 0 0 1 15 15M8 7a29 29 0 0 1 29 29"
                fill="none" stroke="currentColor" strokeWidth="6" strokeLinecap="round" />
            </svg>
          }
        />
      </Center>
    </AppShell>
  )
}
