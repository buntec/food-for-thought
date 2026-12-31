import { createContext, useContext, useLayoutEffect, useMemo, useRef, useState, type Dispatch, type ReactNode, type RefObject, type SetStateAction } from 'react'
import { Icon } from '@astryxdesign/core/Icon'
import { IconButton } from '@astryxdesign/core/IconButton'
import { CheckboxList, CheckboxListItem } from '@astryxdesign/core/CheckboxList'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { useClickableContainer, useMediaQuery } from '@astryxdesign/core/hooks'
import { HStack, Layout, LayoutContent, StackItem } from '@astryxdesign/core/Layout'
import { Text } from '@astryxdesign/core/Text'
import { VisuallyHidden } from '@astryxdesign/core/VisuallyHidden'
import type { Entry, EntryPage, FieldDefinition, FieldSort, FieldType, FieldValue } from './api.generated'

export type Column = FieldDefinition & { key: string, width: number }

export function columnsFor(definitions: EntryPage['field_definitions'], isTouch = false): Column[] {
  const fields = Object.entries(definitions ?? {}).map(([key, definition]) => {
    const label = definition.label.replace(/ +/g, ' ')
    return { key, type: definition.type, label, qualified: `${label} (${key})` }
  })
  // A plugin label can itself match the title heading or another field's
  // disambiguated label. Reserve those names before checking for duplicates.
  const labels = new Set(['Article', 'Arrival order', ...fields.map(field => field.qualified)])
  const repeated = new Set<string>()
  for (const { label } of fields) {
    if (labels.has(label)) repeated.add(label)
    labels.add(label)
  }
  return fields.map(({ key, type, label: name, qualified }) => {
    const label = repeated.has(name) ? qualified : name
    // The narrow ones fit a word such as "Comments" beside the button to sort, which is larger by touch.
    const width = type === 'timestamp' ? 12 : type === 'text' || label.length > 10 ? 10 : isTouch ? 7.5 : 6.5
    return { key, label, type, width }
  })
}

function readKeys(feed: number): string[] {
  try {
    const keys: unknown = JSON.parse(localStorage.getItem('columns:' + feed) ?? '[]')
    if (Array.isArray(keys)) return keys.filter(key => typeof key === 'string')
  } catch {
    // Storage may be blocked or contain invalid JSON.
  }
  return []
}

type Choices = Map<number, string[]>
const Preferences = createContext<[Choices, Dispatch<SetStateAction<Choices>>] | null>(null)

// The feed being managed can differ from the open list. Both pickers share
// the same choices for the session, even when browser storage is blocked.
export function ColumnPreferences({ children }: { children: ReactNode }) {
  const state = useState<Choices>(() => new Map())
  return <Preferences value={state}>{children}</Preferences>
}

export function useColumns(feed: number | undefined, definitions: EntryPage['field_definitions']) {
  const [choices, setChoices] = useContext(Preferences)!
  const keys = useMemo(() => feed === undefined ? [] : choices.get(feed) ?? readKeys(feed), [feed, choices])
  const isTouch = useMediaQuery('(pointer: coarse)')
  const available = useMemo(() => columnsFor(feed === undefined ? undefined : definitions, isTouch), [feed, definitions, isTouch])
  const visible = available.filter(column => keys.includes(column.key))
  function change(next: string[]) {
    if (feed === undefined) return
    setChoices(previous => new Map(previous).set(feed, next))
    try {
      localStorage.setItem('columns:' + feed, JSON.stringify(next))
    } catch {
      // Keep the choice in this tab.
    }
  }
  return { available, visible, change }
}

export function ColumnPicker({ available, visible, change, isOpen, close }: ReturnType<typeof useColumns> & { isOpen: boolean, close: () => void }) {
  const group = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    // A refresh may have removed the focused checkbox while the dialog was open.
    if (isOpen && document.activeElement === document.body) group.current?.querySelector('input')?.focus()
  }, [available, isOpen])
  return <Dialog isOpen={isOpen} onOpenChange={close}>
    <Layout header={<DialogHeader title="Article columns" onOpenChange={close} />}
      content={<LayoutContent isScrollable>
        <CheckboxList ref={group} label="Show in this feed" value={visible.map(column => column.key)} onChange={change}>
          {available.map(({ key, label, type }) => <CheckboxListItem key={key} value={key}
            label={<Text wordBreak="break-word">{label}</Text>} description={type} />)}
        </CheckboxList>
      </LayoutContent>} />
  </Dialog>
}

const numbers = new Intl.NumberFormat(undefined, { maximumSignificantDigits: 17 })
const scientific = new Intl.NumberFormat(undefined, { notation: 'scientific', maximumSignificantDigits: 17 })
const timestamps = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'medium' })

export function formatField(type: FieldType, value: FieldValue | undefined) {
  switch (type) {
    case 'number':
      if (typeof value !== 'number' || !Number.isFinite(value)) return
      // Preserve exponent notation instead of filling the cell with zeros.
      return (String(value).includes('e') ? scientific : numbers).format(value)
    case 'timestamp': {
      if (typeof value !== 'number' || !Number.isInteger(value)) return
      const date = new Date(value * 1000)
      return Number.isFinite(date.getTime()) ? timestamps.format(date) : undefined
    }
    case 'boolean': return typeof value === 'boolean' ? value ? 'Yes' : 'No' : undefined
    case 'text': return typeof value === 'string' && value.trim() ? value : undefined
  }
}

