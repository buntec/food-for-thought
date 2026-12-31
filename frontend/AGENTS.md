# AGENTS.md

Project-specific guidance for AI coding agents.

## food-for-thought rules

- Build the UI from Astryx components and theme tokens. Don't add another component library, Tailwind or
  hand-written stylesheets.
- The app's theme is `src/themes/reader/readerTheme.ts`. Run `npm run theme` after changing it. Don't edit the files
  built beside it, or `src/astryx-themes.ts`, by hand.
- Prefer an Astryx prop or pattern, then the theme. An inline style on an Astryx component needs a comment that says why
  neither works, once for a group of similar ones.
- Every screen must work at phone, tablet and desktop sizes, by touch and by keyboard. Add new ones to
  `browser/accessibility.browser.ts`, and run `just test-browser`.
- All `@astryxdesign/*` packages have the same exact version, as each theme works with one Core release.
  Upgrade them together, then run `npx astryx upgrade --from <old version> --apply`.
- For icons, use Astryx's built-in names where they exist (`npx astryx docs icons`), and otherwise Lucide through
  `src/icons.tsx`. A button with only an icon needs a `label` and a `tooltip`, using `hint()` from `src/shortcuts.ts` if
  it has a shortcut. Keep text where an icon alone would be unclear.
- The app's own files, fonts and icons included, never load from other servers, so that fft works offline.
  Only feed content may, such as images in articles.
- `.claude/CLAUDE.md` only imports this file. After `astryx init` or `astryx upgrade`, check that it still does.

<!-- ASTRYX:START -->
Astryx v0.7.36 · 180 components
CLI: run every command as `npx astryx <cmd>` (shown below as `astryx ...`).

SETUP (once, in app entry e.g. main.tsx) — without these, components render unstyled:
  import "@astryxdesign/core/reset.css";
  import "@astryxdesign/core/astryx.css";
  reset.css makes the page follow the OS light/dark setting. Existing app whose own colors don't follow it (no light-dark() or prefers-color-scheme): add :where(html:not([data-theme])) { color-scheme: light } after the imports, plus .dark { color-scheme: dark } if it puts .dark on <html>. A <Theme> doesn't change the app's own colors.

WORKFLOW — start every page from a template, never from scratch:
1. `astryx build "<idea>"` — names the template to scaffold from and the parts it lacks.
2. `astryx template <name> <path>` — scaffold it; keep its frame, gap and padding; replace the content.
3. `astryx component <Name>` to read props before using one; `astryx template <Block>` prints a block example to read for a part it lacks. Astryx names differ from other libraries: buttons, badges, tokens and tabs take their text in `label` (Text, Heading and Link take children), booleans start with `is` or `has` (`isOpen`, `isDisabled`), and every input takes `value` and `onChange`.
Changing an existing page? Keep it: skip step 2 and add components inside its sections; read a block example when it helps.
Before you deliver a build, run `astryx doctor --built <dir>`; don't deliver it if it fails.
When asked to share a page as one file, run `astryx experimental export <page.tsx>`: the file opens anywhere and its controls work; `--reverse` gets the source back.

RULES:
- No <div> — components handle all layout and spacing.
- Read `astryx docs layout` before changing a template's frame.
- Dense data = rows (Table, List/Item), not Card-wrapped lists. Badge = counts only.
- Style with component props first, then tokens (var(--color-*|--spacing-*|--radius-*)). No raw hex/px. No StyleX/Tailwind compiler here — don't use xstyle/utility classes directly. Some templates use StyleX and need a compiler plugin; see `astryx docs styling-overview`.
- Palettes and custom colors go through the theme, never :root overrides; so does a denser or roomier app, never gap and padding changes page by page. A change to one kind of part (the sidebar, its selected item, the gaps in a form) is a theme change too, not props on one page. Run `astryx theme add <slug>` to import; in code, extend an imported theme to customize it; `theme eject <slug>` only forks source. See `astryx docs theme`.
- SELF-CHECK: re-read the file; replace any raw <div>/<span>, imported .css/@apply, or hardcoded #hex/px with the component or a token.

`astryx help` lists every command. Key ones beyond the workflow:
  search "<query>"   find any component / hook / doc / template
  discover <words>   integrations you could add
  docs <topic>       getting-started, principles, tokens, theme … (`astryx docs` lists all)
  docs cli           commands and API reference
  docs authoring     build an integration package, and every field it holds
  upgrade --from <old version> --apply   run after a dependency bump
To remove this block, run `astryx init --remove-agents`, which removes it from the agent files at the project root and in the folder you run it in; from any other file it leaves, delete everything from ASTRYX:START to ASTRYX:END.
<!-- ASTRYX:END -->
