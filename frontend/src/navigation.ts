const route = /^#(library|tag-\d+|feed-\d+|folder-\d+)\/(unread|all|starred)(\/(best|date|fields)\/([^/]+)|\/fields(?:\/.*)?)?(?:\/(\d+))?$/

/** The list and open article of an address. Anything else is the unread library. */
export function parse(hash: string) {
  const [, scope = 'library', filter = 'unread', suffix = '', order, encoded, id] = route.exec(hash) ?? []
  // Search travels across the sidebar. Fields belong to one feed and
  // only carry over between its Unread, All and Starred tabs.
  // Keep a broken /fields suffix in its original scope. An empty operand
  // fails validation and blocks marking until the reader resets the view.
  const fields = suffix.startsWith('/fields') ? encoded ?? '' : undefined
  const search = fields === undefined ? suffix : ''
  const q = search ? new URLSearchParams('q=' + encoded).get('q') ?? '' : ''
  return { scope, filter, id, fields, suffix: search, tabSuffix: suffix, q, byDate: order === 'date', url: '#' + scope + '/' + filter + suffix }
}

export const isList = (hash: string) => route.test(hash)

export function subscribe(update: () => void) {
  window.addEventListener('hashchange', update)
  return () => window.removeEventListener('hashchange', update)
}

export function go(hash: string) {
  location.hash = hash
}

/** Changes the address without adding a history entry. */
export function replace(hash: string) {
  history.replaceState(history.state, '', hash)
  window.dispatchEvent(new HashChangeEvent('hashchange'))
}

// Each history entry remembers the address it was opened from. Entries already
// visited have a state, so one without it is new and not reached by Back.
if (!history.state) history.replaceState({}, '')
window.addEventListener('hashchange', ({ oldURL, newURL }) => {
  if (oldURL && newURL === location.href && !history.state) history.replaceState({ from: new URL(oldURL).hash }, '')
})

// Going back takes a moment. A second tap meanwhile would leave the list too.
let isLeaving = false
window.addEventListener('hashchange', () => { isLeaving = false })

/** Leaves an article for its list, like the browser's Back if that's where it was opened. */
export function closeArticle() {
  if (isLeaving) return
  const { url } = parse(location.hash)
  const from: unknown = history.state?.from
  if (typeof from === 'string' && (!from || isList(from)) && !parse(from).id && parse(from).url === url) {
    isLeaving = true
    history.back()
  } else replace(url)
}
