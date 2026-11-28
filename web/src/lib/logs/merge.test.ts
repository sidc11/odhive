import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LogLines, type LogFeed } from './lines'
import { MergedFeed } from './merge.svelte'
import type { LogRow } from './rows'
import { record } from './test-fixtures'

/** A log feed the test fills by hand. */
class FakeFeed implements LogFeed {
  rows: LogRow[] = []
  dropped = 0
  version = 0
  running: boolean | null = true
  private nextId = 1

  get firstId(): number {
    return this.dropped + 1
  }

  /** Adds entries `[message, ms after T0]`. */
  add(...entries: [string, number | null][]): void {
    for (const [message, at] of entries) {
      const timestamp = at === null ? null : new Date(T0 + at).toISOString()
      this.rows.push({ id: this.nextId, kind: 'entry', record: record(this.nextId, message, { timestamp }), lines: 1 })
      this.nextId += 1
    }
    this.version += 1
  }

  gap(skipped: number): void {
    this.rows.push({ id: this.nextId, kind: 'gap', skipped, lines: 1 })
    this.nextId += 1
    this.version += 1
  }

  /** Drops the first `count` rows (as a full stream does). */
  dropFront(count: number): void {
    this.rows.splice(0, count)
    this.dropped += count
    this.version += 1
  }

  /** Forgets every row (a log read anew). */
  clear(): void {
    this.dropped += this.rows.length
    this.rows = []
    this.version += 1
  }
}

const T0 = Date.UTC(2026, 10, 28, 9, 0, 0)

const shown = (rows: LogRow[]): string[] =>
  rows.map((row) =>
    row.kind === 'entry' ? `${row.origin === 'postgres' ? 'pg:' : ''}${row.record.message}` : row.kind,
  )

