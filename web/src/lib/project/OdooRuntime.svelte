<script lang="ts">
  import type { Project } from '../api'
  import type { ApiClient } from '../api/client'
  import { filled } from '../buttons'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { failureOf, type Failure } from '../errors/friendly'
  import { routeHref, router } from '../router.svelte'
  import Modal from '../shell/Modal.svelte'

  let {
    project,
    api,
    containersEnabled,
    running,
    onswitched,
  }: {
    project: Project
    api: Pick<ApiClient, 'switchOdooRuntime'>
    /** Containers are turned on (This machine). */
    containersEnabled: boolean
    /** An Odoo server of the project runs (switching is refused then). */
    running: boolean
    /** Called with the project as saved; `setup` says whether to set it up now. */
    onswitched: (project: Project, setup: boolean) => void
  } = $props()

  const inContainer = $derived(project.odoo_container)
  const python = $derived(project.container_python ?? null)
  /** Shown when it runs in a container, or could. */
  const shown = $derived(inContainer || (containersEnabled && python !== null))
  const where = $derived(inContainer ? `In a container${python ? ` (Python ${python})` : ''}` : 'On this machine')

  let asking = $state(false)
  let setupAfter = $state(true)
  let sending = $state(false)
  let failure = $state<Failure | null>(null)
  let note = $state<string | null>(null)

  function ask(): void {
    failure = null
    setupAfter = true
    asking = true
  }

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    if (sending) return
    sending = true
    failure = null
    try {
      const target = !inContainer
      const result = await api.switchOdooRuntime(project.name, target)
      const notes: string[] = []
      if (result.containers.length > 0 || result.venv_removed) notes.push('Its old Odoo containers were removed.')
      if (result.python_cleared)
        notes.push(`Its own Python choice (${result.python_cleared}) was dropped: the container brings its Python.`)
      if (result.engine_skipped)
        notes.push('Containers are off, so a container volume may be left. Remove it under This machine once they are on.')
      note = notes.length > 0 ? notes.join(' ') : null
      asking = false
      onswitched(result.project, setupAfter)
    } catch (error) {
      failure = failureOf(error)
    } finally {
      sending = false
    }
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

{#if shown}
  <section aria-labelledby="runtime-heading" class="mt-4 rounded-lg border border-line bg-surface-raised p-5" data-testid="odoo-runtime">
    <div class="flex flex-wrap items-center gap-3">
      <div class="min-w-0 flex-1">
        <h2 id="runtime-heading" class="text-sm font-medium">Run Odoo</h2>
        <p class="mt-0.5 text-sm text-fg-muted" data-testid="odoo-runtime-where">{where}</p>
      </div>
      <button
        type="button"
        class={button}
        onclick={ask}
        disabled={running || (!inContainer && !containersEnabled)}
        title={running ? 'Stop its Odoo servers first' : undefined}
      >
        {inContainer ? 'Run on this machine…' : 'Run in a container…'}
      </button>
    </div>
    {#if running}
      <p class="mt-2 text-sm text-fg-muted">Stop the project's Odoo servers to change where Odoo runs.</p>
    {/if}
    {#if inContainer && !containersEnabled}
      {const href = $derived(routeHref({ name: 'environment' }))}
      <p class="mt-2 text-sm text-state-starting">
        Containers are turned off, so this project's Odoo can't start.
        <a class="text-link underline underline-offset-2" {href} onclick={router.link}>Turn them on under This machine</a>,
        or run it on this machine.
      </p>
    {/if}
    {#if note}<p class="mt-2 text-sm text-fg-muted" role="status">{note}</p>{/if}
  </section>
{/if}

{#if asking}
  <Modal
    title={inContainer ? 'Run Odoo on this machine' : 'Run Odoo in a container'}
    subtitle={project.name}
    onclose={() => (asking = false)}
    testid="odoo-runtime-dialog"
  >
    <form id="odoo-runtime-form" class="flex flex-col gap-3 text-sm" onsubmit={submit} novalidate>
      {#if inContainer}
        <p>
          Odoo will run with this machine's Python and the project's <span class="font-mono">.venv</span>. Its Odoo containers
          and their Python packages are removed; databases and addons stay.
        </p>
      {:else}
        <p>
          Odoo will run in a container OdHive builds, with Python {python ?? ''} and Odoo's system libraries. Its packages are
          installed fresh in a container volume; the project's <span class="font-mono">.venv</span>, databases and addons stay.
        </p>
      {/if}
      <label class="flex items-start gap-2">
        <input type="checkbox" class="mt-0.5 accent-accent" bind:checked={setupAfter} disabled={sending} />
        <span>Set it up now (installs Odoo's Python packages; can take several minutes)</span>
      </label>
      {#if failure}<FriendlyError {failure} />{/if}
    </form>
    {#snippet footer()}
      <button type="button" class={button} onclick={() => (asking = false)}>Cancel</button>
      <button type="submit" form="odoo-runtime-form" class={primary} disabled={sending}>
        {sending ? 'Switching…' : inContainer ? 'Run on this machine' : 'Run in a container'}
      </button>
    {/snippet}
  </Modal>
{/if}
