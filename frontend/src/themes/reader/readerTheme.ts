import { defineTheme } from '@astryxdesign/core/theme'
import { neutralTheme } from '@astryxdesign/theme-neutral'

// Run `npm run theme` after a change. The app loads the built files beside this one.
export const readerTheme = defineTheme({
  name: 'reader',
  extends: neutralTheme,
  components: {
    // The buttons at its top fit in one line, also at touch size, and feeds have room for their icons.
    // It reaches behind a cutout at its side, with that much more width to keep its content clear.
    'side-nav': {
      base: {
        width: 'calc(260px + var(--size-element-sm) + env(safe-area-inset-left, 0px))',
        paddingInlineStart: 'env(safe-area-inset-left, 0px)',
      },
    },
    tab: { base: { minWidth: 'var(--size-element-md)', justifyContent: 'center' } },
    'dropdown-menu-item': { base: { minHeight: 'var(--size-element-md)' } },
    'selector-option-row': { base: { minHeight: 'var(--size-element-md)' } },
    // Drawn behind the status bar and cutouts, with its content clear of them.
    'mobile-nav-drawer': {
      base: {
        paddingBlockStart: 'env(safe-area-inset-top, 0px)', paddingBlockEnd: 'env(safe-area-inset-bottom, 0px)',
        paddingInlineStart: 'env(safe-area-inset-left, 0px)',
      },
    },
  },
  adaptations: {
    rules: [{
      // A fingertip needs about 44 pixels, at any width.
      when: { pointer: 'coarse' },
      value: {
        tokens: { '--size-element-sm': '44px', '--size-element-md': '44px', '--size-element-lg': '44px' },
      },
    }],
  },
})