describe('MergedFeed', () => {
  let clock = T0
  beforeEach(() => {
    vi.useFakeTimers()
    clock = T0
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  const setup = (maxRows?: number) => {
    const odoo = new FakeFeed()
    const pg = new FakeFeed()
    const feed = new MergedFeed(odoo, { hold: 1500, maxHold: 5000, maxRows, now: () => clock })
    return { odoo, pg, feed }
  }

  /** Moves the clock and the timers on. */
  const advance = async (ms: number) => {
    clock += ms
    await vi.advanceTimersByTimeAsync(ms)
  }

  it('passes its own log through at once, in order, with consecutive ids', () => {
    const { odoo, feed } = setup()
    odoo.add(['b', 10], ['a', 5], ['c', null])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['b', 'a', 'c'])
    expect(feed.rows.map((row) => row.id)).toEqual([1, 2, 3])
    expect(feed.firstId).toBe(1)
    odoo.add(['d', 20])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['b', 'a', 'c', 'd'])
    expect(feed.rows.map((row) => row.id)).toEqual([1, 2, 3, 4])
  })

  it('follows the running state of its own log', () => {
    const { odoo, feed } = setup()
    odoo.running = false
    expect(feed.running).toBe(false)
  })

  it('merges the PostgreSQL log in by time, rebuilding when its history arrives', () => {
    const { odoo, pg, feed } = setup()
    clock = T0 + 10_000
    odoo.add(['odoo 1', 1000], ['odoo 2', 3000])
    feed.pull()
    const before = feed.version
    feed.attach(pg, 'postgres')
    pg.add(['pg 1', 500], ['pg 2', 2000], ['pg 3', 4000])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['pg:pg 1', 'odoo 1', 'pg:pg 2', 'odoo 2', 'pg:pg 3'])
    expect(feed.version).toBeGreaterThan(before)
    // Every old id went: a view drops them all and takes the new list.
    expect(feed.firstId).toBe(3)
    expect(feed.rows.map((row) => row.id)).toEqual([3, 4, 5, 6, 7])
  })

  it('holds new entries until the slower log can no longer come before them', async () => {
    const { odoo, pg, feed } = setup()
    feed.attach(pg, 'postgres')
    odoo.add(['odoo now', 0])
    feed.pull()
    expect(shown(feed.rows)).toEqual([])
    // The PostgreSQL line written just before arrives with the next poll.
    await advance(900)
    pg.add(['pg earlier', -200])
    feed.pull()
    expect(shown(feed.rows)).toEqual([])
    await advance(700)
    expect(shown(feed.rows)).toEqual(['pg:pg earlier', 'odoo now'])
    expect(feed.rows.map((row) => row.id)).toEqual([1, 2])
  })

  it('does not wait while the PostgreSQL log has nothing to give', () => {
    const { odoo, pg, feed } = setup()
    pg.running = false
    feed.attach(pg, 'postgres')
    odoo.add(['odoo', 0])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['odoo'])
  })

  it('releases entries stamped ahead of the clock after the longest hold', async () => {
    const { odoo, pg, feed } = setup()
    feed.attach(pg, 'postgres')
    odoo.add(['future', 60_000])
    feed.pull()
    await advance(4900)
    expect(shown(feed.rows)).toEqual([])
    await advance(200)
    expect(shown(feed.rows)).toEqual(['future'])
  })

  it('keeps markers and lines without a time after the entry before them', () => {
    const { odoo, pg, feed } = setup()
    clock = T0 + 10_000
    feed.attach(pg, 'postgres')
    pg.add(['pg 1', 1000])
    pg.gap(7)
    pg.add(['pg 2', 3000])
    odoo.add(['odoo 1', 2000], ['odoo cont', null])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['pg:pg 1', 'gap', 'odoo 1', 'odoo cont', 'pg:pg 2'])
  })

  it('takes the PostgreSQL rows out again when it stops merging', () => {
    const { odoo, pg, feed } = setup()
    clock = T0 + 10_000
    feed.attach(pg, 'postgres')
    odoo.add(['odoo 1', 1000])
    pg.add(['pg 1', 500])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['pg:pg 1', 'odoo 1'])
    feed.detach()
    expect(shown(feed.rows)).toEqual(['odoo 1'])
    expect(feed.merging).toBe(false)
    // Its own log goes on without waiting.
    odoo.add(['odoo 2', 9000])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['odoo 1', 'odoo 2'])
  })

  it('replaces the PostgreSQL rows when that log is read anew', () => {
    const { odoo, pg, feed } = setup()
    clock = T0 + 10_000
    feed.attach(pg, 'postgres')
    odoo.add(['odoo 1', 2000])
    pg.add(['old 1', 1000], ['old 2', 3000])
    feed.pull()
    pg.clear()
    pg.add(['new 1', 2500])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['odoo 1', 'pg:new 1'])
  })

  it('keeps PostgreSQL rows when its own stream only dropped old ones', () => {
    const { odoo, pg, feed } = setup()
    clock = T0 + 10_000
    feed.attach(pg, 'postgres')
    pg.add(['pg 1', 1000], ['pg 2', 2000])
    odoo.add(['odoo 1', 1500])
    feed.pull()
    pg.dropFront(1)
    pg.add(['pg 3', 3000])
    feed.pull()
    expect(shown(feed.rows)).toEqual(['pg:pg 1', 'odoo 1', 'pg:pg 2', 'pg:pg 3'])
  })

  it('drops its oldest rows past its size', () => {
    const { odoo, feed } = setup(10)
    for (let i = 0; i < 11; i += 1) odoo.add([`e${i}`, i])
    feed.pull()
    // Past 10: down to 9 (90%), oldest first.
    expect(shown(feed.rows)).toEqual(['e2', 'e3', 'e4', 'e5', 'e6', 'e7', 'e8', 'e9', 'e10'])
    expect(feed.firstId).toBe(feed.rows[0]?.id)
    odoo.add(['e11', 11])
    feed.pull()
    expect(shown(feed.rows).at(-1)).toBe('e11')
  })

  it('is read by a view like any log, across a rebuild', () => {
    const { odoo, pg, feed } = setup()
    clock = T0 + 10_000
    const lines = new LogLines(feed)
    odoo.add(['odoo 1', 1000], ['odoo 2', 3000])
    feed.pull()
    lines.sync()
    expect(shown(lines.items)).toEqual(['odoo 1', 'odoo 2'])
    feed.attach(pg, 'postgres')
    pg.add(['pg 1', 2000])
    feed.pull()
    const result = lines.sync()
    expect(shown(lines.items)).toEqual(['odoo 1', 'pg:pg 1', 'odoo 2'])
    expect(result.added).toBe(3)
  })

  it('stops its release timer', async () => {
    const { odoo, pg, feed } = setup()
    feed.attach(pg, 'postgres')
    odoo.add(['odoo', 0])
    feed.pull()
    feed.stop()
    await advance(6000)
    expect(shown(feed.rows)).toEqual([])
  })
})
