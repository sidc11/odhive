import { describe, expect, it } from 'vitest'
import { filled } from './buttons'

const plain =
  'inline-flex min-h-9 items-center rounded-md border border-line px-3 hover:bg-surface-sunken disabled:opacity-50'

describe('filled', () => {
  it('drops the plain hover background and adds the colors', () => {
    const classes = filled(plain, 'border-transparent bg-accent text-accent-fg hover:opacity-90').split(' ')
    expect(classes).not.toContain('hover:bg-surface-sunken')
    expect(classes).toEqual([
      'inline-flex',
      'min-h-9',
      'items-center',
      'rounded-md',
      'border',
      'border-line',
      'px-3',
      'disabled:opacity-50',
      'border-transparent',
      'bg-accent',
      'text-accent-fg',
      'hover:opacity-90',
    ])
  })

  it('leaves classes that only start like the hover background', () => {
    expect(filled('hover:bg-surface-sunken/50 px-3', 'bg-accent')).toBe('hover:bg-surface-sunken/50 px-3 bg-accent')
  })
})

// Every UI source file except the tests, as text.
const sources = import.meta.glob<string>(['../**/*.svelte', '../**/*.ts', '!../**/*.test.ts'], {
  eager: true,
  query: '?raw',
  import: 'default',
})

describe('filled buttons in the UI', () => {
  it('reads the UI sources', () => {
    expect(Object.keys(sources)).toContain('./databases/DatabaseDialog.svelte')
  })

  it('never add a second hover background to a plain button', () => {
    const offenders = Object.entries(sources).flatMap(([path, text]) =>
      text
        .split('\n')
        .filter((line) => /\{(button|small)\}[^`"]*hover:bg-/.test(line))
        .map((line) => `${path}: ${line.trim()}`),
    )
    expect(offenders).toEqual([])
  })
})
