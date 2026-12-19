import { useState } from 'react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { useAnnounce } from '@astryxdesign/core/hooks'
import { VStack } from '@astryxdesign/core/Layout'
import { Selector } from '@astryxdesign/core/Selector'
import { Text } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import type { Preview, Retention } from './api.generated'
import { RequestError, send } from './reading'

function describe(policy: string) {
  const [kind, amount] = policy.split(':')
  if (kind === 'days') return amount + (amount === '1' ? ' day' : ' days')
  if (kind === 'count') return 'newest ' + amount
  return 'keep everything'
}

function previewMessage(result: Preview, policy: string) {
  const effective = policy === 'inherit' ? result.default_policy : policy
  if (effective === 'forever') return 'Keep everything. No entries will expire under this rule.'
  return `Would delete ${result.count} ${result.count === 1 ? 'entry' : 'entries'} now.`
}

export function RetentionForm({ feed, close }: { feed: number | null, close: () => void }) {
  const settings = useQuery({
    queryKey: ['retention', feed],
    queryFn: () => send<Preview>('POST', 'retention', { feed, policy: null, confirm: null } satisfies Retention),
    gcTime: 0,
  })
  if (!settings.data) return <Text>{settings.error ? 'Couldn’t load retention settings.' : 'Loading…'}</Text>
  return <Editor initial={settings.data} feed={feed} close={close} />
}

function Editor({ initial, feed, close }: { initial: Preview, feed: number | null, close: () => void }) {
  const [kind, setKind] = useState(initial.current.split(':')[0])
  const [amount, setAmount] = useState(initial.current.split(':')[1] ?? '')
  const announce = useAnnounce()
  const limited = kind === 'days' || kind === 'count'
  const policy = limited ? kind + ':' + amount : kind
  const change = useMutation({
    mutationFn: (confirm: string | null) => send<Preview>('POST', 'retention', { feed, policy, confirm } satisfies Retention),
  })
  const preview = change.data
  const valid = !limited || (/^[1-9]\d*$/.test(amount) && Number(amount) <= 4294967295)
  return <VStack gap={4} hAlign="stretch">
    {feed === null && <Text>Applies to every feed without its own rule.</Text>}
    <Text>Unread, starred and tagged entries always stay. Cleanup waits 24 hours after an entry is marked read. Removing a star or the last tag doesn’t restart that time. Deletion is automatic and permanent.</Text>
    <Selector label="Keep" value={kind} isDisabled={change.isPending}
      onChange={value => { setKind(value ?? 'forever'); change.reset() }}
      options={[
        ...(feed === null ? [] : [{ value: 'inherit', label: 'Default · ' + describe(preview?.default_policy ?? initial.default_policy) }]),
        { value: 'forever', label: 'Everything' },
        { value: 'days', label: 'By age since arrival' },
        { value: 'count', label: 'Newest entries per feed' },
      ]} />
    {limited && <TextInput label={kind === 'days' ? 'Days' : 'Entries per feed'} inputMode="numeric"
      value={amount} isReadOnly={change.isPending} onChange={value => { setAmount(value); change.reset() }} />}
    {kind === 'count' && <Text>Protected entries count toward the limit and stay even outside it.</Text>}
    {change.error && <Banner role="alert" status="error" title={change.error instanceof RequestError && change.error.status === 409
      ? 'The preview changed. Preview again.' : 'Couldn’t update retention. Try again.'} />}
    {preview && <>
      <Text>{previewMessage(preview, policy)}</Text>
      {preview.examples.map(example => <Text key={example} wordBreak="break-word">{example}</Text>)}
    </>}
    <Button variant="primary" label={preview ? 'Save retention' : 'Preview cleanup'} isLoading={change.isPending}
      isDisabled={!valid || change.isPending} onClick={() => change.mutate(preview?.token ?? null, {
        onSuccess(result) {
          if (result.saved) { announce('Retention saved'); close() }
          else announce(previewMessage(result, policy))
        },
      })} />
  </VStack>
}
