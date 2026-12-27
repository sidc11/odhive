<script lang="ts">
  import { filled } from '../lib/buttons'
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import { advanced as defaultAdvanced, type AdvancedStore } from '../lib/advanced/advanced.svelte'
  import AdvancedToggle from '../lib/advanced/AdvancedToggle.svelte'
  import { DatabasesStore, type DatabasesApi, type Dialog } from '../lib/databases/databases.svelte'
  import BackupStatus from '../lib/databases/BackupStatus.svelte'
  import DatabaseDialog from '../lib/databases/DatabaseDialog.svelte'
  import FriendlyError from '../lib/errors/FriendlyError.svelte'
  import { isDatabaseJob, TITLES } from '../lib/databases/progress'
  import { safetyBadge } from '../lib/databases/safety'
  import { formatBytes, formatTime } from '../lib/format'
  import ActivityPanel, { type ActivityApi } from '../lib/databases/ActivityPanel.svelte'
  import PostgresLogPanel, { type PostgresLogApi } from '../lib/logs/PostgresLogPanel.svelte'
  import type { JobsStore } from '../lib/jobs.svelte'
  import { routeHref, router } from '../lib/router.svelte'
  import { api as defaultApi, jobs as defaultJobs } from '../lib/stores'

  let {
    project,
    api = defaultApi,
    jobs = defaultJobs,
    advanced = defaultAdvanced,
  }: {
    project: string
    advanced?: AdvancedStore
    api?: DatabasesApi & PostgresLogApi & ActivityApi
    jobs?: Pick<JobsStore, 'jobs' | 'get' | 'upsert' | 'finished'>
  } = $props()

  // The page is keyed by project (App.svelte), so one store per mount.
  // svelte-ignore state_referenced_locally
  const store = new DatabasesStore(api, jobs, project)
  void store.load()

  // Lists reload when a database job of the project ends, wherever it started.
  $effect(() => {
    for (const job of jobs.jobs) void job.state
    store.sync()
  })

  const list = $derived(store.databases.status === 'ready' ? store.databases.value : null)
  const pgError = $derived(list?.error ?? null)
  const running = $derived(store.running)

  /** The server log and the activity are read only while shown. */
  let showLog = $state(false)
  let showActivity = $state(false)
  const showAdvanced = $derived(advanced.shown('databases'))

  function open(dialog: Dialog): void {
    store.open(dialog)
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const summary = 'flex cursor-pointer list-none flex-wrap items-baseline gap-2 rounded-md [&::-webkit-details-marker]:hidden'
  /** Backups kept per database to choose from (and the saved one). */
  function keepChoices(saved: number | null): number[] {
    const choices = [1, 2, 3, 5, 10, 20, 30]
    if (saved !== null && !choices.includes(saved)) choices.push(saved)
    return choices.sort((a, b) => a - b)
  }
  /** "(3)" once a list is loaded, for a collapsed section's heading. */
  function count(loaded: { status: string; value?: readonly unknown[] }): string {
    return loaded.status === 'ready' && loaded.value ? `(${loaded.value.length})` : ''
  }
  const th = 'px-3 py-2 text-left text-xs font-medium text-fg-muted'
  const td = 'px-3 py-2 align-top'
</script>

<div class="flex flex-col gap-1">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <h1 class="text-2xl font-semibold tracking-tight">Databases</h1>
    <div class="flex flex-wrap gap-2">
      <button type="button" class={button} onclick={() => open({ kind: 'restore' })} disabled={pgError !== null}>
        Restore a backup…
      </button>
      <button type="button" class={primary} onclick={() => open({ kind: 'create' })} disabled={pgError !== null}>
        New database…
      </button>
    </div>
  </div>
</div>

{#if running.length > 0}
  <section aria-label="Running jobs" class="mt-4 flex flex-col gap-2">
    {#each running as job (job.id)}
      {#if isDatabaseJob(job)}
        <div class="flex flex-wrap items-center gap-3 rounded-lg border border-line bg-surface-raised px-4 py-2">
          <span class="size-2.5 shrink-0 animate-pulse rounded-full bg-state-starting" aria-hidden="true"></span>
          <span class="min-w-0 flex-1 text-sm">
            <span class="font-medium">{TITLES[job.kind]}</span>
            <span class="font-mono text-fg-muted">{job.database}</span>
          </span>
          <button type="button" class={small} onclick={() => open({ kind: 'job', id: job.id })}>Show progress</button>
        </div>
      {/if}
    {/each}
  </section>
{/if}

{#if store.databases.status === 'loading'}
  <Skeleton label="Loading databases…" shape="rows" class="mt-6" />
{:else if store.databases.status === 'error'}
  <div class="mt-6 flex flex-col items-start gap-3">
    <FriendlyError failure={store.databases.failure} project={store.project} />
    <button type="button" class={button} onclick={() => store.load()}>Try again</button>
  </div>
{:else if list}
  {#if pgError}
    <div class="mt-6 flex flex-col gap-2 rounded-lg border border-state-crashed/40 bg-surface-raised p-4" role="alert">
      <p class="font-medium">{pgError.summary}</p>
      {#each pgError.details as detail, index (index)}<p class="text-sm break-all text-fg-muted">{detail}</p>{/each}
      {#if pgError.fix}<p class="text-sm">{pgError.fix.text}</p>{/if}
      <div class="flex flex-wrap gap-2">
        <a href={routeHref({ name: 'environment' })} class={button} onclick={router.link}>Check this machine</a>
        <button type="button" class={button} onclick={() => store.load()}>Try again</button>
      </div>
    </div>
  {/if}

  <section aria-labelledby="databases-heading" class="mt-6">
    <h2 id="databases-heading" class="sr-only">Databases</h2>
    {#if list.filter && list.hidden > 0}
      <p class="mb-2 text-sm text-fg-muted">
        The project's database filter (dbfilter) <code class="font-mono">{list.filter}</code> hides {list.hidden}
        {list.hidden === 1 ? 'database' : 'databases'}.
      </p>
    {/if}
    {#if list.filter_note}<p class="mb-2 text-sm text-fg-muted">{list.filter_note}</p>{/if}

    {#if list.databases.length === 0 && !pgError}
      <div class="rounded-lg border border-dashed border-line p-6 text-center">
        <p class="font-medium">{list.hidden > 0 ? 'No databases this project can use' : 'No databases yet'}</p>
        <p class="mt-1 text-sm text-fg-muted">
          Make an empty one with <strong class="font-medium text-fg">New database…</strong>, or bring one in with
          <strong class="font-medium text-fg">Restore a backup…</strong> (an Odoo backup, for example from another computer).
        </p>
      </div>
    {:else if list.databases.length > 0}
      <div class="relative overflow-x-auto rounded-lg border border-line bg-surface-raised">
        <table class="w-full text-sm">
          <thead class="border-b border-line">
            <tr>
              <th scope="col" class={th}>Name</th>
              <th scope="col" class={th}>Odoo</th>
              <th scope="col" class="{th} text-right">Size</th>
              <th scope="col" class="{th} hidden md:table-cell">Last change</th>
              <th scope="col" class={th}>Used by</th>
              <th scope="col" class={th}><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody class="divide-y divide-line">
            {#each list.databases as db (db.name)}
              {const busy = $derived(store.jobOn(db.name))}
              {const usable = $derived(db.valid_name && !busy)}
              {const quick = $derived(store.quickBackups[db.name])}
              {const quickJob = $derived(quick?.status === 'job' && busy?.id === quick.id)}
              {const safety = $derived(store.safety[db.name])}
              {const badge = $derived(safety ? safetyBadge(safety) : null)}
              <tr data-database={db.name}>
                <th scope="row" class="{td} text-left font-medium">
                  <span class="font-mono break-words">{db.name}</span>
                  {#if badge}
                    <button
                      type="button"
                      class="ml-1 inline-flex items-center rounded-full border px-2 text-xs font-medium {badge.level
                        ? 'border-state-running/50 text-state-running'
                        : 'border-line text-fg-muted'}"
                      title={badge.title}
                      data-testid="safety-badge"
                      onclick={() => open({ kind: 'safety', database: db })}
                      >{badge.label}{#if badge.level}<span class="sr-only">: {badge.title}</span>{/if}</button
                    >
                  {/if}
                  {#if busy && isDatabaseJob(busy) && !quickJob}
                    <span class="block text-xs font-normal text-state-starting">{TITLES[busy.kind]}…</span>
                  {:else if !db.valid_name}
                    <span class="block text-xs font-normal text-fg-muted">Name OdHive does not act on</span>
                  {/if}
                  {#if db.error}<span class="block text-xs font-normal text-state-crashed">{db.error}</span>{/if}
                  <BackupStatus {store} database={db.name} />
                </th>
                <td class={td}>
                  {#if db.odoo}{db.odoo_version ?? db.odoo_series ?? 'Odoo'}{:else}<span class="text-fg-muted">Not Odoo</span>{/if}
                </td>
                <td class="{td} text-right whitespace-nowrap">{db.size_bytes == null ? '—' : formatBytes(db.size_bytes)}</td>
                <td class="{td} hidden whitespace-nowrap md:table-cell">{db.last_modified ? formatTime(db.last_modified) : '—'}</td>
                <td class={td}>
                  {#if db.instances.length > 0}
                    {#each db.instances as instance, index (instance)}{#if index > 0}, {/if}<a
                        href={routeHref({ name: 'instance', project, instance })}
                        class="underline-offset-2 hover:underline"
                        onclick={router.link}>{instance}</a
                      >{/each}
                  {:else}<span class="text-fg-muted">—</span>{/if}
                </td>
                <td class={td}>
                  <div class="flex flex-wrap justify-end gap-1" role="group" aria-label="Actions for {db.name}">
                    <button
                      type="button"
                      class={small}
                      disabled={!usable || quick?.status === 'sending'}
                      title="Saves an Odoo backup (.zip, with attachments) in the project's backups folder"
                      onclick={() => store.backupNow(db.name)}>Back up now</button
                    >
                    {#if showAdvanced}
                      <button type="button" class={small} disabled={!usable} onclick={() => open({ kind: 'backup', database: db })}
                        >Back up…</button
                      >
                    {/if}
                    <button type="button" class={small} disabled={!usable} onclick={() => open({ kind: 'snapshot', database: db })}>Save restore point</button>
                    <button type="button" class={small} disabled={!usable} onclick={() => open({ kind: 'duplicate', database: db })}>Make a copy</button>
                    {#if showAdvanced && db.odoo}
                      <button type="button" class={small} disabled={!usable} onclick={() => open({ kind: 'safety', database: db })}
                        >Make safe…</button
                      >
                    {/if}
                    <button
                      type="button"
                      class="{small} text-state-crashed"
                      disabled={!usable}
                      title={db.instances.length > 0 ? 'Stop the Odoo servers using it first' : undefined}
                      onclick={() => open({ kind: 'delete', database: db })}>Delete</button
                    >
                  </div>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </section>

  <details class="group mt-8" data-testid="snapshots-section">
    <summary class={summary}>
      <span class="text-fg-muted transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
      <h2 id="snapshots-heading" class="inline text-lg font-semibold tracking-tight" title="Snapshots">Restore points</h2>
      <span class="text-sm text-fg-muted">{count(store.snapshots)}</span>
    </summary>
    <p class="mt-1 text-sm text-fg-muted">Instant copies to go back to (snapshots), kept on the PostgreSQL server.</p>
    {#if store.snapshots.status === 'error'}
      <FriendlyError failure={store.snapshots.failure} project={store.project} class="mt-2" />
    {:else if store.snapshots.status === 'ready'}
      {#if store.snapshots.value.length === 0}
        <p class="mt-2 text-sm text-fg-muted">
          No restore points yet. Before you try something risky, use
          <strong class="font-medium text-fg">Save restore point</strong> on a database; going back to it takes seconds.
        </p>
      {:else}
        <ul class="mt-2 flex flex-col divide-y divide-line rounded-lg border border-line bg-surface-raised">
          {#each store.snapshots.value as snap (snap.name)}
            {const busy = $derived(store.jobOn(snap.database))}
            <li class="flex flex-wrap items-center gap-3 px-4 py-2" data-snapshot={snap.name}>
              <div class="min-w-0 flex-1">
                <p class="text-sm font-medium"><span class="font-mono">{snap.database}</span> · {formatTime(snap.created_at, { seconds: true })}</p>
                <p class="text-xs text-fg-muted">
                  {#if snap.broken}<span class="text-state-crashed">Its PostgreSQL copy is gone; it can only be deleted.</span>{:else}
                    {snap.size == null ? 'Size unknown' : formatBytes(snap.size)} · {snap.filestore ? 'with attachments' : 'no attachments'}
                  {/if}
                </p>
              </div>
              <div class="flex gap-1" role="group" aria-label="Actions for snapshot {snap.name}">
                <button
                  type="button"
                  class={small}
                  disabled={snap.broken || busy !== undefined}
                  onclick={() => open({ kind: 'restore_snapshot', snapshot: snap })}>Restore</button
                >
                <button
                  type="button"
                  class="{small} text-state-crashed"
                  disabled={busy !== undefined}
                  onclick={() => open({ kind: 'delete_snapshot', snapshot: snap })}>Delete</button
                >
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </details>

  <details class="group mt-6" data-testid="backups-section">
    <summary class={summary}>
      <span class="text-fg-muted transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
      <h2 id="backups-heading" class="inline text-lg font-semibold tracking-tight">Backups</h2>
      <span class="text-sm text-fg-muted">{count(store.backups)}</span>
    </summary>
    <p class="mt-1 text-sm text-fg-muted">Files in the project's backups folder.</p>
    {#if store.retention.status === 'ready'}
      {const keep = $derived(store.retention.value.keep ?? null)}
      <div class="mt-3 flex flex-wrap items-center gap-2 text-sm">
        <label for="backup-keep">Keep</label>
        <select
          id="backup-keep"
          class="min-h-8 min-w-0 rounded-md border border-line bg-surface-raised px-2 text-sm"
          disabled={store.retentionSave.status === 'saving'}
          onchange={(event) => {
            const value = event.currentTarget.value
            void store.saveRetention(value === '' ? null : Number(value))
          }}
        >
          <option value="" selected={keep === null}>every backup</option>
          {#each keepChoices(keep) as n (n)}
            <option value={String(n)} selected={keep === n}>the newest {n} of each database</option>
          {/each}
        </select>
        {#if store.retentionSave.status === 'saved'}
          <span class="text-fg-muted" role="status">
            {keep === null ? 'Saved. Every backup is kept.' : 'Saved. Older ones are deleted when the next backup is made.'}
          </span>
        {/if}
      </div>
      {#if store.retentionSave.status === 'error'}
        <FriendlyError failure={store.retentionSave.failure} project={store.project} class="mt-2" />
      {/if}
    {/if}
    {#if store.backups.status === 'error'}
      <FriendlyError failure={store.backups.failure} project={store.project} class="mt-2" />
    {:else if store.backups.status === 'ready'}
      {#if store.backups.value.length === 0}
        <p class="mt-2 text-sm text-fg-muted">
          No backups yet. <strong class="font-medium text-fg">Back up now</strong> on a database saves an Odoo backup
          (.zip, with attachments) here, ready to download.
        </p>
      {:else}
        <ul class="mt-2 flex flex-col divide-y divide-line rounded-lg border border-line bg-surface-raised">
          {#each store.backups.value as backup (backup.file)}
            <li class="flex flex-wrap items-center gap-3 px-4 py-2" data-backup={backup.file}>
              <div class="min-w-0 flex-1">
                <p class="font-mono text-sm break-all">{backup.file}</p>
                <p class="text-xs text-fg-muted">
                  {backup.format === 'zip' ? 'Odoo backup (.zip)' : 'Database only (.dump)'} · {formatBytes(backup.size)} · {formatTime(backup.modified_at)}
                </p>
              </div>
              <div class="flex gap-1" role="group" aria-label="Actions for backup {backup.file}">
                <a href={store.backupUrl(backup.file)} class={small} download={backup.file}>Download</a>
                <button type="button" class="{small} text-state-crashed" onclick={() => open({ kind: 'delete_backup', backup })}>Delete</button>
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </details>
{/if}

<div class="mt-8 border-t border-line pt-4 pb-4">
  <AdvancedToggle section="databases" {advanced} controls="databases-advanced" />
  <p class="mt-1 text-sm text-fg-muted">Backup formats, restore options and troubleshooting tools.</p>
</div>

<div id="databases-advanced" hidden={!showAdvanced}>
{#if showAdvanced}
<section aria-labelledby="activity-heading" class="mt-4">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div>
      <h2 id="activity-heading" class="text-lg font-semibold tracking-tight">Live activity</h2>
      <p class="text-sm text-fg-muted">What PostgreSQL is doing on this project’s databases now, every 2 seconds.</p>
    </div>
    <button type="button" class={button} aria-expanded={showActivity} onclick={() => (showActivity = !showActivity)}>
      {showActivity ? 'Hide activity' : 'Show activity'}
    </button>
  </div>
  {#if showActivity}
    <div class="mt-2">
      <ActivityPanel {project} {api} />
    </div>
  {/if}
</section>

<section aria-labelledby="pglog-heading" class="mt-8 pb-4">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div>
      <h2 id="pglog-heading" class="text-lg font-semibold tracking-tight">PostgreSQL server log</h2>
      <p class="text-sm text-fg-muted">Read-only. Errors, slow queries and connection problems of the server.</p>
    </div>
    <button type="button" class={button} aria-expanded={showLog} onclick={() => (showLog = !showLog)}>
      {showLog ? 'Hide log' : 'Show log'}
    </button>
  </div>
  {#if showLog}
    <div class="mt-2">
      <PostgresLogPanel {project} {api} />
    </div>
  {/if}
</section>
{/if}
</div>

{#if store.dialog}
  {#key store.dialog}
    <DatabaseDialog {store} dialog={store.dialog} {advanced} />
  {/key}
{/if}
