import { useLayoutEffect, type RefObject } from 'react'

/** Keeps the text at the top of a scrolling pane in place when its width changes,
 * such as on turning a phone. Browsers only do so for other changes of the layout. */
export function useReadingPosition(scroller: RefObject<HTMLElement | null>, isShown: boolean) {
  useLayoutEffect(() => {
    const pane = scroller.current
    if (!pane || !isShown) return
    let width = pane.clientWidth
    // The element at the top, and how much of it is above the edge.
    let top: { node: Element, share: number } | undefined
    const edge = () => pane.getBoundingClientRect().top
    function note() {
      // The new width has moved the text already. Keep what was noted before.
      if (!pane || pane.clientWidth !== width) return
      const { left, top: start } = pane.getBoundingClientRect()
      // Skip the gaps between paragraphs.
      for (const offset of [1, 12, 24, 36]) {
        const node = document.elementFromPoint(left + width / 2, start + offset)
        if (!node || node === pane || !pane.contains(node)) continue
        const box = node.getBoundingClientRect()
        top = { node, share: (start - box.top) / (box.height || 1) }
        if (!node.querySelector('p')) return
      }
    }
    const observer = new ResizeObserver(() => {
      if (pane.clientWidth === width) return
      width = pane.clientWidth
      if (!top?.node.isConnected || !pane.scrollTop) return
      const box = top.node.getBoundingClientRect()
      pane.scrollBy({ top: box.top + top.share * box.height - edge(), behavior: 'instant' })
    })
    observer.observe(pane)
    pane.addEventListener('scroll', note, { passive: true })
    return () => {
      observer.disconnect()
      pane.removeEventListener('scroll', note)
    }
  }, [scroller, isShown])
}
