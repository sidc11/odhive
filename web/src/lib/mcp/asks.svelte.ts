// Questions AI tools ask the developer through `odhive mcp` when they can't
// show a form themselves (`GET /mcp/confirmations`). Polled app-wide while
// the tab is visible; the oldest waiting one is shown as a prompt. Nothing
// runs from here: an answer only lets `odhive mcp` make (or refuse) the
// tool's own API call.
import type { McpAsk } from '../api'
import { ApiRequestError, type ApiClient } from '../api/client'
import type { ToastStore } from '../toasts.svelte'

/** Between two reads of the waiting questions (each waits 120 s at most). */
export const ASKS_POLL_MS = 2000
/** Countdown tick. */
export const ASKS_TICK_MS = 1000

const ID = /^[0-9a-f]{32}$/

/** A question as the prompt shows it. */
export interface WaitingAsk {
  ask: McpAsk
  /** Wall clock (ms) when it expires, from `expires_in_secs` at reading. */
  deadline: number
}

/** Only well-formed waiting questions (the list comes from the service). */
function waitingOnly(list: unknown): McpAsk[] {
  if (!Array.isArray(list)) return []
  return list.filter(
    (item): item is McpAsk =>
      typeof item === 'object' &&
      item !== null &&
      (item as McpAsk).state === 'waiting' &&
      typeof (item as McpAsk).id === 'string' &&
      ID.test((item as McpAsk).id) &&
      typeof (item as McpAsk).client === 'string' &&
      typeof (item as McpAsk).title === 'string' &&
      Array.isArray((item as McpAsk).details),
  )
}

export class AsksStore {
  /** Waiting questions, oldest first. */
  waiting = $state<WaitingAsk[]>([])
  /** Wall clock in milliseconds, ticking while a question waits. */
  now = $state(Date.now())
  /** An answer is being sent. */
  busy = $state(false)
  private poller: ReturnType<typeof setInterval> | null = null
  private clock: ReturnType<typeof setInterval> | null = null
  private inFlight = false
  /** Answered here: hidden until the service stops listing them. */
  // Ids only, nothing renders them.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  private readonly answered = new Set<string>()
  /** Deadline of each listed question, from its first reading. */
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  private readonly deadlines = new Map<string, number>()
  private readonly api: ApiClient
  private readonly toasts: Pick<ToastStore, 'push'>

  constructor(api: ApiClient, toasts: Pick<ToastStore, 'push'>) {
    this.api = api
    this.toasts = toasts
  }

  /** The question the prompt shows (the oldest). */
  get current(): WaitingAsk | undefined {
    return this.waiting[0]
  }

  /** Whole seconds left on `ask`. */
  secondsLeft(ask: WaitingAsk): number {
    return Math.max(0, Math.ceil((ask.deadline - this.now) / 1000))
  }

  /** Starts polling; returns the function that stops it. */
  start(): () => void {
    if (this.poller !== null) return () => {}
    const onvisible = (): void => {
      if (document.visibilityState === 'visible') void this.refresh()
    }
    document.addEventListener('visibilitychange', onvisible)
    void this.refresh()
    this.poller = setInterval(() => void this.refresh(), ASKS_POLL_MS)
    this.clock = setInterval(() => {
      if (this.waiting.length === 0) return
      this.now = Date.now()
      // Past its time the service says no anyway.
      this.waiting = this.waiting.filter((w) => w.deadline > this.now)
    }, ASKS_TICK_MS)
    return () => {
      document.removeEventListener('visibilitychange', onvisible)
      if (this.poller !== null) clearInterval(this.poller)
      if (this.clock !== null) clearInterval(this.clock)
      this.poller = null
      this.clock = null
    }
  }

  /** Reads the waiting questions now, unless the tab is hidden. */
  async refresh(): Promise<void> {
    if (this.inFlight || document.visibilityState === 'hidden') return
    this.inFlight = true
    try {
      const list = waitingOnly(await this.api.listMcpAsks())
      const now = Date.now()
      // A lookup, not state.
      // eslint-disable-next-line svelte/prefer-svelte-reactivity
      const ids = new Set(list.map((ask) => ask.id))
      for (const id of [...this.answered]) if (!ids.has(id)) this.answered.delete(id)
      for (const id of [...this.deadlines.keys()]) if (!ids.has(id)) this.deadlines.delete(id)
      this.now = now
      this.waiting = list
        .filter((ask) => !this.answered.has(ask.id))
        .map((ask) => {
          // Kept from the first reading, so the countdown doesn't jump.
          const deadline = this.deadlines.get(ask.id) ?? now + ask.expires_in_secs * 1000
          this.deadlines.set(ask.id, deadline)
          return { ask, deadline }
        })
        // Past its time the service says no anyway.
        .filter((w) => w.deadline > now)
    } catch {
      // Keep what is shown; the top bar says when OdHive is unreachable.
    } finally {
      this.inFlight = false
    }
  }

  /** Answers question `id`: `true` allows the call once, `false` refuses it. */
  async answer(id: string, allow: boolean): Promise<void> {
    if (this.busy) return
    this.busy = true
    this.answered.add(id)
    this.waiting = this.waiting.filter((w) => w.ask.id !== id)
    try {
      await this.api.answerMcpAsk(id, allow)
    } catch (error) {
      if (error instanceof ApiRequestError && (error.status === 404 || error.status === 409)) {
        this.toasts.push({
          kind: 'info',
          title: 'That question is no longer waiting',
          body: 'It was answered elsewhere, withdrawn by the AI tool or ran out of time. Nothing ran from here.',
        })
      } else {
        this.answered.delete(id)
        this.toasts.push({
          kind: 'error',
          title: 'Could not send the answer',
          details: error instanceof Error ? error.message : String(error),
        })
        void this.refresh()
      }
    } finally {
      this.busy = false
    }
  }
}
