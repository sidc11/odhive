import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { PostgresActivity } from '../api'
import { activity, session } from './activity-fixtures'
import { ActivityPoller, countSessions, sessionAge, sessionKind, visibleSessions } from './activity.svelte'

describe('session helpers', () => {
  it('sorts sessions into running, in transaction and idle', () => {
    expect(sessionKind(session({ state: 'active' }))).toBe('running')
    expect(sessionKind(session({ state: 'idle in transaction (aborted)' }))).toBe('transaction')
    expect(sessionKind(session({ state: null }))).toBe('idle')
    expect(sessionAge(session({ state: 'active', query_ms: 7 }))).toBe(7)
    expect(sessionAge(session({ state: 'idle in transaction', transaction_ms: 9 }))).toBe(9)
    expect(sessionAge(session({ state: 'idle', state_ms: 3 }))).toBe(3)
  })

  it('counts and hides idle connections unless they block someone', () => {
    const all = [
      session({ pid: 1, state: 'active', long: true }),
      session({ pid: 2, state: 'active', waiting_on_lock: true, blocked_by: [3] }),
      session({ pid: 3, state: 'idle' }),
      session({ pid: 4, state: 'idle' }),
      session({ pid: 5, state: 'idle in transaction' }),
    ]
    expect(countSessions(all)).toEqual({ running: 2, transaction: 1, idle: 2, waiting: 1, long: 1 })
    expect(visibleSessions(all, false).map((s) => s.pid)).toEqual([1, 2, 3, 5])
    expect(visibleSessions(all, true).map((s) => s.pid)).toEqual([1, 2, 3, 4, 5])
  })
})

describe('ActivityPoller', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('reads every interval while visible, not while hidden or paused', async () => {
    let hidden = false
    const fetch = vi.fn(() => Promise.resolve(activity([session()])))
    const poller = new ActivityPoller(fetch, { interval: 2000, hidden: () => hidden })
    poller.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(fetch).toHaveBeenCalledTimes(1)
    expect(poller.activity?.sessions).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(2000)
    expect(fetch).toHaveBeenCalledTimes(2)

    hidden = true
    await vi.advanceTimersByTimeAsync(4000)
    expect(fetch).toHaveBeenCalledTimes(2)
    hidden = false
    await vi.advanceTimersByTimeAsync(2000)
    expect(fetch).toHaveBeenCalledTimes(3)

    poller.pause()
    await vi.advanceTimersByTimeAsync(10_000)
    expect(fetch).toHaveBeenCalledTimes(3)
    poller.resume()
    await vi.advanceTimersByTimeAsync(0)
    expect(fetch).toHaveBeenCalledTimes(4)

    poller.stop()
    await vi.advanceTimersByTimeAsync(10_000)
    expect(fetch).toHaveBeenCalledTimes(4)
  })

  it('keeps the last answer and reports a failed read', async () => {
    const fetch = vi
      .fn<() => Promise<PostgresActivity>>()
      .mockResolvedValueOnce(activity([session()]))
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue(activity([]))
    const poller = new ActivityPoller(fetch, { interval: 100, hidden: () => false })
    poller.start()
    await vi.advanceTimersByTimeAsync(0)
    await vi.advanceTimersByTimeAsync(100)
    expect(poller.error).toEqual(new Error('offline'))
    expect(poller.activity?.sessions).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(100)
    expect(poller.error).toBeNull()
    expect(poller.activity?.sessions).toHaveLength(0)
    poller.stop()
  })

  it('drops an answer that arrives after pausing', async () => {
    let answer: (a: PostgresActivity) => void = () => {}
    const fetch = vi.fn(() => new Promise<PostgresActivity>((resolve) => (answer = resolve)))
    const poller = new ActivityPoller(fetch, { hidden: () => false })
    poller.start()
    poller.pause()
    answer(activity([session()]))
    await vi.advanceTimersByTimeAsync(0)
    expect(poller.activity).toBeNull()
    poller.stop()
  })
})
