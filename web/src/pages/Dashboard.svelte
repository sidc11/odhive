<script lang="ts">
  import { advanced } from '../lib/advanced/advanced.svelte'
  import AdvancedToggle from '../lib/advanced/AdvancedToggle.svelte'
  import ProjectCard from '../lib/dashboard/ProjectCard.svelte'
  import { actions, projects, settingsDrawer, updateDialog, usage } from '../lib/stores'
  import { routeHref, router } from '../lib/router.svelte'
  import { instanceState, isUp } from '../lib/status'

  const totals = $derived.by(() => {
    if (projects.state.status !== 'ready') return null
    const instances = projects.state.projects.flatMap((project) => project.instances)
    return {
      projects: projects.state.projects.length,
      instances: instances.length,
      up: instances.filter((view) => isUp(instanceState(view))).length,
    }
  })
  const details = $derived(advanced.shown('dashboard'))

  // CPU, memory and uptime are polled while the dashboard is open.
  $effect(() => usage.start())
</script>

<h1 class="text-2xl font-semibold">Dashboard</h1>

{#if projects.state.status === 'ready' && totals}
  {#if totals.projects === 0}
    <div class="mt-6 rounded-lg border border-dashed border-line bg-surface-raised p-6 text-center">
      <p class="font-medium">No projects yet</p>
      <p class="mt-1 text-sm text-fg-muted">Create one to get Odoo running with your modules — OdHive sets up Python and a database for it.</p>
      <a
        href={routeHref({ name: 'new_project' })}
        class="mt-4 inline-flex min-h-9 items-center rounded-md bg-accent px-3 text-sm font-medium text-accent-fg hover:opacity-90"
        onclick={router.link}>New project</a
      >
    </div>
  {:else}
    <div class="mt-2 flex flex-wrap items-center gap-2">
      <p class="flex-1 text-sm text-fg-muted">
        {totals.projects}
        {totals.projects === 1 ? 'project' : 'projects'} · {totals.up} of {totals.instances}
        {totals.instances === 1 ? 'Odoo server' : 'Odoo servers'} running
      </p>
      <AdvancedToggle section="dashboard" {advanced} label="Show details" />
      <a
        href={routeHref({ name: 'new_project' })}
        class="inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken"
        onclick={router.link}>New project</a
      >
    </div>
    <h2 class="sr-only">Projects</h2>
    <ul class="mt-4 grid grid-cols-1 gap-4 md:grid-cols-2 2xl:grid-cols-3">
      {#each projects.state.projects as project (project.name)}
        <li class="flex">
          <ProjectCard
            {project}
            usage={(instance) => usage.get(project.name, instance)}
            now={usage.now}
            busy={(instance) => actions.busy(project.name, instance)}
            {details}
            onaction={(action, instance) => void actions.run(action, project.name, instance)}
            onupdate={(instance) => updateDialog.show(project.name, instance)}
            onsettings={(instance) => settingsDrawer.show(project.name, instance)}
          />
        </li>
      {/each}
    </ul>
  {/if}
{/if}
