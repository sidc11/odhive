<script lang="ts">
  import { filled } from '../buttons'
  import type { InstanceUsage, InstanceView, Project } from '../api'
  import type { InstanceAction } from '../actions.svelte'
  import { formatBytes, formatCpu, formatUptime } from '../format'
  import { routeHref, router } from '../router.svelte'
  import StatusDot from '../shell/StatusDot.svelte'
  import { allowedActions, endedBadly, instancePort, instanceState, isUp, statusSentence } from '../status'
  import { exitSummary, gitSummary, odooUrl, portMove } from './card'
  import MoreMenu, { type MenuItem } from './MoreMenu.svelte'

  let {
    project,
    view,
    usage,
    now,
    busy,
    details,
    named,
    onlogpage = false,
    onaction,
    onupdate,
    onsettings,
  }: {
    project: Project
    view: InstanceView
    usage: InstanceUsage | undefined
    /** Wall clock (ms) for the uptime. */
    now: number
    busy: InstanceAction | undefined
    /** Show port, database, branch, uptime, CPU and memory. */
    details: boolean
    /** Show the Odoo server's name (a project with several). */
    named: boolean
    /** Shown above this server's own log: no link to it. */
    onlogpage?: boolean
    onaction: (action: 'start' | 'stop' | 'restart') => void
    /** Opens the "Update module" dialog. */
    onupdate: () => void
    /** Opens the Odoo server's settings. */
    onsettings: () => void
  } = $props()

  const state = $derived(instanceState(view))
  const port = $derived(instancePort(view))
  const moved = $derived(portMove(view.live))
  const git = $derived(gitSummary(project.git))
  const exit = $derived(exitSummary(view.live?.status))
  const reachable = $derived((state === 'running' || state === 'external') && port !== null)
  const allowed = $derived(allowedActions(project, view))
  const label = $derived(`${project.name} / ${view.id}`)
  const logHref = $derived(routeHref({ name: 'instance', project: project.name, instance: view.id }))

  const more: MenuItem[] = $derived([
    { label: busy === 'restart' ? 'Restarting…' : 'Restart', onselect: () => onaction('restart'), disabled: !allowed.restart || busy !== undefined },
    {
      label: 'Debug mode',
      href: reachable && port !== null ? odooUrl(port, true) : '#',
      external: true,
      disabled: !reachable,
      title: 'Opens Odoo with ?debug=assets',
    },
    ...(onlogpage ? [] : [{ label: 'Log', href: logHref }]),
    { label: 'Databases', href: routeHref({ name: 'databases', project: project.name }) },
    { label: 'Odoo settings', href: routeHref({ name: 'config', project: project.name }) },
    { label: 'Settings', onselect: onsettings },
  ])

  const button =
    'inline-flex min-h-10 items-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<div class="flex flex-col gap-3" data-state={state} data-instance={view.id}>
  <div class="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm">
    <StatusDot {state} />
    {#if named}<span class="font-medium" title="Instance">{view.id}:</span>{/if}
    <span data-testid="status-sentence">{statusSentence(view)}</span>
    {#if endedBadly(state) && onlogpage}
      <span class="text-state-crashed">— the log below says why</span>
    {:else if endedBadly(state)}
      <a href={logHref} class="text-state-crashed underline underline-offset-2" onclick={router.link} title={exit ?? undefined}
        >— see why<span class="sr-only"> in the log of {label}</span></a
      >
    {/if}
  </div>

  {#if !project.has_venv && !isUp(state)}
    <p class="text-xs text-fg-muted">Set up Python for this project before starting it.</p>
  {/if}

  <div class="flex flex-wrap items-center gap-2" role="group" aria-label="Actions for {label}">
    {#if allowed.stop}
      <button type="button" class={button} disabled={busy !== undefined} onclick={() => onaction('stop')}>
        <svg viewBox="0 0 24 24" class="size-4" fill="currentColor" aria-hidden="true"><rect x="6" y="6" width="12" height="12" rx="1.5" /></svg>
        {busy === 'stop' ? 'Stopping…' : 'Stop'}
      </button>
    {:else}
      <button type="button" class={primary} disabled={!allowed.start || busy !== undefined} onclick={() => onaction('start')}>
        <svg viewBox="0 0 24 24" class="size-4" fill="currentColor" aria-hidden="true"><path d="M8 5.5v13l10.5-6.5z" /></svg>
        {busy === 'start' ? 'Starting…' : 'Start'}
      </button>
    {/if}
    {#if reachable && port !== null}
      <a class={button} href={odooUrl(port)} target="_blank" rel="noopener noreferrer" title={odooUrl(port)}>
        Open Odoo<span class="sr-only"> {label} in a new tab</span>
      </a>
    {:else}
      <button type="button" class={button} disabled title="Start Odoo first">Open Odoo</button>
    {/if}
    <button
      type="button"
      class={button}
      disabled={!allowed.update || busy !== undefined}
      title="Restart with -u <module>"
      onclick={onupdate}
    >
      {busy === 'update' ? 'Updating…' : 'Update module…'}
    </button>
    <MoreMenu {label} items={more} />
  </div>

  {#if details}
    <dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-sm sm:grid-cols-3" data-testid="odoo-details">
      <div class="min-w-0">
        <dt class="text-xs text-fg-muted">Port</dt>
        <dd class="flex flex-wrap items-center gap-1.5">
          <span class="tabular-nums">{port ?? 'auto'}</span>
          {#if moved}
            <span class="rounded-md bg-accent-soft px-1.5 py-0.5 text-xs text-fg" title={moved.reason} data-testid="port-moved"
              >switched from {moved.from}</span
            >
          {/if}
        </dd>
      </div>
      <div class="min-w-0">
        <dt class="text-xs text-fg-muted">Database</dt>
        <dd class="truncate" title={view.live?.db ?? view.db}>{view.live?.db ?? view.db}</dd>
      </div>
      <div class="min-w-0">
        <dt class="text-xs text-fg-muted">Branch</dt>
        <dd class="truncate" title={git?.title}>{git?.label ?? '—'}</dd>
      </div>
      <div class="min-w-0">
        <dt class="text-xs text-fg-muted">Uptime</dt>
        <dd class="tabular-nums">{usage && isUp(state) ? formatUptime(usage.started_at, now) : '—'}</dd>
      </div>
      <div class="min-w-0">
        <dt class="text-xs text-fg-muted">CPU</dt>
        <dd class="tabular-nums">{usage && isUp(state) ? formatCpu(usage.cpu_percent) : '—'}</dd>
      </div>
      <div class="min-w-0">
        <dt class="text-xs text-fg-muted">Memory</dt>
        <dd class="tabular-nums" title={usage && usage.processes > 1 ? `${usage.processes} processes` : undefined}>
          {usage && isUp(state) ? formatBytes(usage.memory_bytes) : '—'}
        </dd>
      </div>
      {#if exit}
        <div class="col-span-full min-w-0">
          <dt class="text-xs text-fg-muted">Last run</dt>
          <dd class="text-state-crashed">{exit}</dd>
        </div>
      {/if}
    </dl>
  {/if}
</div>
