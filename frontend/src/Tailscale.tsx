import { useEffect, useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { AlertDialog } from '@astryxdesign/core/AlertDialog'
import { Banner } from '@astryxdesign/core/Banner'
import { Button } from '@astryxdesign/core/Button'
import { Center } from '@astryxdesign/core/Center'
import { CodeBlock } from '@astryxdesign/core/CodeBlock'
import { Icon } from '@astryxdesign/core/Icon'
import { HStack, VStack } from '@astryxdesign/core/Layout'
import { List, ListItem } from '@astryxdesign/core/List'
import { StatusDot } from '@astryxdesign/core/StatusDot'
import { Switch } from '@astryxdesign/core/Switch'
import { Heading, Text } from '@astryxdesign/core/Text'
import type { TailscaleProblemCode, TailscaleState, TailscaleStatus, TailscaleSwitch } from './api.generated'
import { Phone, Refresh } from './icons'
import { explain } from './management'
import { api, RequestError, send } from './reading'

// There are no live updates for this. It can also change elsewhere or by itself.
const pause: Record<TailscaleState, number> = { starting: 1000, problem: 2000, on: 5000, off: 5000 }

/** Whether turning access off would cut off this page. */
function isThrough({ url }: TailscaleStatus) {
  // The address is unknown while fft sets it up again, so also recognize any machine on a tailnet.
  return url ? url === location.origin : location.hostname.endsWith('.ts.net')
}

// fft answers right away, so a longer wait means that the connection is gone. Until then an old address stays visible.
const LIMIT = 10_000

type Known = { data?: TailscaleStatus, dataUpdatedAt: number }

function useTailscale() {
  const client = useQueryClient()
  const queryKey = ['tailscale']
  const change = useMutation({
    mutationFn: ({ enabled }: { enabled: boolean, isCut?: boolean }) => send<TailscaleStatus>(
      'PUT', 'tailscale', { enabled } satisfies TailscaleSwitch, AbortSignal.timeout(LIMIT)),
    // An answer still on its way would be from before the change.
    onMutate: () => client.cancelQueries({ queryKey }),
    onSuccess: status => { client.setQueryData(queryKey, status) },
  })
  const { variables, isError, isPending, isSuccess, submittedAt, reset } = change
  // Nothing is asked during a change, so what is newer than its start is from after its end.
  const isFresh = ({ dataUpdatedAt }: Known) => !isError || dataUpdatedAt > submittedAt
  // A change can arrive although its answer got lost. Then the state tells.
  const isDone = (known: Known) => isSuccess
    || (isError && isFresh(known) && !!known.data && (known.data.state !== 'off') === variables.enabled)
  // The server may answer once more before this page loses its connection.
  const isCutBy = (known: Known) => !!variables?.isCut && isDone(known)
  const query = useQuery({
    queryKey,
    queryFn: ({ signal }) => api<TailscaleStatus>('tailscale', { signal: AbortSignal.any([signal, AbortSignal.timeout(LIMIT)]) }),
    enabled: ({ state }) => !isPending && !isCutBy(state),
    refetchInterval: ({ state }) => pause[state.error ? 'problem' : state.data?.state ?? 'starting'],
    gcTime: 0,
  })
  const isCut = isCutBy(query)
  const isSettled = isError && !isCut && isDone(query)
  useEffect(() => {
    if (isSettled) reset()
  }, [isSettled, reset])

  let failure: { title: string, help: string } | null = null
  if (isCut || isSettled) failure = null
  else if (change.error && !(isFresh(query) && query.error)) {
    if (change.error instanceof RequestError) failure = explain(change.error)
    else if (isFresh(query)) failure = { title: 'Tailscale access didn’t change', help: 'fft didn’t get the request. Try again.' }
    else {
      failure = { title: 'Couldn’t reach fft', help: variables?.isCut
        ? 'Tailscale access may be off by now, which would also disconnect this page. Check on the machine that runs fft.'
        : 'It may have made the change or not. This shows the current state once fft answers again.' }
    }
  } else if (query.error) failure = explain(query.error)
  return {
    /** Undefined while it isn't known, as an old address or code may no longer work. */
    status: isFresh(query) && (isCut || !query.error) ? query.data : undefined,
    /** The last state, for the switch to keep its position. */
    last: query.data, failure, change, isCut,
  }
}

type Access = ReturnType<typeof useTailscale>

const states: Record<TailscaleState, { variant: 'success' | 'warning' | 'accent' | 'neutral', text: string }> = {
  off: { variant: 'neutral', text: 'Off' },
  starting: { variant: 'accent', text: 'Setting up…' },
  on: { variant: 'success', text: 'Available on your tailnet' },
  problem: { variant: 'warning', text: 'Not available yet' },
}

// The message says what to do, in fft's or Tailscale's own words.
const problems: Record<TailscaleProblemCode, { title: string, link?: string }> = {
  missing: { title: 'Tailscale wasn’t found', link: 'Get Tailscale' },
  outdated: { title: 'Tailscale is too old', link: 'Get the latest version' },
  stopped: { title: 'Tailscale isn’t running' },
  signed_out: { title: 'Tailscale is signed out' },
  needs_approval: { title: 'This machine needs approval', link: 'Open machines' },
  https_disabled: { title: 'HTTPS is off for your tailnet', link: 'Enable HTTPS' },
  permission: { title: 'fft needs permission' },
  no_owner: { title: 'Nobody is allowed yet' },
  no_port: { title: 'No port is free' },
  failed: { title: 'Tailscale access failed' },
}

/** The current state and what to do about a problem. Screen readers hear it when it changes. */
function State({ access: { status, failure, change, isCut } }: { access: Access }) {
  const region = useRef<HTMLDivElement>(null)
  const state = status?.state ?? (failure ? 'unknown' : undefined)
  // A button that had the focus may have gone with the last state.
  useEffect(() => {
    if (state && (!document.activeElement || document.activeElement === document.body)) region.current?.focus()
  }, [state])
  const problem = status?.problem
  const known = problem && problems[problem.code]
  return <>
    {failure && <Banner role="alert" status="error" title={failure.title} description={failure.help} />}
    <VStack gap={3} hAlign="stretch" role="status" aria-label="Tailscale status" tabIndex={-1} ref={region}>
      {status ? <HStack gap={2} vAlign="center">
        <StatusDot variant={states[status.state].variant} label="" aria-hidden />
        <Text>{states[status.state].text}</Text>
      </HStack> : <Text>{failure ? 'Current state unknown' : 'Loading…'}</Text>}
      {isCut && <Banner status="info" title="This page is now disconnected"
        description="To turn Tailscale access on again, open fft on the machine it runs on." />}
      {problem && known && <Banner status="warning" title={known.title} collapsible={false}
        description={<Text wordBreak="break-word">{problem.message}</Text>}>
        <VStack gap={3}>
          <Text color="secondary">fft keeps trying by itself.</Text>
          <HStack gap={2} wrap="wrap">
            {problem.link && <Button size="sm" variant="primary" label={known.link ?? 'Open help'}
              icon={<Icon icon="externalLink" />} href={problem.link} target="_blank" rel="noopener noreferrer" />}
            <Button size="sm" variant="secondary" label="Try again" icon={<Icon icon={Refresh} />}
              isLoading={change.isPending} onClick={() => change.mutate({ enabled: true })} />
          </HStack>
        </VStack>
      </Banner>}
    </VStack>
  </>
}

function Address({ url }: { url: string }) {
  return <CodeBlock code={url} isWrapped hasLanguageLabel={false} width="100%" />
}

// Scanners need four light modules around the code.
const MARGIN = 4
const SCALE = 6

/** Always black on white, as many scanners can't read the inverse in dark mode. */
function QrCode({ rows, url }: { rows: string[], url: string }) {
  const size = rows.length + 2 * MARGIN
  const dark = rows.flatMap((row, y) => [...row.matchAll(/1+/g)].map(({ index, 0: run }) =>
    `M${index + MARGIN} ${y + MARGIN}h${run.length}v1h-${run.length}z`)).join('')
  return <svg role="img" aria-label={'QR code for ' + url} viewBox={`0 0 ${size} ${size}`} width={size * SCALE}
    style={{ maxWidth: '100%', height: 'auto' }} shapeRendering="crispEdges">
    <rect width={size} height={size} fill="white" />
    <path d={dark} fill="black" />
  </svg>
}

const shared = 'Everyone allowed shares this library. They see and change the same read and starred articles.'

/** The section in the settings. */
export function TailscaleSettings({ openPhone }: { openPhone: () => void }) {
  const access = useTailscale()
  const { status, last, change, isCut } = access
  const [isAsking, setAsking] = useState(false)
  function turn(enabled: boolean) {
    if (!enabled && status && isThrough(status)) setAsking(true)
    else change.mutate({ enabled })
  }
  return <VStack gap={4} hAlign="stretch">
    <Heading level={3}>Tailscale</Heading>
    <Switch label="Tailscale access" value={!!last && last.state !== 'off'} isLoading={change.isPending}
      isDisabled={!status || isCut} onChange={turn}
      description="Read on your phone and other devices in your Tailscale network, your tailnet, without a password." />
    <State access={access} />
    {status?.url && <>
      <Address url={status.url} />
      <HStack>
        <Button size="sm" variant="secondary" label="Open on phone" icon={<Icon icon={Phone} />} onClick={openPhone} />
      </HStack>
      <VStack gap={1} hAlign="stretch">
        <Heading level={4}>Who is allowed</Heading>
        <List density="compact">
          {status.logins.map(login => <ListItem key={login} label={<Text wordBreak="break-word">{login}</Text>} />)}
        </List>
      </VStack>
    </>}
    <Text color="secondary">{shared} To allow more Tailscale users than this machine’s owner, add their logins
      to <Text type="code">allow</Text> under <Text type="code">[tailscale]</Text> in config.toml and restart fft.</Text>
    <AlertDialog isOpen={isAsking} onOpenChange={setAsking} title="Turn off Tailscale access?"
      description="You opened this page through Tailscale, so it will stop working here. You can only turn access on again from the machine that runs fft."
      actionLabel="Turn off" onAction={() => {
        setAsking(false)
        change.mutate({ enabled: false, isCut: true })
      }} />
  </VStack>
}

export function OpenOnPhone() {
  const access = useTailscale()
  const { status, change } = access
  return <VStack gap={4} hAlign="stretch">
    {status?.state === 'off' && <Text>
      With Tailscale access, you can read on your phone without a password. Both this machine and the phone
      need Tailscale.</Text>}
    <State access={access} />
    {status?.state === 'off' && <HStack>
      <Button variant="primary" label="Turn on Tailscale access" isLoading={change.isPending}
        onClick={() => change.mutate({ enabled: true })} />
    </HStack>}
    {status?.url && <>
      {status.qr && <Center><QrCode rows={status.qr} url={status.url} /></Center>}
      <Text>Scan the code with your phone’s camera, or open this address there. The phone must be connected to the
        same tailnet, as a user who is allowed.</Text>
      <Address url={status.url} />
    </>}
    <Text color="secondary">{shared}</Text>
  </VStack>
}
