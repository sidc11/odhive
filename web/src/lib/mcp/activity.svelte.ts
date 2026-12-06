// The AI activity page's data: every call AI tools made through
// `odhive mcp` (`GET /mcp/activity`, arguments already masked by the
// service) and whether AI access is on (`GET /mcp/access`). Read while the
// page is open and the tab visible. **Disconnect all** turns AI access off
// at once and denies every waiting question.
import type { McpAccess, McpActivity, McpSetup } from '../api'
import type { ApiClient } from '../api/client'
import type { ToastStore } from '../toasts.svelte'

/** Between two reads of the activity while the page is open. */
export const ACTIVITY_POLL_MS = 3000
/** Entries read (the service keeps the newest 500). */
export const ACTIVITY_LIMIT = 500

/** How each outcome is told, and whether it is a problem. */
export const OUTCOMES: Record<McpActivity['outcome'], { label: string; tone: 'ok' | 'warn' | 'bad' }> = {
  done: { label: 'Done', tone: 'ok' },
  failed: { label: 'Failed', tone: 'bad' },
  invalid: { label: 'Refused: bad arguments', tone: 'warn' },
  denied: { label: 'Not allowed', tone: 'warn' },
  declined: { label: 'You said no', tone: 'warn' },
  no_answer: { label: 'No answer in time', tone: 'warn' },
  cancelled: { label: 'Cancelled by the AI tool', tone: 'warn' },
  not_asked: { label: 'Could not ask you', tone: 'bad' },
}

export const KINDS: Record<McpActivity['kind'], string> = {
  tool: 'Tool',
  resource: 'Resource',
  prompt: 'Prompt',
}

/** What the levels let an AI tool do. */
export const LEVELS: Record<NonNullable<McpAccess['level']>, string> = {
  read: 'read status, logs, tests, modules and mail',
  run: 'also start, stop, update modules, run tests and take snapshots',
  change: 'also restore, duplicate, make safe and switch features',
  delete: 'also delete databases and snapshots',
}

function isEntry(item: unknown): item is McpActivity {
  if (typeof item !== 'object' || item === null) return false
  const e = item as McpActivity
  return (
    typeof e.seq === 'number' &&
    typeof e.at === 'number' &&
    typeof e.client === 'string' &&
    typeof e.name === 'string' &&
    e.kind in KINDS &&
    e.outcome in OUTCOMES &&
    Array.isArray(e.arguments)
  )
}

function isSetup(item: unknown): item is McpSetup {
  if (typeof item !== 'object' || item === null) return false
  const s = item as McpSetup
  return (
    typeof s.client === 'string' &&
    typeof s.title === 'string' &&
    typeof s.file === 'string' &&
    typeof s.snippet === 'string' &&
    (s.command === null || s.command === undefined || typeof s.command === 'string') &&
    Array.isArray(s.steps) &&
    s.steps.every((step) => typeof step === 'string')
  )
}

export class ActivityStore {
  /** Calls, newest first. */
  entries = $state<McpActivity[]>([])
  /** `[mcp]`; `null` until read. */
  access = $state<McpAccess | null>(null)
  /** Read at least once. */
  loaded = $state(false)
  /** Last read failed: why. */
  error = $state<string | null>(null)
  /** Disconnect, connect or clear is being sent. */
  busy = $state(false)
  /** How to connect each AI tool; read once, empty until then or when it can't be read. */
  setups = $state<McpSetup[]>([])
  private poller: ReturnType<typeof setInterval> | null = null
  private inFlight = false
  private readonly api: ApiClient
  private readonly toasts: Pick<ToastStore, 'push'>

  constructor(api: ApiClient, toasts: Pick<ToastStore, 'push'>) {
    this.api = api
    this.toasts = toasts
  }

  /** AI access is on (the default when `[mcp]` doesn't say). */
  get enabled(): boolean {
    return this.access?.enabled ?? true
  }

  /** Starts reading; returns the function that stops it. */
  start(): () => void {
    if (this.poller !== null) return () => {}
    const onvisible = (): void => {
      if (document.visibilityState === 'visible') void this.refresh()
    }
    document.addEventListener('visibilitychange', onvisible)
    void this.refresh()
    if (this.setups.length === 0) void this.loadSetups()
    this.poller = setInterval(() => void this.refresh(), ACTIVITY_POLL_MS)
    return () => {
      document.removeEventListener('visibilitychange', onvisible)
      if (this.poller !== null) clearInterval(this.poller)
      this.poller = null
    }
  }

  /** Reads the activity and the access now, unless the tab is hidden. */
  async refresh(): Promise<void> {
    if (this.inFlight || document.visibilityState === 'hidden') return
    this.inFlight = true
    try {
      const [list, access] = await Promise.all([
        this.api.mcpActivity({ limit: ACTIVITY_LIMIT }),
        this.api.mcpAccess(),
      ])
      this.entries = Array.isArray(list) ? list.filter(isEntry) : []
      this.access = access
      this.error = null
    } catch (error) {
      this.error = error instanceof Error ? error.message : String(error)
    } finally {
      this.inFlight = false
      this.loaded = true
    }
  }

  /** Reads how to connect each AI tool (it doesn't change while OdHive runs). */
  async loadSetups(): Promise<void> {
    try {
      const list = await this.api.mcpSetups()
      this.setups = Array.isArray(list) ? list.filter(isSetup) : []
    } catch {
      // The page still works; the setup card says where else to look.
      this.setups = []
    }
  }

  /** Disconnect all: AI access off at once, waiting questions denied. */
  async disconnect(): Promise<void> {
    await this.send(
      async () => {
        this.access = await this.api.disconnectMcp()
      },
      { title: 'AI access is off', body: 'Every AI tool call is refused until you turn it back on.' },
      'Could not disconnect AI tools',
    )
  }

  /** Turns AI access back on, with the level it had. */
  async connect(): Promise<void> {
    await this.send(
      async () => {
        this.access = await this.api.connectMcp()
      },
      { title: 'AI access is on' },
      'Could not turn AI access on',
    )
  }

  /** Forgets the recorded activity. */
  async clear(): Promise<void> {
    await this.send(
      async () => {
        await this.api.clearMcpActivity()
        this.entries = []
      },
      null,
      'Could not clear the AI activity',
    )
  }

  private async send(
    run: () => Promise<void>,
    done: { title: string; body?: string } | null,
    failed: string,
  ): Promise<void> {
    if (this.busy) return
    this.busy = true
    try {
      await run()
      if (done) this.toasts.push({ kind: 'success', ...done })
    } catch (error) {
      this.toasts.push({ kind: 'error', title: failed, details: error instanceof Error ? error.message : String(error) })
    } finally {
      this.busy = false
    }
  }
}
