<script lang="ts">
  import type { OdooProjectView } from '../api'
  import { filled } from '../buttons'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import Modal from '../shell/Modal.svelte'
  import type { OdooContainersStore } from './odoo-containers.svelte'

  let {
    store,
    project,
    mode,
    onclose,
  }: {
    store: OdooContainersStore
    project: OdooProjectView
    /** Remove the containers and venv, or rebuild the image and venv. */
    mode: 'remove' | 'rebuild'
    onclose: () => void
  } = $props()

  const formId = 'odoo-container-form'
  const working = $derived(store.busy === project.project)
  const failure = $derived(store.failure?.project === project.project ? store.failure.failure : null)

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    if (working) return
    const done = mode === 'remove' ? await store.remove(project.project) : await store.rebuild(project.project)
    if (done) onclose()
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<Modal
  title={mode === 'remove' ? `Remove the Odoo containers of ${project.project}` : `Rebuild the Odoo container of ${project.project}`}
  subtitle="Odoo in a container"
  {onclose}
  testid="odoo-container-dialog"
>
  <form id={formId} class="flex flex-col gap-3 text-sm" onsubmit={submit} novalidate>
    {#if mode === 'remove'}
      <p>
        This removes
        {project.containers.length === 1 ? 'its container' : `its ${project.containers.length} containers`}{project.venv
          ? ' and the Python packages in the volume'
          : ''}
        {#if project.venv}<span class="font-mono">{project.venv}</span>{/if}.
        Databases, addons and the image stay.
      </p>
      {#if project.in_container}
        <p class="text-fg-muted">The project still runs Odoo in a container: its next setup installs the packages again.</p>
      {/if}
    {:else}
      <p>
        This removes the project's containers and Python packages, builds the image for Odoo {project.odoo_major ?? ''}
        again without the cache (system packages are downloaded fresh), then installs the packages again. It can take several
        minutes. Databases and addons stay.
      </p>
      <p class="text-fg-muted">Other projects on the same Odoo version use the new image from their next start.</p>
    {/if}
    {#if working && mode === 'rebuild'}
      <p role="status">Rebuilding… Follow the steps in the jobs list.</p>
    {/if}
    {#if failure}<FriendlyError {failure} />{/if}
  </form>

  {#snippet footer()}
    <button type="button" class={button} onclick={onclose}>{working ? 'Close' : 'Cancel'}</button>
    <button type="submit" form={formId} class={mode === 'remove' ? danger : primary} disabled={working}>
      {#if mode === 'remove'}{working ? 'Removing…' : 'Remove'}{:else}{working ? 'Rebuilding…' : 'Rebuild'}{/if}
    </button>
  {/snippet}
</Modal>
