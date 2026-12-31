import { useLayoutEffect, useRef, useState } from 'react'
import { Button } from '@astryxdesign/core/Button'
import { Icon } from '@astryxdesign/core/Icon'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { Selector } from '@astryxdesign/core/Selector'
import { Text } from '@astryxdesign/core/Text'
import { TextInput } from '@astryxdesign/core/TextInput'
import { formatField, type Column } from './Columns'
import { comparison, comparisons, type Criteria } from './fields'
import type { FieldPredicate } from './api.generated'

type Props = {
  columns: Column[]
  criteria: Criteria
  change: (next: Criteria) => void
}

function describe(columns: Column[], { key, test }: FieldPredicate) {
  const column = columns.find(c => c.key === key)
  if (!column) return
  const [operator, value] = Object.entries(test)[0]
  const names: Record<string, string> = comparisons[column.type]
  const values = Array.isArray(value) ? value : [value]
  const operand = values.map(v => column.type === 'text' ? JSON.stringify(v) : formatField(column.type, v)).join(' – ')
  const description = names[operator].toLowerCase()
  return column.label + ' ' + description + ' ' + operand
}

export function ActiveFields({ columns, criteria, change, wrap }: Props & { wrap?: boolean }) {
  const { sort, predicates } = criteria
  if (!sort && !predicates.length) return null
  const sorted = columns.find(c => c.key === sort?.key)
  const remove = <Icon icon="close" size="xsm" />
  // Neither HStack nor Button has a prop against shrinking.
  const keepSize = { flexShrink: 0 }
  return <HStack role="group" aria-label="Active sort and filters" gap={1} padding={1} data-scrolls wrap={wrap ? 'wrap' : 'nowrap'}
    isScrollable style={keepSize}>
    {sort && sorted && <Button size="sm" style={keepSize}
      label={`${sorted.label} ${sort.descending ? 'descending' : 'ascending'}. Return to arrival order`}
      icon={<Icon icon={sort.descending ? 'arrowDown' : 'arrowUp'} size="sm" />} endContent={remove}
      onClick={() => change({ predicates })}>
      {sorted.label}
    </Button>}
    {predicates.map((predicate, i) => {
      const info = describe(columns, predicate)
      if (!info) return null
      return <Button key={i} size="sm" style={keepSize}
        label={'Remove ' + info} tooltip={info} endContent={remove}
        onClick={() => change({ sort, predicates: predicates.filter((_, index) => i !== index) })}>
        {info}
      </Button>
    })}
  </HStack>
}

function AddFilter({ column, add }: { column: Column, add: (predicate: FieldPredicate) => void }) {
  const { key, type } = column
  const options = Object.entries(comparisons[type]).map(([value, label]) => ({ value, label }))
  const [operator, setOperator] = useState(options[0].value)
  const [from, setFrom] = useState(type === 'boolean' ? 'yes' : '')
  const [to, setTo] = useState('')
  const [error, setError] = useState('')
  const range = operator === 'between' || operator === 'during'
  const description = type === 'timestamp' ? 'Local date and optional time, e.g. 2026-06-30 15:45:00'
    : type === 'text' ? 'Case-sensitive, including spaces.' : undefined
  return <form onSubmit={event => {
    event.preventDefault()
    try {
      add({ key, test: comparison(type, operator, from, to) })
    } catch (error) {
      setError((error as Error).message)
    }
  }}>
    <VStack gap={3}>
      {type === 'boolean' ? <Selector label="Value" options={[{ label: 'Yes', value: 'yes' }, { label: 'No', value: 'no' }]}
        value={from} onChange={value => setFrom(value!)} /> : <>
        <Selector label="Comparison" options={options} value={operator} onChange={value => setOperator(value!)} />
        <TextInput label={range ? 'From' : 'Value'} description={description} value={from} onChange={setFrom} />
        {range && <TextInput label="Through" value={to} onChange={setTo} />}
      </>}
      {error && <Text role="alert">{error}</Text>}
      <Button variant="primary" type="submit" label="Add filter" />
    </VStack>
  </form>
}

export function FieldDialog({ isOpen, close, ...props }: Props & { isOpen: boolean, close: () => void }) {
  return <Dialog isOpen={isOpen} onOpenChange={close} purpose="form">
    {isOpen && <FieldForm {...props} close={close} />}
  </Dialog>
}

function FieldForm({ columns, criteria, change, close }: Props & { close: () => void }) {
  const { sort, predicates } = criteria
  const [draft, setDraft] = useState(columns[0])
  const selected = columns.find(c => c.key === draft.key && c.type === draft.type)
  const field = useRef<HTMLButtonElement>(null)
  useLayoutEffect(() => {
    if (!selected && document.activeElement === document.body) field.current?.focus()
  }, [selected])
  const options = columns.map(({ key, label }) => ({ value: key, label }))
  function order(value: string) {
    if (!value) return change({ predicates })
    const column = columns.find(c => c.key === value)!
    change({ predicates, sort: { key: column.key, type: column.type, descending: true } })
  }
  return <Layout header={<DialogHeader title="Sort and filter" onOpenChange={close} />}
    content={<LayoutContent isScrollable>
      <VStack gap={3}>
        <Selector label="Sort by" value={sort?.key ?? ''} options={[{ value: '', label: 'Arrival order' }, ...options]}
          onChange={value => order(value!)} />
        {sort && <Button label={sort.descending ? 'Sort ascending' : 'Sort descending'}
          onClick={() => change({ predicates, sort: { ...sort, descending: !sort.descending } })} />}
        <ActiveFields wrap columns={columns} criteria={criteria} change={change} />
        {predicates.length >= 16 ? <Text>Remove a filter before adding another. The limit is 16.</Text> : <>
          <Selector ref={field} label="Filter by" value={selected?.key} options={options}
            onChange={value => setDraft(columns.find(column => column.key === value)!)} />
          {selected ? <AddFilter key={selected.key} column={selected} add={predicate =>
            change({ sort, predicates: [...predicates, predicate] })} />
            : <Text role="alert">{draft.label} changed or was removed. Choose a field to continue.</Text>}
        </>}
      </VStack>
    </LayoutContent>} />
}
