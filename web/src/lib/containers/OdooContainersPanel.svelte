<script lang="ts">
  import { onMount } from 'svelte'
  import type { OdooContainerView, OdooProjectView } from '../api'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { formatBytes } from '../format'
  import { routeHref, router } from '../router.svelte'
  import OdooContainerDialog from './OdooContainerDialog.svelte'
  import { hasSomething, odooContainerRole, odooProjectSummary, type OdooContainersStore } from './odoo-containers.svelte'

  let { store }: { store: OdooContainersStore } = $props()

  const value = $derived(store.value)
  let open = $state<{ project: OdooProjectView; mode: 'remove' | 'rebuild' } | null>(null)

  onMount(() => {
    void store.load()
  })

  const STATE_LABELS: Record<string, string> = {
    running: 'running',
    exited: 'stopped',
    created: 'not started',
    paused: 'paused',
    restarting: 'restarting',
    dead: 'broken',
  }
  const stateLabel = (c: OdooContainerView): string => STATE_LABELS[c.state] ?? c.state

  function show(project: OdooProjectView, mode: 'remove' | 'rebuild'): void {
    store.failure = null
    open = { project, mode }
  }

  const small =
    'inline-flex min-h-8 items-center rounded-md border border-line px-2.5 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
</script>

{#if value?.enabled}
  <section class="mt-8" aria-labelledby="odoo-containers-heading" data-testid="odoo-containers-panel">
    <h2 id="odoo-containers-heading" class="text-lg font-semibold tracking-tight">Odoo in a container</h2>
    <p class="mt-1 text-sm text-fg-muted">
      Projects set to run Odoo in a container get the right Python and Odoo's system libraries from an image OdHive builds.
      Choose it when creating a project, or under the project's “Run Odoo”.
    </p>

    {#if value.problem}
      <FriendlyError class="mt-3" failure={value.problem} lead="" />
    {:else if value.projects.length === 0}
      <p class="mt-3 text-sm text-fg-muted">No project runs Odoo in a container.</p>
    {:else}
      <ul class="mt-3 flex flex-col gap-2" aria-label="Odoo containers">
        {#each value.projects as p (p.project)}
          <li class="flex flex-wrap items-center gap-3 rounded-lg border border-line bg-surface-raised px-4 py-3" data-testid="odoo-container-row">
            <div class="min-w-0 flex-1">
              <p class="flex flex-wrap items-center gap-2 font-medium">
                {#if p.registered}
                  {const href = $derived(routeHref({ name: 'project', project: p.project }))}
                  <a class="text-link underline underline-offset-2" {href} onclick={router.link}>{p.project}</a>
                {:else}
                  <span>{p.project}</span>
                  <span class="text-sm font-normal text-fg-muted">(not a project any more)</span>
                {/if}
                {#if p.registered && !p.in_container}
                  <span class="text-sm font-normal text-fg-muted">(runs on this machine now)</span>
                {/if}
              </p>
              <p class="mt-0.5 text-sm text-fg-muted">
                {odooProjectSummary(p)} ·
                {#if p.venv}
                  packages {p.venv_size !== null && p.venv_size !== undefined ? formatBytes(p.venv_size) : 'installed'}
                {:else}
                  not set up yet
                {/if}
              </p>
              {#if p.containers.length > 0}
                <p class="mt-0.5 text-sm text-fg-muted" data-testid="odoo-container-list">
                  {#each p.containers as c, i (c.name)}
                    <span class="font-mono">{odooContainerRole(c)}</span>
                    {stateLabel(c)}{#if c.http_port}&nbsp;127.0.0.1:{c.http_port}{/if}{i < p.containers.length - 1 ? ', ' : ''}
                  {/each}
                </p>
              {/if}
              {#if p.containers.some((c) => !c.loopback_only)}
                <p class="mt-0.5 text-sm text-state-crashed">
                  A container publishes a port beyond this computer. Remove the containers; the next start makes them again.
                </p>
              {/if}
            </div>
            <div class="flex gap-2">
              {#if p.registered && p.in_container}
                <button
                  type="button"
                  class={small}
                  onclick={() => show(p, 'rebuild')}
                  disabled={store.busy !== null}
                  aria-label="Rebuild the Odoo container of {p.project}">{store.busy === p.project ? 'Working…' : 'Rebuild…'}</button
                >
              {/if}
              <button
                type="button"
                class={small}
                onclick={() => show(p, 'remove')}
                disabled={store.busy !== null || !hasSomething(p)}
                aria-label="Remove the Odoo containers of {p.project}">Remove…</button
              >
            </div>
          </li>
        {/each}
      </ul>
    {/if}
    {#if store.failure && open === null}
      <FriendlyError class="mt-3" failure={store.failure.failure} />
    {/if}
  </section>
{:else if store.state.status === 'error'}
  <FriendlyError class="mt-8" failure={store.state.failure} lead="Couldn't read the Odoo containers: " />
{/if}

{#if open}
  <OdooContainerDialog {store} project={open.project} mode={open.mode} onclose={() => (open = null)} />
{/if}
