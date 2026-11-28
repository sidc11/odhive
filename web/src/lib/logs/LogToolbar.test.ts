import { fireEvent, render, screen } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { advancedStore } from '../../test-fixtures'
import { LEVEL_CHIPS, type LevelChip, type SourceChip } from './filter'
import LogToolbar from './LogToolbar.svelte'

function renderToolbar(props: { levels?: LevelChip[]; loggers?: string; regex?: boolean; open?: boolean } = {}) {
  const advanced = props.open ? advancedStore('logs') : advancedStore()
  const result = render(LogToolbar, {
    levels: new Set<LevelChip>(props.levels ?? LEVEL_CHIPS),
    sources: new Set<SourceChip>(['odoo', 'sql']),
    loggers: props.loggers ?? '',
    query: '',
    regex: props.regex ?? false,
    caseSensitive: false,
    error: null,
    matches: 0,
    current: 0,
    onnext: () => {},
    onprev: () => {},
    advanced,
  })
  return { ...result, advanced }
}

describe('LogToolbar', () => {
  it('shows search, Errors only and Filter; levels, sources and logger stay folded', () => {
    renderToolbar()
    expect(screen.getByRole('searchbox', { name: 'Search the log' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Errors only' })).toHaveAttribute('aria-pressed', 'false')
    const filter = screen.getByRole('button', { name: /^Filter/ })
    expect(filter).toHaveAttribute('aria-expanded', 'false')
    expect(screen.queryByRole('group', { name: 'Levels' })).not.toBeInTheDocument()
    expect(screen.queryByRole('group', { name: 'Sources' })).not.toBeInTheDocument()
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Regular expression' })).not.toBeInTheDocument()
    expect(screen.queryByTestId('log-filter-count')).not.toBeInTheDocument()
  })

  it('opens the Filter row and remembers it', async () => {
    const { advanced } = renderToolbar()
    await fireEvent.click(screen.getByRole('button', { name: /^Filter/ }))
    expect(screen.getByRole('button', { name: /^Filter/ })).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByTestId('log-filter-row')).toHaveAttribute('id', screen.getByRole('button', { name: /^Filter/ }).getAttribute('aria-controls'))
    expect(screen.getByRole('group', { name: 'Levels' })).toBeInTheDocument()
    expect(screen.getByRole('textbox')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Regular expression' })).toBeInTheDocument()
    expect(advanced.shown('logs')).toBe(true)
  })

  it('Errors only shows ERROR and CRITICAL, and a second press shows every level again', async () => {
    renderToolbar({ open: true })
    const errorsOnly = screen.getByRole('button', { name: 'Errors only' })
    await fireEvent.click(errorsOnly)
    expect(errorsOnly).toHaveAttribute('aria-pressed', 'true')
    const pressed = screen
      .getAllByRole('button', { pressed: true })
      .map((button) => button.textContent?.trim())
      .filter((text) => text !== 'Errors only' && text !== 'Odoo' && text !== 'SQL')
    expect(pressed).toEqual(['ERROR', 'CRIT'])
    await fireEvent.click(errorsOnly)
    expect(errorsOnly).toHaveAttribute('aria-pressed', 'false')
    for (const label of ['DEBUG', 'INFO', 'WARN', 'ERROR', 'CRIT'])
      expect(screen.getByRole('button', { name: label })).toHaveAttribute('aria-pressed', 'true')
  })

  it('counts the filters the closed row hides, and keeps an active regex toggle in view', () => {
    renderToolbar({ levels: ['warning', 'error', 'critical'], loggers: 'odoo.addons', regex: true })
    expect(screen.getByTestId('log-filter-count')).toHaveTextContent(/^,\s*3\s*on$/)
    expect(screen.getByRole('button', { name: /^Filter,\s*3\s*on/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Regular expression' })).toHaveAttribute('aria-pressed', 'true')
  })

  it('does not count Errors only as hidden: its button shows it', () => {
    renderToolbar({ levels: ['error', 'critical'] })
    expect(screen.getByRole('button', { name: 'Errors only' })).toHaveAttribute('aria-pressed', 'true')
    expect(screen.queryByTestId('log-filter-count')).not.toBeInTheDocument()
  })
})
