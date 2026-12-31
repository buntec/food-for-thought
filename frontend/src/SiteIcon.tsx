import { useState } from 'react'
import { Icon } from '@astryxdesign/core/Icon'
import { Feed } from './icons'

// The size of Astryx's small icons.
const side = '1rem'
// Follows the icon's shape, in the color of text. So black icons show on dark backgrounds and white ones on light.
// Twice, as one such thin shadow is too faint.
const edge = 'drop-shadow(0 0 0.5px var(--color-text-primary)) '.repeat(2)

/** The icon of a feed's site, beside the feed's name. Without one, or if it's broken, a neutral one of the same size. */
export function SiteIcon({ icon, isInline }: {
  /** From `Feed.icon`. */
  icon: string | null | undefined,
  isInline?: boolean,
}) {
  const [broken, setBroken] = useState<string>()
  // Icon has no prop to sit within a line of text.
  const inline = isInline && { display: 'inline-block', verticalAlign: 'text-bottom' }
  if (!icon || icon === broken) return <Icon icon={Feed} size="sm" style={{ ...inline }} />
  // fft serves its own checked copy, never the site's address.
  return <img src={'/api/icons/' + icon} alt="" aria-hidden loading="lazy" draggable={false} onError={() => setBroken(icon)}
    style={{ width: side, height: side, objectFit: 'contain', flexShrink: 0, filter: edge, ...inline }} />
}
