// The live `pg_stat_activity` of a project, polled from the API while it
// is shown and the page is visible.
import type { PostgresActivity, PostgresSession } from '../api'
import { failureOf, type Failure } from '../errors/friendly'

/** How often the activity is read (ms). */
export const ACTIVITY_INTERVAL = 2000

export type ActivityFetch = () => Promise<PostgresActivity>

export interface ActivityOptions {
  interval?: number
  /** Whether the page is hidden (no reads then). */
  hidden?: () => boolean
}

export class ActivityPoller {
  /** The last answer; `null` before the first. */
  activity = $state.raw<PostgresActivity | null>(null)
  /** Why the last read failed (network, server), if it did. */
  error = $state<Failure | null>(null)
  /** Paused by the user: the last answer stays as it is. */
  paused = $state(false)
  /** When the last answer came (ms since the epoch). */
  updatedAt = $state<number | null>(null)

  private timer: ReturnType<typeof setTimeout> | null = null
  private active = false
  private readonly fetch: ActivityFetch
  private readonly interval: number
  private readonly hidden: () => boolean

  constructor(fetch: ActivityFetch, options: ActivityOptions = {}) {
    this.fetch = fetch
    this.interval = options.interval ?? ACTIVITY_INTERVAL
    this.hidden = options.hidden ?? (() => typeof document !== 'undefined' && document.hidden)
  }

  start(): void {
    if (this.active) return
    this.active = true
    void this.poll()
  }

  stop(): void {
    this.active = false
    this.cancel()
  }

  pause(): void {
    this.paused = true
    this.cancel()
  }

  resume(): void {
    this.paused = false
    if (this.active) {
      this.cancel()
      void this.poll()
    }
  }

  /** One read, then the next one is scheduled. */
  async poll(): Promise<void> {
    if (!this.hidden() && !this.paused) {
      try {
        const activity = await this.fetch()
        // Paused or stopped while waiting: keep what is shown.
        if (this.active && !this.paused) {
          this.activity = activity
          this.updatedAt = Date.now()
          this.error = null
        }
      } catch (error) {
        if (this.active) this.error = failureOf(error)
      }
    }
    if (this.active && !this.paused) this.schedule()
  }

  private cancel(): void {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
  }

  private schedule(): void {
    this.cancel()
    this.timer = setTimeout(() => {
      this.timer = null
      void this.poll()
    }, this.interval)
  }
}

const RUNNING = new Set(['active', 'fastpath function call'])

/** `running`: a query runs; `transaction`: idle inside a transaction; `idle`: the rest. */
export type SessionKind = 'running' | 'transaction' | 'idle'

export function sessionKind(session: PostgresSession): SessionKind {
  const state = session.state ?? ''
  if (RUNNING.has(state)) return 'running'
  if (state.startsWith('idle in transaction')) return 'transaction'
  return 'idle'
}

/** How long the session has been in what it is doing. */
export function sessionAge(session: PostgresSession): number | null {
  switch (sessionKind(session)) {
    case 'running':
      return session.query_ms ?? null
    case 'transaction':
      return session.transaction_ms ?? null
    default:
      return session.state_ms ?? null
  }
}

export interface ActivityCounts {
  running: number
  transaction: number
  idle: number
  waiting: number
  long: number
}

export function countSessions(sessions: readonly PostgresSession[]): ActivityCounts {
  const counts: ActivityCounts = { running: 0, transaction: 0, idle: 0, waiting: 0, long: 0 }
  for (const s of sessions) {
    counts[sessionKind(s)] += 1
    if (s.waiting_on_lock) counts.waiting += 1
    if (s.long) counts.long += 1
  }
  return counts
}

/** The sessions shown: idle ones only when asked for; a session others wait on always. */
export function visibleSessions(sessions: readonly PostgresSession[], showIdle: boolean): PostgresSession[] {
  if (showIdle) return [...sessions]
  const blocking = sessions.flatMap((s) => s.blocked_by)
  return sessions.filter((s) => sessionKind(s) !== 'idle' || blocking.includes(s.pid))
}
