import { afterEach, describe, expect, it, vi } from 'vitest'
import { buildExport, download, exportName, filterLines, localTime, type ExportFilter, type ExportInput } from './export'
import { LEVEL_CHIPS, type LevelChip } from './filter'
import type { LogRow } from './rows'
import { marked, record, type MarkFields } from './test-fixtures'

/** The row as merged in from the PostgreSQL log. */
const fromPostgres = (row: LogRow): LogRow => (row.kind === 'entry' ? { ...row, origin: 'postgres' } : row)

const entry = (id: number, message = `entry ${id}`, extra = {}): LogRow => ({
  id,
  kind: 'entry',
  record: record(id, message, extra),
  lines: message.split('\n').length,
})

const ALL = new Set<LevelChip>(LEVEL_CHIPS)
const NO_FILTER: ExportFilter = {
  levels: ALL,
  loggers: '',
  search: '',
  regex: false,
  caseSensitive: false,
  onlyMatching: false,
}
// Local 2026-11-25 14:03:09.
const NOW = new Date(2026, 10, 25, 14, 3, 9, 5)

function input(rows: LogRow[], filter: Partial<ExportFilter> = {}): ExportInput {
  return { project: 'shop', instance: 'main', rows, filter: { ...NO_FILTER, ...filter }, now: NOW }
}

const ROWS: LogRow[] = [
  entry(1, 'Modules loaded.', { db: 'shop', pid: 77 }),
  { id: 2, kind: 'gap', skipped: 1200, lines: 1 },
  entry(3, 'boom\nTraceback (most recent call last):\n  x', { level: 'error' }),
  { id: 4, kind: 'reset', lines: 1 },
  entry(5, 'ImportError: no odoo', { timestamp: null, level: null, logger: null, pid: null }),
]

describe('exportName', () => {
  it('names the file after the instance and local time', () => {
    expect(exportName('shop', 'main', NOW, 'log')).toBe('shop-main-20261125-140309.log')
  })

  it('keeps path separators and dot files out of the name', () => {
    expect(exportName('../etc', 'a b/c', NOW, 'json')).toBe('_etc-a_b_c-20261125-140309.json')
    expect(exportName('', '...', NOW, 'txt')).toBe('log-log-20261125-140309.txt')
  })
})

describe('localTime', () => {
  it('formats a local date and time, empty for none', () => {
    expect(localTime(new Date(2026, 0, 2, 3, 4, 5, 6).toISOString())).toBe('2026-01-02 03:04:05.006')
    expect(localTime(null)).toBe('')
    expect(localTime('nope')).toBe('')
  })
})

describe('filterLines', () => {
  it('is empty when everything is shown', () => {
    expect(filterLines(NO_FILTER)).toEqual([])
  })

  it('describes levels, loggers and the search', () => {
    expect(
      filterLines({
        levels: new Set<LevelChip>(['warning', 'error']),
        sources: new Set(['sql']),
        loggers: ' odoo.addons -werkzeug ',
        search: 'sale\\.order',
        regex: true,
        caseSensitive: true,
        onlyMatching: true,
      }),
    ).toEqual([
      'Levels: WARN ERROR',
      'Sources: SQL',
      'Loggers: odoo.addons -werkzeug',
      'Search (regex, match case, matching entries only): sale\\.order',
    ])
    expect(filterLines({ ...NO_FILTER, sources: new Set(['odoo', 'sql']) })).toEqual([])
    expect(filterLines({ ...NO_FILTER, sources: new Set(['odoo', 'postgres']) })).toEqual(['Sources: Odoo PostgreSQL'])
    expect(filterLines({ ...NO_FILTER, levels: new Set(), search: 'x' })).toEqual([
      'Levels: none',
      'Search (text): x',
    ])
  })
})

