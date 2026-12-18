import type { SVGProps } from 'react'

// Icons that the theme doesn't have, drawn like its Lucide ones.
const outline = {
  viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor',
  strokeWidth: 2, strokeLinecap: 'round', strokeLinejoin: 'round',
} as const

const points = '12 2.5 15 8.8 21.9 9.8 16.9 14.6 18.1 21.5 12 18.2 5.9 21.5 7.1 14.6 2.1 9.8 9 8.8'

export function Star(props: SVGProps<SVGSVGElement>) {
  return <svg {...outline} {...props}><polygon points={points} /></svg>
}

export function StarFilled(props: SVGProps<SVGSVGElement>) {
  return <svg {...outline} fill="currentColor" {...props}><polygon points={points} /></svg>
}

export function Refresh(props: SVGProps<SVGSVGElement>) {
  return <svg {...outline} {...props}><path d="M21 12a9 9 0 1 1-2.6-6.4L21 8 M21 3v5h-5" /></svg>
}

export function Envelope(props: SVGProps<SVGSVGElement>) {
  return <svg {...outline} {...props}><path d="M3 5h18v14H3z M3 7l9 6 9-6" /></svg>
}

export function EnvelopeOpen(props: SVGProps<SVGSVGElement>) {
  return <svg {...outline} {...props}><path d="M3 9l9-6 9 6v11H3z M3 10l9 6 9-6" /></svg>
}
