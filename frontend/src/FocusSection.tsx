import { VStack, type VStackProps } from '@astryxdesign/core/Layout'

/** The content of a dialog or a part of it, which takes the focus when it changes. */
export function FocusSection({ label, style, ...props }: Omit<VStackProps, 'as' | 'tabIndex' | 'aria-label'> & { label: string }) {
  // Keeps the focus ring clear of the content. VStack has no prop for it.
  return <VStack {...props} as="section" tabIndex={-1} aria-label={label} style={{ outlineOffset: 'var(--spacing-1)', ...style }} />
}