describe('buildExport', () => {
  it('writes .log as the Odoo log lines, markers left out', () => {
    const file = buildExport(input(ROWS), 'log')
    expect(file).toEqual({
      name: 'shop-main-20261125-140309.log',
      type: 'text/plain;charset=utf-8',
      entries: 3,
      text:
        '2026-11-24 09:00:00,000 77 INFO shop odoo.modules.loading: Modules loaded.\n' +
        '2026-11-24 09:00:00,000 4242 ERROR ? odoo.modules.loading: boom\nTraceback (most recent call last):\n  x\n' +
        'ImportError: no odoo\n',
    })
  })

  it('writes .txt with a header, local times and the markers', () => {
    const file = buildExport(input(ROWS, { loggers: 'loading' }), 'txt')
    const time = localTime('2026-11-24T09:00:00.000Z')
    expect(file.text.split('\n')).toEqual([
      'OdHive log export: shop/main',
      'Exported: 2026-11-25 14:03:09.005 (times are local)',
      'Entries: 3',
      'Loggers: loading',
      '',
      `${time} INFO   shop odoo.modules.loading: Modules loaded.`,
      '⋯ 1,200 entries dropped from memory (still in the log file)',
      `${time} ERROR  odoo.modules.loading: boom`,
      'Traceback (most recent call last):',
      '  x',
      '── Log started over ──',
      'ImportError: no odoo',
      '',
    ])
  })

  it('writes .json with the records and the filter', () => {
    const file = buildExport(input(ROWS, { levels: new Set(['error']), search: 'boom', onlyMatching: true }), 'json')
    expect(file.type).toBe('application/json;charset=utf-8')
    const parsed = JSON.parse(file.text) as Record<string, unknown>
    expect(parsed).toEqual({
      project: 'shop',
      instance: 'main',
      exported_at: NOW.toISOString(),
      filter: {
        levels: ['error'],
        sources: ['odoo', 'sql'],
        loggers: '',
        search: 'boom',
        regex: false,
        case_sensitive: false,
        only_matching: true,
      },
      entries: ROWS.flatMap((row) => (row.kind === 'entry' ? [{ ...row.record, source: 'odoo' }] : [])),
    })
  })

  it('names the source of every .json entry and lists a merged PostgreSQL log', () => {
    const rows: LogRow[] = [
      entry(1),
      entry(2, 'SELECT 1', { level: 'debug', logger: 'odoo.sql_db' }),
      fromPostgres(entry(3, 'checkpoint starting: time', { logger: 'postgresql' })),
    ]
    const sources = new Set(['odoo', 'sql', 'postgres'] as const)
    const json = JSON.parse(buildExport(input(rows, { sources }), 'json').text) as {
      filter: { sources: string[] }
      entries: { source: string }[]
    }
    expect(json.entries.map((e) => e.source)).toEqual(['odoo', 'sql', 'postgres'])
    expect(json.filter.sources).toEqual(['odoo', 'sql', 'postgres'])
    expect(buildExport(input(rows, { sources }), 'txt').text).toContain('Sources: Odoo SQL PostgreSQL\n')
    expect(buildExport(input(rows), 'txt').text).not.toContain('Sources:')
  })

  it("writes OdHive's events as file lines (.log), as shown (.txt) and with their mark (.json)", () => {
    const text = 'odhive: sale_x/models/order.py changed; restarting'
    const mark: MarkFields = { kind: 'reload', files: ['sale_x/models/order.py'], file_count: 1, update: [] }
    const rows: LogRow[] = [{ id: 1, kind: 'entry', record: marked(1, mark, text), lines: 1 }]
    expect(buildExport(input(rows), 'log').text).toBe(`${text}\n`)
    const shown = buildExport(input(rows), 'txt').text.split('\n').at(-2)
    expect(shown).toBe(`${localTime('2026-11-24T09:00:01.500Z')} RELOAD ↻ restarted: sale_x/models/order.py changed`)
    const json = JSON.parse(buildExport(input(rows), 'json').text) as { entries: { mark: unknown }[] }
    expect(json.entries[0]?.mark).toEqual({ at: '2026-11-24T09:00:01.500Z', ...mark })
  })

  it('keeps markup and control text as data', () => {
    const xss = '<script>alert(1)</script>"\u0007'
    const rows = [entry(1, xss)]
    expect(buildExport(input(rows), 'log').text).toContain(xss)
    const parsed = JSON.parse(buildExport(input(rows), 'json').text) as { entries: { message: string }[] }
    expect(parsed.entries[0]?.message).toBe(xss)
  })

  it('writes an empty .log for no entries', () => {
    expect(buildExport(input([]), 'log')).toMatchObject({ text: '', entries: 0 })
  })
})

describe('download', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    vi.useRealTimers()
  })

  it('clicks a temporary download link and revokes its URL later', () => {
    vi.useFakeTimers()
    const create = vi.fn<(blob: Blob) => string>(() => 'blob:odhive/1')
    const revoke = vi.fn()
    Object.assign(URL, { createObjectURL: create, revokeObjectURL: revoke })
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => undefined)

    download({ name: 'shop-main.log', type: 'text/plain', text: 'x\n' })

    expect(create).toHaveBeenCalledOnce()
    expect(create.mock.calls[0]?.[0].type).toBe('text/plain')
    expect(click).toHaveBeenCalledOnce()
    const link = click.mock.contexts[0] as HTMLAnchorElement | undefined
    expect(link?.download).toBe('shop-main.log')
    expect(link?.getAttribute('href')).toBe('blob:odhive/1')
    expect(link?.isConnected).toBe(false)
    expect(revoke).not.toHaveBeenCalled()
    vi.advanceTimersByTime(60_000)
    expect(revoke).toHaveBeenCalledWith('blob:odhive/1')
  })
})
