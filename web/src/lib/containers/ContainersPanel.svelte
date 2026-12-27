<script lang="ts">
  import { onMount } from 'svelte'
  import type { ContainerView } from '../api'
  import { filled } from '../buttons'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { formatBytes } from '../format'
  import { routeHref, router } from '../router.svelte'
  import { containerNameProblem, type ContainersStore } from './containers.svelte'
  import RemoveContainerDialog from './RemoveContainerDialog.svelte'

  let {
    store,
    onswitch,
  }: {
    store: ContainersStore
    /** Called after the feature was turned on or off (the environment check changes with it). */
    onswitch?: () => void
  } = $props()

  const value = $derived(store.value)
  const engine = $derived(value?.engine ?? null)
  const versions = $derived(value?.versions ?? [])

  let name = $state('')
  let major = $state<number | null>(null)
  let tried = $state(false)
  let removing = $state<ContainerView | null>(null)
  const nameProblem = $derived(
    containerNameProblem(
      name,
      store.list.map((c) => c.name),
    ),
  )
  const chosenMajor = $derived(major ?? versions.find((v) => v.default)?.major ?? null)

  onMount(() => {
    void store.load()
  })

  async function toggle(enabled: boolean): Promise<void> {
    if (await store.setEnabled(enabled)) onswitch?.()
  }

  async function create(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    tried = true
    if (nameProblem !== null || store.creating !== null) return
    if (await store.create(name, chosenMajor)) {
      name = ''
      tried = false
    }
  }

  function engineText(): string {
    if (!engine) return ''
    const label = engine.kind === 'podman' ? 'Podman' : 'Docker'
    const mode = engine.rootless === true ? 'rootless' : engine.rootless === false ? 'rootful' : null
    return mode ? `${label} ${engine.version} (${mode})` : `${label} ${engine.version}`
  }

  const STATE_LABELS: Record<string, string> = {
    running: 'Running',
    exited: 'Stopped',
    created: 'Not started yet',
    paused: 'Paused',
    restarting: 'Restarting',
    dead: 'Broken',
  }
  const stateLabel = (c: ContainerView): string => STATE_LABELS[c.state] ?? c.state
  const dot = (c: ContainerView): string => (c.running ? 'bg-state-running' : 'bg-state-stopped')

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted aria-invalid:border-state-crashed disabled:opacity-50'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const small =
    'inline-flex min-h-8 items-center rounded-md border border-line px-2.5 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<section class="mt-8" aria-labelledby="containers-heading" data-testid="containers-panel">
  <div class="flex flex-wrap items-start gap-3">
    <div class="min-w-0 flex-1">
      <h2 id="containers-heading" class="text-lg font-semibold tracking-tight">PostgreSQL in a container</h2>
      <p class="mt-1 text-sm text-fg-muted">
        OdHive can run PostgreSQL for your projects in Docker or Podman, so you don't need it installed here. Turned on,
        projects can also run Odoo itself in a container (below).
      </p>
    </div>
    {#if value?.enabled}
      <button type="button" class={button} onclick={() => toggle(false)} disabled={store.switching}>
        {store.switching ? 'Turning off…' : 'Turn off'}
      </button>
    {/if}
  </div>

  {#if store.state.status === 'error'}
    <FriendlyError class="mt-3" failure={store.state.failure} lead="Couldn't read the containers: " />
  {:else if store.state.status === 'loading' || store.state.status === 'idle'}
    <p class="mt-3 text-sm text-fg-muted">Loading…</p>
  {:else if value && !value.enabled}
    <div class="mt-3 rounded-lg border border-line bg-surface-raised px-4 py-3 text-sm">
      <p class="font-medium">Off. Projects use PostgreSQL on this machine.</p>
      <p class="mt-1 text-fg-muted">
        Turned on, OdHive talks to the Docker or Podman socket of this computer, and only ever touches containers it made.
        Rootless Podman is preferred: access to Docker's socket is as powerful as root.
      </p>
      <button type="button" class="{primary} mt-3" onclick={() => toggle(true)} disabled={store.switching}>
        {store.switching ? 'Turning on…' : 'Turn on'}
      </button>
    </div>
  {:else if value}
    {#if engine}
      <p class="mt-2 text-sm text-fg-muted" data-testid="engine">Using {engineText()}.</p>
    {/if}
    {#if value.problem}
      <FriendlyError class="mt-3" failure={value.problem} lead="" />
    {:else}
      {#if value.containers.length === 0}
        <p class="mt-3 text-sm text-fg-muted">No PostgreSQL containers yet. Create one below, then choose it for a project.</p>
      {:else}
        <ul class="mt-3 flex flex-col gap-2" aria-label="PostgreSQL containers">
          {#each value.containers as c (c.name)}
            <li class="flex flex-wrap items-center gap-3 rounded-lg border border-line bg-surface-raised px-4 py-3" data-testid="container-row">
              <div class="min-w-0 flex-1">
                <p class="flex items-center gap-2 font-medium">
                  <span class="inline-block size-2 rounded-full {dot(c)}" aria-hidden="true"></span>
                  <span class="font-mono">{c.name}</span>
                  <span class="text-sm font-normal text-fg-muted">{stateLabel(c)}</span>
                </p>
                <p class="mt-0.5 text-sm text-fg-muted">
                  PostgreSQL {c.major ?? '?'}
                  {#if c.port}· 127.0.0.1:{c.port}{/if}
                  {#if c.size !== null && c.size !== undefined}· {formatBytes(c.size)}{/if}
                </p>
                {#if !c.loopback_only}
                  <p class="mt-0.5 text-sm text-state-crashed">
                    It publishes a port beyond this computer, so OdHive won't start it. Remove it and create it again.
                  </p>
                {/if}
                <p class="mt-0.5 text-sm text-fg-muted">
                  {#if c.projects.length === 0}
                    No project uses it.
                  {:else}
                    Used by
                    {#each c.projects as project, i (project)}
                      {const href = $derived(routeHref({ name: 'project', project }))}
                      <a class="text-link underline underline-offset-2" {href} onclick={router.link}>{project}</a>{i < c.projects.length - 1
                        ? ', '
                        : '.'}
                    {/each}
                  {/if}
                </p>
              </div>
              <div class="flex gap-2">
                {#if c.running}
                  <button type="button" class={small} onclick={() => store.stop(c.name)} disabled={store.busy !== null}>
                    {store.busy === c.name ? 'Stopping…' : 'Stop'}
                  </button>
                {:else}
                  <button
                    type="button"
                    class={small}
                    onclick={() => store.start(c.name)}
                    disabled={store.busy !== null || !c.loopback_only}
                  >
                    {store.busy === c.name ? 'Starting…' : 'Start'}
                  </button>
                {/if}
                <button
                  type="button"
                  class={small}
                  onclick={() => {
                    store.failure = null
                    removing = c
                  }}
                  disabled={store.busy !== null}
                  aria-label="Remove {c.name}">Remove…</button
                >
              </div>
            </li>
          {/each}
        </ul>
      {/if}

      {#if store.failure && removing === null}
        <FriendlyError class="mt-3" failure={store.failure} />
      {/if}

      <form class="mt-4 flex flex-wrap items-end gap-3" onsubmit={create} novalidate aria-label="New PostgreSQL container">
        <div class="flex min-w-48 flex-1 flex-col gap-1">
          <label for="container-name" class="text-sm font-medium">New container</label>
          <input
            id="container-name"
            class="{input} font-mono"
            bind:value={name}
            placeholder="pg{chosenMajor ?? ''}"
            autocomplete="off"
            spellcheck="false"
            maxlength="64"
            aria-invalid={Boolean((tried || name !== '') && nameProblem)}
            aria-describedby={(tried || name !== '') && nameProblem ? 'container-name-problem' : undefined}
            disabled={store.creating !== null}
          />
        </div>
        <div class="flex flex-col gap-1">
          <label for="container-version" class="text-sm font-medium">Version</label>
          <select
            id="container-version"
            class="{input} w-auto"
            value={chosenMajor ?? undefined}
            onchange={(e) => (major = Number(e.currentTarget.value))}
            disabled={store.creating !== null}
          >
            {#each versions as v (v.major)}
              <option value={v.major}>PostgreSQL {v.major}{v.default ? ' (recommended)' : ''}</option>
            {/each}
          </select>
        </div>
        <button type="submit" class={primary} disabled={store.creating !== null}>
          {store.creating !== null ? 'Creating…' : 'Create'}
        </button>
      </form>
      {#if (tried || name !== '') && nameProblem}
        <p id="container-name-problem" class="mt-1 text-sm text-state-crashed">{nameProblem}</p>
      {/if}
      <p class="mt-1 text-sm text-fg-muted" role="status">
        {#if store.creating !== null}
          Downloading the official PostgreSQL image and creating the container. The first time can take a few minutes.
        {:else}
          Reachable from this computer only (127.0.0.1). The password is generated and kept private.
        {/if}
      </p>
    {/if}
  {/if}
</section>

{#if removing}
  <RemoveContainerDialog {store} container={removing} onclose={() => (removing = null)} />
{/if}
