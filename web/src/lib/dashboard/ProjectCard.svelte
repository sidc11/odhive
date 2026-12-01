<script lang="ts">
  import type { InstanceUsage, Project } from '../api'
  import type { InstanceAction } from '../actions.svelte'
  import { routeHref, router } from '../router.svelte'
  import OdooRow from './OdooRow.svelte'

  let {
    project,
    usage,
    now,
    busy,
    details,
    onaction,
    onupdate,
    onsettings,
  }: {
    project: Project
    usage: (instance: string) => InstanceUsage | undefined
    now: number
    busy: (instance: string) => InstanceAction | undefined
    details: boolean
    onaction: (action: 'start' | 'stop' | 'restart', instance: string) => void
    onupdate: (instance: string) => void
    onsettings: (instance: string) => void
  } = $props()

  const headingId = $derived(`card-${project.name}`)
  const several = $derived(project.instances.length > 1)
</script>

<article class="flex w-full flex-col gap-4 rounded-lg border border-line bg-surface-raised p-5" aria-labelledby={headingId}>
  <header class="min-w-0">
    <h3 id={headingId} class="truncate text-lg font-semibold tracking-tight">
      <a href={routeHref({ name: 'project', project: project.name })} class="hover:underline" onclick={router.link}>{project.name}</a>
    </h3>
    <p class="truncate text-sm text-fg-muted">
      {project.odoo_version ? `Odoo ${project.odoo_version}` : 'Odoo version unknown'}{project.enterprise ? ' Enterprise' : ''}
    </p>
  </header>

  {#if project.error}
    <p class="text-sm break-words text-state-crashed" role="alert">{project.error}</p>
  {/if}

  {#if project.instances.length === 0}
    <p class="text-sm text-fg-muted">No Odoo server set up yet.</p>
  {/if}

  <div class="flex flex-col gap-4 {several ? 'divide-y divide-line [&>*:not(:first-child)]:pt-4' : ''}">
    {#each project.instances as view (view.id)}
      <OdooRow
        {project}
        {view}
        usage={usage(view.id)}
        {now}
        busy={busy(view.id)}
        {details}
        named={several}
        onaction={(action) => onaction(action, view.id)}
        onupdate={() => onupdate(view.id)}
        onsettings={() => onsettings(view.id)}
      />
    {/each}
  </div>
</article>
