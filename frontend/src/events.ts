import type { LibraryEvent } from './api.generated'

// The server sends an event at least every 15 seconds.
const silence = 40_000

export type Connection = 'open' | 'lost' | 'refused'

type Handlers = {
  onEvent: (event: LibraryEvent) => void
  onStatus: (connection: Connection) => void
  onExpired: () => void
}

/** Keeps one event stream open while the page is visible. Every new stream
 * starts with a reload event, so reconnecting is also how the reader catches up. */
export function connect({ onEvent, onStatus, onExpired }: Handlers) {
  let source: EventSource | undefined
  let retry: ReturnType<typeof setTimeout> | undefined
  let delay = 1000
  let heard = 0

  function close() {
    clearTimeout(retry)
    source?.close()
    source = undefined
  }

  function open() {
    close()
    // Browsers limit connections per server across tabs, so hidden tabs hold none.
    if (document.visibilityState === 'hidden') return
    heard = Date.now()
    const current = source = new EventSource('/api/events')
    current.onmessage = message => {
      heard = Date.now()
      delay = 1000
      onStatus('open')
      onEvent(JSON.parse(message.data))
    }
    current.addEventListener('ping', () => { heard = Date.now() })
    current.onerror = () => {
      onStatus('lost')
      // Otherwise the browser is already reconnecting.
      if (current.readyState === EventSource.CLOSED) void probe(current)
    }
  }

  // EventSource hides the HTTP status that made it give up.
  async function probe(failed: EventSource) {
    let status = 0
    try {
      status = (await fetch('/api/health', { signal: AbortSignal.timeout(10_000) })).status
    } catch {
      // The server is unreachable. Keep trying.
    }
    if (source !== failed) return
    if (status === 401 || status === 403) {
      close()
      if (status === 401) onExpired()
      else onStatus('refused')
      return
    }
    retry = setTimeout(open, delay)
    delay = Math.min(delay * 2, 30_000)
  }

  function onVisibility() {
    if (document.visibilityState === 'hidden') close()
    else if (!source) open()
  }

  // After sleep or a network change a dead connection may never report an error.
  const watchdog = setInterval(() => {
    if (!source || source.readyState === EventSource.CLOSED || Date.now() - heard < silence) return
    onStatus('lost')
    open()
  }, 5000)
  document.addEventListener('visibilitychange', onVisibility)
  window.addEventListener('online', open)
  open()
  return () => {
    close()
    clearInterval(watchdog)
    document.removeEventListener('visibilitychange', onVisibility)
    window.removeEventListener('online', open)
  }
}
