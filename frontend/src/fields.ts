import type { EntryPage, EntryQuery, FieldComparison, FieldPredicate, FieldSort, FieldType } from './api.generated'

export type Criteria = { sort?: FieldSort, predicates: FieldPredicate[] }

export function fieldSuffix({ sort, predicates }: Criteria) {
  return '/fields/' + encodeURIComponent(JSON.stringify({ sort, predicates }))
}

export function fieldParams({ sort, predicates }: Criteria): EntryQuery {
  return {
    ...(sort && { sort: JSON.stringify(sort) }),
    ...(predicates.length && { predicates: JSON.stringify(predicates) }),
  }
}

export function isFieldQuery(query: EntryQuery) {
  return !!(query.sort || query.predicates)
}

// Preserve explicit arrival order in history even after the default changes.
// The API validates keys, comparisons and types against the current catalog.
// Never interpret an unreadable view as an unfiltered list.
export function readCriteria(encoded: string | undefined, saved: string | null): Criteria | null {
  try {
    const value = encoded !== undefined ? JSON.parse(decodeURIComponent(encoded))
      : saved === null ? { predicates: [] } : { sort: JSON.parse(saved), predicates: [] }
    if (!Array.isArray(value.predicates) || Object.keys(value).some(k => k !== 'sort' && k !== 'predicates')) return null
    if (value.sort !== undefined && (typeof value.sort?.key !== 'string' || typeof value.sort.type !== 'string'
      || typeof value.sort.descending !== 'boolean')) return null
    if (value.predicates.some((p: FieldPredicate) => typeof p?.key !== 'string' || !p.test || typeof p.test !== 'object')) return null
    return value
  } catch {
    return null
  }
}

export function savedOrder(feed: number) {
  try {
    return localStorage.getItem('sort:' + feed)
  } catch {
    return null
  }
}

export function saveOrder(feed: number, sort?: FieldSort) {
  try {
    if (sort) localStorage.setItem('sort:' + feed, JSON.stringify(sort))
    else localStorage.removeItem('sort:' + feed)
  } catch {
    // This view still has its own address.
  }
}

export const comparisons = {
  number: { at_least: 'At least', at_most: 'At most', number_eq: 'Equals', not_equal: 'Not equal to', greater: 'Greater than', less: 'Less than', between: 'Between' },
  boolean: { boolean_eq: 'Equals' },
  text: { contains: 'Contains', prefix: 'Starts with', text_eq: 'Equals' },
  timestamp: { after: 'After', before: 'Before', timestamp_eq: 'Equals', during: 'During' },
} as const

export function available({ sort, predicates }: Criteria, definitions: EntryPage['field_definitions']) {
  if (sort && definitions?.[sort.key]?.type !== sort.type) return false
  return predicates.every(({ key, test }) => {
    const type = definitions?.[key]?.type
    const operators = Object.keys(test)
    return type && operators.length === 1 && Object.hasOwn(comparisons[type], operators[0])
  })
}

function timestamp(input: string) {
  // Interpret dates without a time as local midnight, just like local times.
  const value = input.trim().replace(' ', 'T')
  const date = new Date(value.length === 10 ? value + 'T00:00' : value)
  const seconds = date.getTime() / 1000
  if (!/^\d{4}-\d\d-\d\d(?:T\d\d:\d\d(?::\d\d)?)?$/.test(value)
    || !Number.isInteger(seconds) || seconds > 253402300799
    || date.getDate() !== Number(value.slice(8, 10)) || date.getHours() !== Number(value.slice(11, 13))) {
    throw new Error('Enter a local date like 2026-06-30 or a time like 2026-06-30 15:45.')
  }
  return seconds
}

function numeric(input: string) {
  if (!/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(input.trim()) || !Number.isFinite(Number(input))) {
    throw new Error('Enter a finite number.')
  }
  return Number(input)
}

export function comparison(type: FieldType, operator: string, from: string, to: string): FieldComparison {
  if (!Object.hasOwn(comparisons[type], operator)) throw new Error('Choose a comparison for this field.')
  if (type === 'boolean') return { boolean_eq: from === 'yes' }
  if (type === 'text') {
    if (!from.trim() || from.includes('\0') || new TextEncoder().encode(from).length > 1024) {
      throw new Error('Enter nonblank text up to 1,024 bytes.')
    }
    return { [operator]: from } as FieldComparison
  }
  const parse = type === 'timestamp' ? timestamp : numeric
  const start = parse(from)
  if (operator === 'between' || operator === 'during') {
    const end = parse(to)
    if (end < start) throw new Error('The end must be at least the start.')
    return { [operator]: [start, end] } as FieldComparison
  }
  return { [operator]: start } as FieldComparison
}
