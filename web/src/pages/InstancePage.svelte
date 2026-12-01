<script lang="ts">
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import { advanced } from '../lib/advanced/advanced.svelte'
  import OdooRow from '../lib/dashboard/OdooRow.svelte'
  import LogPanel from '../lib/logs/LogPanel.svelte'
  import { routeHref, router } from '../lib/router.svelte'
  import { actions, projects, settingsDrawer, updateDialog, usage } from '../lib/stores'

  let { project, instance }: { project: string; instance: string } = $props()

  const owner = $derived(projects.find(project))
  const view = $derived(owner?.instances.find((candidate) => candidate.id === instance))
  /** The server's name only matters when the project has several. */
  const title = $derived((owner?.instances.length ?? 0) > 1 ? `${project} — ${instance}` : `${project} — Odoo`)

  $effect(() => usage.start())
</script>

<!-- The page fills the viewport below the top bar; the log takes the rest. -->
<div class="flex h-[calc(100dvh-7rem)] min-h-96 flex-col md:h-[calc(100dvh-8.5rem)]">
  <div class="flex flex-wrap items-center gap-3">
    <h1 class="min-w-48 flex-1 truncate text-2xl font-semibold tracking-tight" title="Instance {instance}">{title}</h1>
    {#if view}
      <a
        href={routeHref({ name: 'logs', panes: [{ project, instance }] })}
        class="inline-flex min-h-9 items-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken"
        title="Follow this log next to others"
        onclick={router.link}>Split view</a
      >
    {/if}
  </div>

  {#if owner && view}
    <div class="mt-3" data-testid="instance-actions">
      <OdooRow
        project={owner}
        {view}
        usage={usage.get(project, instance)}
        now={usage.now}
        busy={actions.busy(project, instance)}
        details={advanced.shown('dashboard')}
        named={false}
        onlogpage
        onaction={(action) => void actions.run(action, project, instance)}
        onupdate={() => updateDialog.show(project, instance)}
        onsettings={() => settingsDrawer.show(project, instance)}
      />
    </div>
    <h2 class="sr-only">Log</h2>
    <div class="mt-4 flex min-h-0 flex-1 flex-col">
      {#key `${project}/${instance}`}
        <LogPanel {project} {instance} />
      {/key}
    </div>
  {:else if projects.state.status === 'ready'}
    <p class="mt-2 text-sm text-fg-muted">No Odoo server “{instance}” in project “{project}”.</p>
  {:else if projects.state.status === 'loading'}
    <Skeleton label="Loading the Odoo server…" count={2} class="mt-3" />
  {/if}
</div>