// Measure the list itself. Even a desktop window can have a phone-sized list
// beside the article. Reserve room for the headline, row insets and gaps.
export function useWideColumns(section: RefObject<HTMLElement | null>, columns: Column[]) {
  const minimum = Math.max(25, columns.reduce((sum, column) => sum + column.width + 0.5, 14))
  const [width, setWidth] = useState(0)
  const enabled = columns.length > 0
  useLayoutEffect(() => {
    const element = section.current
    if (!element || !enabled) return
    const measure = () => {
      const rem = parseFloat(getComputedStyle(document.documentElement).fontSize)
      setWidth(element.getBoundingClientRect().width / rem)
    }
    // Choose the layout before the virtualizer measures restored rows.
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [section, enabled])
  return enabled && width >= minimum
}

// Astryx's sortable table heading, for a list that isn't a table: a label with a button beside it, which the label
// presses too. The label stays on the side of its values, sorted or not. It can't be selected, as a double click
// would do so, and a click on selected text doesn't sort. HStack has no props for the pointer or selection.
function SortHeading({ column, sort, change }: Sorting & { column: Column }) {
  const heading = useRef<HTMLDivElement>(null)
  const button = useRef<HTMLButtonElement>(null)
  const press = useClickableContainer({ containerRef: heading, interactiveRef: button })
  const active = sort?.key === column.key
  const descending = !active || !sort.descending
  const direction = active ? sort.descending ? 'descending' : 'ascending' : ''
  const isNumber = column.type === 'number'
  const label = <Text type="label" maxLines={2} wordBreak="break-word" justify={isNumber ? 'end' : 'start'}>{column.label}</Text>
  const action = `Sort ${descending ? 'descending' : 'ascending'}`
  return <HStack ref={heading} {...press} gap={1} vAlign="center" hAlign={isNumber ? 'end' : 'start'}
    style={{ cursor: 'pointer', userSelect: 'none', WebkitUserSelect: 'none' }}>
    {!isNumber && label}
    <IconButton ref={button} size="sm" variant="ghost" tooltip={action}
      label={`${column.label}${active ? ', sorted ' + direction : ''}. ${action}`}
      icon={<Icon icon={active ? sort.descending ? 'arrowDown' : 'arrowUp' : 'arrowsUpDown'} size="xsm" color={active ? 'accent' : 'secondary'} />}
      onClick={() => change({ key: column.key, type: column.type, descending })} />
    {isNumber && label}
  </HStack>
}

export type Sorting = { sort?: FieldSort, change: (sort: FieldSort) => void }

// The headings and the values below them have the same widths, inline as StackItem has no prop for them.
export function ColumnHeadings({ columns, sorting, inset }: { columns: Column[], sorting?: Sorting, inset: number }) {
  return <HStack gap={2} padding={2} role="group" aria-label="Article columns" vAlign="center" style={{
    // Cover the scrollport's top padding so rows cannot show above the headings.
    // HStack has no props for positions or backgrounds.
    position: 'sticky', top: `calc(-1 * var(--spacing-${inset}))`,
    zIndex: 2, background: 'var(--color-background-surface)',
  }}>
    <StackItem size="fill"><Text type="label">Article</Text></StackItem>
    {columns.map(column => <StackItem key={column.key} style={{ width: column.width + 'rem' }}>
      {sorting ? <SortHeading column={column} {...sorting} /> :
        <Text type="label" maxLines={2} wordBreak="break-word" justify={column.type === 'number' ? 'end' : 'start'}>{column.label}</Text>}
    </StackItem>)}
  </HStack>
}

export function FieldValues({ columns, entry, wide }: { columns: Column[], entry: Entry, wide: boolean }) {
  return <HStack as="span" gap={2} wrap={wide ? 'nowrap' : 'wrap'} vAlign="center">
    {columns.map(({ key, label, type, width }) => {
      const value = formatField(type, entry.fields?.[key])
      const content = value ?? <><VisuallyHidden>Missing</VisuallyHidden><Text type="inherit" aria-hidden>—</Text></>
      return wide ? <StackItem as="span" key={key} style={{ width: width + 'rem' }}>
        <VisuallyHidden>{label} </VisuallyHidden>
        <Text type="supporting" maxLines={2} wordBreak="break-word" hasTabularNumbers
          justify={type === 'number' ? 'end' : 'start'}>{content}</Text>
      </StackItem> : <HStack as="span" key={key} maxWidth="100%" gap={1}>
        <StackItem as="span" size="static" style={{ maxWidth: '12rem' }}>
          <Text type="supporting" weight="semibold" maxLines={2} wordBreak="break-word">{label}</Text>
        </StackItem>
        <Text type="supporting" maxLines={2} wordBreak="break-word" hasTabularNumbers>{content}</Text>
      </HStack>
    })}
  </HStack>
}
