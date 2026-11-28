// One view of several logs: an instance's own log, with the project's
// PostgreSQL server log merged in by time when asked for.
//
// Views take rows in order and only ever drop them from the front, so
// rows are released in time order once no earlier one can still come: an
// entry waits `hold` ms past its time (the PostgreSQL log is polled, its
// entries arrive late). An entry still older than what was shown (a first
// read, a log read anew) rebuilds the whole list under new ids.
import type { LogFeed } from './lines'
import type { LogRow, RowOrigin } from './rows'
import { MAX_ROWS } from './stream.svelte'

/** How long an entry waits for earlier ones from the other log (ms). */
export const HOLD = 1500
/** Longest an entry waits when its time is ahead of the clock (ms). */
export const MAX_HOLD = 5000

export interface MergeOptions {
  hold?: number
  maxHold?: number
  maxRows?: number
  /** The clock (ms), for tests. */
  now?: () => number
}

interface Input {
  feed: LogFeed
  origin: RowOrigin | undefined
  /** Id of the last row taken from `feed`; 0 = none. */
  seen: number
  /** Time of the last entry taken (ms), for markers and lines without one. */
  last: number
}

interface Held {
  row: LogRow
  /** Sort time (ms). */
  key: number
  /** When it arrived (ms). */
  at: number
  /** Arrival order, for ties. */
  order: number
  owner: Input
}

/** Time of an entry (ms), or `fallback` when it has none. */
function timeOf(row: LogRow, fallback: number): number {
  if (row.kind !== 'entry') return fallback
  const stamp = row.record.timestamp ?? row.record.mark?.at
  if (!stamp) return fallback
  const ms = Date.parse(stamp)
  return Number.isNaN(ms) ? fallback : ms
}

export class MergedFeed implements LogFeed {
  version = $state(0)

  rows: LogRow[] = []
  dropped = 0
  /** Sort time of each row of `rows`. */
  private keys: number[] = []
  /** The log each row of `rows` came from. */
  private owners: Input[] = []
  private held: Held[] = []
  private nextId = 1
  private order = 0
  private timer: ReturnType<typeof setTimeout> | null = null
  private readonly primary: Input
  private secondary: Input | null = null
  private readonly hold: number
  private readonly maxHold: number
  private readonly maxRows: number
  private readonly now: () => number

  constructor(primary: LogFeed, options: MergeOptions = {}) {
    this.primary = { feed: primary, origin: undefined, seen: 0, last: -Infinity }
    this.hold = options.hold ?? HOLD
    this.maxHold = Math.max(options.maxHold ?? MAX_HOLD, this.hold)
    this.maxRows = Math.max(options.maxRows ?? MAX_ROWS, 10)
    this.now = options.now ?? Date.now
  }

  get firstId(): number {
    return this.dropped + 1
  }

  get running(): boolean | null {
    return this.primary.feed.running
  }

  /** Whether another log is merged in. */
  get merging(): boolean {
    return this.secondary !== null
  }

  /** Merges `feed` in (replacing one merged before), from what it has now. */
  attach(feed: LogFeed, origin: RowOrigin): void {
    if (this.secondary?.feed === feed) return
    if (this.secondary) this.remove(this.secondary)
    this.secondary = { feed, origin, seen: 0, last: -Infinity }
    this.pull()
  }

  /** Stops merging: the other log's rows leave the view. */
  detach(): void {
    const input = this.secondary
    if (!input) return
    this.secondary = null
    this.remove(input)
    this.pull()
  }

  /** Stops the release timer. */
  stop(): void {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
  }

  /** Takes what the logs added (and dropped) since the last call. */
  pull(): void {
    const inputs = this.secondary ? [this.primary, this.secondary] : [this.primary]
    let rebuild = false
    for (const input of inputs) {
      // Everything taken is gone: the log was read anew.
      if (input.seen > 0 && input.feed.firstId > input.seen) {
        this.remove(input, false)
        input.seen = 0
        input.last = -Infinity
        rebuild = true
      }
      this.take(input)
    }
    rebuild = this.release(rebuild) || rebuild
    if (rebuild) this.renumber()
    this.schedule()
  }

