import { useCallback, useLayoutEffect, useRef, useState } from 'react'
import { flushSync } from 'react-dom'

type Shortcut = {
  action: string, group: string, label: string,
  // A space separates keys pressed one after the other.
  keys: readonly string[],
  // Keep acting while the key is held.
  repeats?: boolean,
}

// Both the key handler and the help overlay use this list.
export const shortcuts = [
  { action: 'next', group: 'Move', label: 'Open next entry', keys: ['j'], repeats: true },
  { action: 'previous', group: 'Move', label: 'Open previous entry', keys: ['k'], repeats: true },
  { action: 'selectNext', group: 'Move', label: 'Select next entry without opening it', keys: ['n'], repeats: true },
  { action: 'selectPrevious', group: 'Move', label: 'Select previous entry without opening it', keys: ['p'], repeats: true },
  { action: 'open', group: 'Move', label: 'Open selected entry', keys: ['o', 'enter'] },
  { action: 'pageDown', group: 'Move', label: 'Scroll down, then open next entry', keys: ['space'], repeats: true },
  { action: 'pageUp', group: 'Move', label: 'Scroll up, then open previous entry', keys: ['shift+space'], repeats: true },
  { action: 'read', group: 'Entry', label: 'Mark read or unread', keys: ['m'] },
  { action: 'tags', group: 'Entry', label: 'Edit tags', keys: ['t'] },
  { action: 'star', group: 'Entry', label: 'Star or unstar', keys: ['s'] },
  { action: 'original', group: 'Entry', label: 'Open original in a new tab', keys: ['v'] },
  { action: 'search', group: 'Lists', label: 'Search entries', keys: ['/'] },
  { action: 'markAll', group: 'Lists', label: 'Mark all read', keys: ['shift+a'] },
  { action: 'refresh', group: 'Lists', label: 'Refresh feeds in this list', keys: ['r'] },
  { action: 'showNew', group: 'Lists', label: 'Show new entries', keys: ['.'] },
  { action: 'nextList', group: 'Lists', label: 'Next feed, folder or tag', keys: ['shift+n'], repeats: true },
  { action: 'previousList', group: 'Lists', label: 'Previous feed, folder or tag', keys: ['shift+p'], repeats: true },
  { action: 'unread', group: 'Lists', label: 'Show unread', keys: ['g u'] },
  { action: 'all', group: 'Lists', label: 'Show all', keys: ['g a'] },
  { action: 'starred', group: 'Lists', label: 'Show starred', keys: ['g s'] },
  { action: 'help', group: 'Help', label: 'Show keyboard shortcuts', keys: ['?'] },
] as const satisfies readonly Shortcut[]

type Action = typeof shortcuts[number]['action']

/** Text for a button's tooltip, which names the button and its shortcut. */
export function hint(label: string, action: Action, hasShortcuts: boolean) {
  if (!hasShortcuts) return label
  const { keys: [key] } = shortcuts.find(item => item.action === action)!
  return `${label} (${key.split('+').map(part => part[0].toUpperCase() + part.slice(1)).join('+')})`
}

// Leave out actions that aren't available. Their keys then do what they normally do.
export type Handlers = Partial<Record<Action, (event: KeyboardEvent) => void>>

const sequenceTimeout = 1500

function keyName(event: KeyboardEvent) {
  const key = event.key === ' ' ? 'space' : event.key.toLowerCase()
  // Shift is already part of punctuation such as "?".
  return event.shiftKey && /^(\p{L}|space|enter)$/u.test(key) ? 'shift+' + key : key
}

// Whether the focused control or an open dialog needs this key itself.
function isTaken(event: KeyboardEvent, key: string) {
  if (document.querySelector('dialog[open], [aria-modal="true"]:not(dialog)')) return true
  const { target } = event
  if (!(target instanceof Element)) return false
  if (target instanceof HTMLElement && target.isContentEditable) return true
  // A menu button keeps the focus for a moment while its menu opens.
  if (target.closest('input, textarea, select, [role="textbox"], [role="combobox"], [role="listbox"], '
    + '[role="menu"], [role="dialog"], [role="alertdialog"], '
    + '[aria-haspopup][aria-expanded="true"]')) return true
  const control = 'summary, audio, video, [role="button"], '
  // The current tab has nothing to activate, so Space can still scroll.
  if (key.endsWith('space')) return !!target.closest(control + 'button:not([aria-current])')
  if (key.endsWith('enter')) return !!target.closest(control + 'button, a')
  return false
}

// Astryx's useHotkeys consumes a key before its handler can decline it and has
// no key sequences. Space and Enter must keep working on focused controls.
export function useShortcuts(handlers: Handlers, isEnabled: boolean) {
  const latest = useRef(handlers)
  useLayoutEffect(() => { latest.current = handlers })
  // Before the first paint, so that a key pressed as soon as the reader shows isn't lost.
  useLayoutEffect(() => {
    if (!isEnabled) return
    let prefix = { keys: '', expires: 0 }
    function onKeyDown(event: KeyboardEvent) {
      // Autofill sends keydown events without a key.
      if (!event.key || ['Shift', 'CapsLock'].includes(event.key)) return
      const start = event.timeStamp < prefix.expires ? prefix.keys : ''
      prefix = { keys: '', expires: 0 }
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return
      const key = keyName(event)
      if (isTaken(event, key)) return
      const keys = start + key
      const shortcut = shortcuts.find((item: Shortcut) => item.keys.includes(keys))
      if (shortcut) {
        // The address changes before its event arrives. Render it first, so that
        // a quick second key acts on the new list.
        flushSync(() => window.dispatchEvent(new HashChangeEvent('hashchange')))
        const handler = latest.current[shortcut.action]
        if (!handler) return
        event.preventDefault()
        if (!event.repeat || 'repeats' in shortcut) handler(event)
      } else if (shortcuts.some(item => item.keys.some(other => other.startsWith(keys + ' ')))) {
        event.preventDefault()
        prefix = { keys: keys + ' ', expires: event.timeStamp + sequenceTimeout }
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [isEnabled])
}

export function useShortcutSetting() {
  const [isEnabled, setEnabled] = useState(() => {
    try {
      return localStorage.getItem('shortcuts') !== 'off'
    } catch {
      return true
    }
  })
  const change = useCallback((next: boolean) => {
    setEnabled(next)
    try {
      localStorage.setItem('shortcuts', next ? 'on' : 'off')
    } catch {
      // The choice still applies to this tab when storage is unavailable.
    }
  }, [])
  return [isEnabled, change] as const
}
