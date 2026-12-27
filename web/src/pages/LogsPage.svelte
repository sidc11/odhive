<script lang="ts">
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import LogPanel from '../lib/logs/LogPanel.svelte'
  import { gridClass, keyedPanes, paneClass, withoutPane, withPane } from '../lib/logs/split'
  import { MAX_PANES, routeHref, router, type LogPane } from '../lib/router.svelte'
  import StatusDot from '../lib/shell/StatusDot.svelte'
  import { instanceState, STATE_LABELS } from '../lib/status'
  import { projects } from '../lib/stores'

  let { panes }: { panes: LogPane[] } = $props()

  const keyed = $derived(keyedPanes(panes))
  const full = $derived(panes.length >= MAX_PANES)
  const choices = $derived(
    projects.state.status === 'ready'
      ? projects.state.projects.filter((project) => project.instances.length > 0)
      : [],
  )
  /** `project/instance` picked in the add control. */
  let picked = $state('')

  const findView = (pane: LogPane) =>
    projects.find(pane.project)?.instances.find((candidate) => candidate.id === pane.instance)

  function add(event: SubmitEvent): void {
    event.preventDefault()
    const [project, instance] = picked.split('/')
    if (!project || !instance || full) return
    router.navigate(withPane(panes, { project, instance }))
    picked = ''
  }

  function close(index: number): void {
    router.navigate(withoutPane(panes, index))
  }
</script>

<!-- From lg the logs share the viewport below the top bar (20rem rows at least); below, they stack. -->
<div class="flex flex-col lg:min-h-[calc(100dvh-8.5rem)]">
  <div class="flex flex-wrap items-center gap-3">
    <h1 class="flex-1 text-2xl font-semibold tracking-tight">Logs</h1>
    <form class="flex flex-wrap items-center gap-2" onsubmit={add}>
      <label for="add-log" class="sr-only">Odoo server to add</label>
      <select
        id="add-log"
        bind:value={picked}
        disabled={full || choices.length === 0}
        class="min-h-9 max-w-56 rounded-md border border-line bg-surface-raised px-2 text-sm disabled:opacity-60"
      >
        <option value="">{full ? `${MAX_PANES} logs at most` : 'Choose an Odoo server…'}</option>
        {#each choices as project (project.name)}
          <optgroup label={project.name}>
            {#each project.instances as view (view.id)}
              <option value={`${project.name}/${view.id}`}>{project.name}/{view.id}</option>
            {/each}
          </optgroup>
        {/each}
      </select>
      <button
        type="submit"
        disabled={full || picked === ''}
        class="inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:opacity-60 disabled:hover:bg-transparent"
        >Add log</button
      >
    </form>
  </div>

  {#if panes.length === 0}
    {#if projects.state.status === 'ready' && choices.length === 0}
      <div class="mt-6 rounded-lg border border-dashed border-line bg-surface-raised p-6 text-center">
        <p class="font-medium">No Odoo logs yet</p>
        <p class="mt-1 text-sm text-fg-muted">
          {projects.state.projects.length === 0
            ? 'Logs show up here once you have a project. Create one to get Odoo running.'
            : 'None of your projects has an Odoo server set up yet.'}
        </p>
        {#if projects.state.projects.length === 0}
          <a
            href={routeHref({ name: 'new_project' })}
            class="mt-4 inline-flex min-h-9 items-center rounded-md bg-accent px-3 text-sm font-medium text-accent-fg hover:opacity-90"
            onclick={router.link}>New project</a
          >
        {/if}
      </div>
    {:else}
      <p class="mt-4 text-sm text-fg-muted">
        Choose an Odoo server above to follow its log. You can follow up to {MAX_PANES} side by side.
      </p>
    {/if}
  {:else}
    <div class="mt-4 grid flex-1 grid-cols-1 gap-3 {gridClass(panes.length)}">
      {#each keyed as pane, index (pane.key)}
        {const name = $derived(`${pane.project}/${pane.instance}`)}
        {const view = $derived(findView(pane))}
        <section
          class="flex h-[75dvh] min-h-80 min-w-0 flex-col gap-2 lg:h-auto lg:min-h-0 {paneClass(panes.length, index)}"
          aria-labelledby="pane-{index}"
        >
          <div class="flex items-center gap-2">
            {#if view}
              {const state = $derived(instanceState(view))}
              <StatusDot {state} />
              <span class="sr-only">{STATE_LABELS[state]}:</span>
            {/if}
            <h2 id="pane-{index}" class="min-w-0 flex-1 truncate text-sm font-semibold">
              <a
                href={routeHref({ name: 'instance', project: pane.project, instance: pane.instance })}
                class="hover:underline"
                onclick={router.link}>{name}</a
              >
            </h2>
            <button
              type="button"
              class="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-fg-muted hover:bg-surface-sunken hover:text-fg"
              title="Close"
              onclick={() => close(index)}
            >
              <svg viewBox="0 0 24 24" class="size-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"
                ><path d="M6 6l12 12M18 6L6 18" /></svg
              >
              <span class="sr-only">Close log of {name}</span>
            </button>
          </div>
          {#if view}
            <div class="flex min-h-0 flex-1 flex-col">
              <LogPanel project={pane.project} instance={pane.instance} />
            </div>
          {:else if projects.state.status === 'ready'}
            <p class="text-sm text-fg-muted">No Odoo server “{pane.instance}” in project “{pane.project}”.</p>
          {:else}
            <Skeleton label="Loading…" count={2} />
          {/if}
        </section>
      {/each}
    </div>
  {/if}
</div>