  /** Holds the rows `input` added since it was last looked at. */
  private take(input: Input): void {
    const { rows, firstId } = input.feed
    const at = this.now()
    for (let i = Math.max(input.seen + 1 - firstId, 0); i < rows.length; i += 1) {
      const row = rows[i]
      if (!row) continue
      input.seen = row.id
      const key = timeOf(row, input.last)
      if (row.kind === 'entry') input.last = key
      const copy: LogRow = row.kind === 'entry' && input.origin ? { ...row, origin: input.origin } : { ...row }
      this.order += 1
      this.held.push({ row: copy, key, at, order: this.order, owner: input })
    }
  }

  /** Whether rows wait for the other log (not while it has none to give). */
  private get waiting(): boolean {
    return this.secondary !== null && this.secondary.feed.running !== false
  }

  /**
   * Moves held rows that can't be overtaken any more to `rows`, in time
   * order. Returns whether one went before an already shown row.
   */
  private release(force: boolean): boolean {
    if (this.held.length === 0) return false
    const now = this.now()
    let ready: Held[]
    if (!this.waiting) {
      // Nothing to wait for: in arrival order.
      ready = this.held
      this.held = []
    } else {
      this.held.sort((a, b) => a.key - b.key || a.order - b.order)
      let count = 0
      while (count < this.held.length) {
        const item = this.held[count]
        if (!item) break
        if (item.key > now - this.hold && item.at > now - this.maxHold) break
        count += 1
      }
      ready = this.held.splice(0, count)
    }
    if (ready.length === 0) return false
    const lastKey = this.keys.at(-1) ?? -Infinity
    const late = this.secondary !== null && (ready[0]?.key ?? Infinity) < lastKey
    for (const item of ready) {
      this.rows.push(item.row)
      this.keys.push(item.key)
      this.owners.push(item.owner)
    }
    if (late || force) return true
    this.assign(this.rows.length - ready.length)
    this.trim()
    this.version += 1
    return false
  }

  /** Gives ids to `rows` from `start` on. */
  private assign(start: number): void {
    for (let i = start; i < this.rows.length; i += 1) {
      const row = this.rows[i]
      if (!row) continue
      row.id = this.nextId
      this.nextId += 1
    }
  }

  /** Sorts every row by time and gives all of them new ids. */
  private renumber(): void {
    const order = this.rows.map((_, index) => index)
    order.sort((a, b) => (this.keys[a] ?? 0) - (this.keys[b] ?? 0) || a - b)
    const rows: LogRow[] = []
    const keys: number[] = []
    const owners: Input[] = []
    for (const index of order) {
      const row = this.rows[index]
      const owner = this.owners[index]
      if (!row || !owner) continue
      // A new object: views keep the old one under its old id.
      rows.push({ ...row })
      keys.push(this.keys[index] ?? 0)
      owners.push(owner)
    }
    // Every old id leaves the view.
    this.dropped = this.nextId - 1
    this.rows = rows
    this.keys = keys
    this.owners = owners
    this.assign(0)
    this.trim()
    this.version += 1
  }

  /** Drops the rows of `input`, shown and held; rebuilds unless told not to. */
  private remove(input: Input, rebuild = true): void {
    this.held = this.held.filter((item) => item.owner !== input)
    const keep = this.owners.map((owner) => owner !== input)
    if (keep.every(Boolean)) return
    this.rows = this.rows.filter((_, i) => keep[i])
    this.keys = this.keys.filter((_, i) => keep[i])
    this.owners = this.owners.filter((_, i) => keep[i])
    if (rebuild) this.renumber()
  }

  private trim(): void {
    if (this.rows.length <= this.maxRows) return
    const drop = this.rows.length - this.maxRows + Math.floor(this.maxRows / 10)
    this.rows.splice(0, drop)
    this.keys.splice(0, drop)
    this.owners.splice(0, drop)
    this.dropped += drop
  }

  /** Comes back when the first held row can be released. */
  private schedule(): void {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    if (this.held.length === 0) return
    let due = Infinity
    for (const item of this.held) due = Math.min(due, item.key + this.hold, item.at + this.maxHold)
    const now = this.now()
    this.timer = setTimeout(
      () => {
        this.timer = null
        this.pull()
      },
      Math.max(due - now, 50),
    )
  }
}
