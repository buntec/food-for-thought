// Shared by all tabs of this browser. It only matters whether it changes.
const key = 'signed-out'

function read() {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

/** Tells the other tabs that the session is over. */
export function noteSignOut() {
  try {
    localStorage.setItem(key, String(Date.now()))
  } catch {
    // The other tabs still find out from the server.
  }
}

/** Calls back once another tab has signed out, also without a connection to the server. */
export function watchSignOut(onSignOut: () => void) {
  const seen = read()
  const check = () => { if (read() !== seen) onSignOut() }
  window.addEventListener('storage', check)
  // Suspended tabs may miss that event.
  window.addEventListener('pageshow', check)
  document.addEventListener('visibilitychange', check)
  return () => {
    window.removeEventListener('storage', check)
    window.removeEventListener('pageshow', check)
    document.removeEventListener('visibilitychange', check)
  }
}
