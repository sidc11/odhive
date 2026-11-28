<script lang="ts">
  // The outcome of a one-click backup, inside the database's row.
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { formatBytes } from '../format'
  import type { DatabasesStore } from './databases.svelte'
  import { databaseStages, isDatabaseJob } from './progress'

  let { store, database }: { store: DatabasesStore; database: string } = $props()

  const quick = $derived(store.quickBackups[database])
  const job = $derived.by(() => {
    if (quick?.status !== 'job') return undefined
    const found = store.jobs.get(quick.id)
    return found && isDatabaseJob(found) ? found : undefined
  })
  const step = $derived(job ? databaseStages(job).at(-1)?.label : undefined)
  const saved = $derived(job?.result?.kind === 'backup_database' ? job.result.backup : undefined)

  const link = 'underline underline-offset-2 hover:no-underline'
  const dismiss = 'ml-1 text-fg-muted underline-offset-2 hover:underline'
</script>

{#if quick}
  <div class="mt-0.5 text-xs font-normal" data-testid="backup-status" data-database={database}>
    {#if quick.status === 'sending'}
      <span class="text-state-starting" role="status">Starting the backup…</span>
    {:else if quick.status === 'refused'}
      <FriendlyError failure={quick.failure} project={store.project} lead="Couldn't back up: " class="text-xs" />
      <button type="button" class={dismiss} onclick={() => store.dismissBackup(database)}>Dismiss</button>
    {:else if !job}
      <span class="text-fg-muted">The backup is no longer known; the OdHive service may have restarted.</span>
      <button type="button" class={dismiss} onclick={() => store.dismissBackup(database)}>Dismiss</button>
    {:else if job.state === 'running'}
      <span class="text-state-starting" role="status">Backing up…{step ? ` ${step}` : ''}</span>
      <button type="button" class={dismiss} onclick={() => store.open({ kind: 'job', id: job.id })}>Show progress</button>
    {:else if job.state === 'succeeded' && saved}
      <span role="status">
        Backup saved ({formatBytes(saved.size)}).
        <a href={store.backupUrl(saved.file)} class={link} download={saved.file} aria-label="Download {saved.file}">Download</a>
      </span>
      <button type="button" class={dismiss} onclick={() => store.dismissBackup(database)}>Dismiss</button>
    {:else if job.state === 'cancelled'}
      <span class="text-fg-muted" role="status">Backup cancelled.</span>
      <button type="button" class={dismiss} onclick={() => store.dismissBackup(database)}>Dismiss</button>
    {:else}
      <FriendlyError failure={job.error ?? 'The backup failed.'} project={store.project} lead="Couldn't back up: " class="text-xs" />
      <button type="button" class={dismiss} onclick={() => store.open({ kind: 'job', id: job.id })}>See why</button>
      <button type="button" class={dismiss} onclick={() => store.dismissBackup(database)}>Dismiss</button>
    {/if}
  </div>
{/if}
