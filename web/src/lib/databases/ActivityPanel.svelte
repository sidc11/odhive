<script lang="ts" module>
  import type { ApiClient } from '../api/client'

  export type ActivityApi = Pick<ApiClient, 'postgresActivity'>
</script>

<script lang="ts">
  import { untrack } from 'svelte'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { formatDuration } from '../format'
  import { ActivityPoller, countSessions, sessionAge, sessionKind, visibleSessions, type SessionKind } from './activity.svelte'

  let {
    project,
    api,
    interval,
  }: {
    project: string
    api: ActivityApi
    /** Poll interval (ms), for tests. */
    interval?: number
  } = $props()

  // The parent keys this component by project, so the props never change.
  const poller = untrack(() => new ActivityPoller(() => api.postgresActivity(project), { interval }))

  $effect(() => {
    poller.start()
    return () => poller.stop()
  })

  let showIdle = $state(false)

  const activity = $derived(poller.activity)
  const sessions = $derived(activity?.sessions ?? [])
  const counts = $derived(countSessions(sessions))
  const shown = $derived(visibleSessions(sessions, showIdle))
  const longAfter = $derived(formatDuration(activity?.long_query_ms ?? 5000))

  const LABELS: Record<SessionKind, string> = {
    running: 'Running',
    transaction: 'In transaction',
    idle: 'Idle',
  }

  function stateLabel(state: string | null | undefined, kind: SessionKind): string {
    if (!state) return 'Unknown'
    if (state === 'idle in transaction (aborted)') return 'Transaction failed'
    return LABELS[kind]
  }

  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const badge = 'inline-flex items-center rounded-md px-1.5 py-0.5 text-xs font-medium'
</script>

<div class="flex flex-col gap-3">
  <div class="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm">
    {#if activity && !activity.error}
      <p data-testid="activity-summary">
        <span>{counts.running} running</span> ·
        <span>{counts.transaction} in transaction</span> ·
        <span>{counts.idle} idle</span>
        {#if counts.waiting > 0}
          · <span class="font-medium text-level-warning">{counts.waiting} waiting for a lock</span>
        {/if}
        {#if counts.long > 0}
          · <span class="font-medium text-level-warning">{counts.long} long (over {longAfter})</span>
        {/if}
      </p>
    {/if}
    <div class="ml-auto flex flex-wrap items-center gap-3">
      <label class="inline-flex items-center gap-1.5 text-sm">
        <input type="checkbox" bind:checked={showIdle} />
        Show idle connections
      </label>
      <button
        type="button"
        class={small}
        aria-pressed={poller.paused}
        onclick={() => (poller.paused ? poller.resume() : poller.pause())}
      >
        {poller.paused ? 'Resume' : 'Pause'}
      </button>
    </div>
  </div>

  {#if poller.error}
    <FriendlyError failure={poller.error} lead="Couldn't read the activity: " />
  {/if}

  {#if activity?.error}
    <div class="rounded-md border border-line bg-surface-sunken px-3 py-2 text-sm" role="status">
      <p class="font-medium">{activity.error.summary}</p>
      {#each activity.error.details as detail, i (i)}
        <p class="mt-1 text-fg-muted">{detail}</p>
      {/each}
      {#if activity.error.fix}
        <p class="mt-1">{activity.error.fix.text}</p>
      {/if}
    </div>
  {:else if activity === null}
    <p class="text-sm text-fg-muted">Reading…</p>
  {:else if activity.databases.length === 0}
    <p class="text-sm text-fg-muted">The project has no databases on this server.</p>
  {:else if shown.length === 0}
    <p class="text-sm text-fg-muted">
      {sessions.length === 0 ? 'No connections to the project’s databases.' : 'Nothing running right now.'}
    </p>
  {:else}
    <ul class="flex flex-col gap-2" aria-label="Connections to the project’s databases">
      {#each shown as session (session.pid)}
        {const kind = $derived(sessionKind(session))}
        {const age = $derived(sessionAge(session))}
        <li
          class="rounded-md border px-3 py-2 text-sm {session.long ? 'border-level-warning bg-surface-sunken' : 'border-line'}"
          data-testid="activity-session"
          data-long={session.long}
        >
          <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span class="{badge} {kind === 'running' ? 'bg-accent-soft' : 'bg-surface-sunken'}">{stateLabel(session.state, kind)}</span>
            {#if session.long}
              <span class="{badge} border border-level-warning text-level-warning">Long</span>
            {/if}
            {#if age !== null}
              <span class="font-mono text-xs" title="Time in this state">{formatDuration(age)}</span>
            {/if}
            <span class="font-mono text-xs">{session.database}</span>
            {#if session.instances.length > 0}
              <span class="text-xs text-fg-muted">instance {session.instances.join(', ')}</span>
            {/if}
            <span class="text-xs text-fg-muted">PID {session.pid}</span>
            {#if session.application}
              <span class="min-w-0 truncate font-mono text-xs text-fg-muted">{session.application}</span>
            {/if}
          </div>
          {#if session.waiting_on_lock}
            <p class="mt-1 text-xs font-medium text-level-warning">
              Waiting for a lock{session.blocked_by.length > 0 ? ` held by PID ${session.blocked_by.join(', ')}` : ''}
            </p>
          {:else if session.wait_event_type && kind === 'running'}
            <p class="mt-1 text-xs text-fg-muted">Waiting on {session.wait_event_type}{session.wait_event ? ` (${session.wait_event})` : ''}</p>
          {/if}
          {#if session.hidden}
            <p class="mt-1 text-xs text-fg-muted">Another role’s connection; its query is not shown.</p>
          {:else if session.query}
            <details class="mt-1">
              <summary class="cursor-pointer truncate font-mono text-xs">{session.query}</summary>
              <pre class="mt-1 max-h-64 overflow-auto rounded-md bg-surface-sunken p-2 font-mono text-xs whitespace-pre-wrap break-words">{session.query}{session.query_truncated
                  ? '\n…(cut)'
                  : ''}</pre>
            </details>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#if activity && activity.omitted > 0}
    <p class="text-xs text-fg-muted">{activity.omitted} more connections not shown.</p>
  {/if}
</div>
