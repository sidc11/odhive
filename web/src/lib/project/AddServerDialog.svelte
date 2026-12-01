<script lang="ts">
  import { filled } from '../buttons'
  import type { Project } from '../api'
  import type { ApiClient } from '../api/client'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import type { Failure } from '../errors/friendly'
  import Modal from '../shell/Modal.svelte'
  import { defaultDb, portProblem, serverBody, serverDbProblem, serverNameProblem, type NewServer } from './server'

  let {
    project,
    api,
    onclose,
    onadded,
  }: {
    project: Project
    api: Pick<ApiClient, 'addInstance'>
    onclose: () => void
    /** Called with the project as it is now, after the server was added. */
    onadded: (project: Project) => void
  } = $props()

  let server = $state<NewServer>({ id: '', db: '', port: '' })
  let tried = $state(false)
  let sending = $state(false)
  let failure = $state<Failure | null>(null)
  let nameInput: HTMLInputElement | undefined = $state()

  const taken = $derived(project.instances.map((i) => i.id))
  const usedDbs = $derived(project.instances.map((i) => i.db))
  const id = $derived(server.id.trim())
  const nameProblem = $derived(serverNameProblem(id, taken))
  const dbProblem = $derived(nameProblem ? null : serverDbProblem(project.name, { ...server, id, db: server.db.trim() }, usedDbs))
  const httpProblem = $derived(portProblem(server.port.trim()))
  const shownName = $derived(tried || id !== '' ? nameProblem : null)
  const shownDb = $derived(tried || server.db.trim() !== '' ? dbProblem : null)
  const shownPort = $derived(tried || server.port.trim() !== '' ? httpProblem : null)

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    tried = true
    if (nameProblem || dbProblem || httpProblem) {
      document.querySelector<HTMLElement>('#add-server-form [aria-invalid="true"]')?.focus()
      return
    }
    sending = true
    failure = null
    try {
      const updated = await api.addInstance(
        project.name,
        serverBody({ id, db: server.db.trim(), port: server.port.trim() }),
      )
      onadded(updated)
      onclose()
    } catch (error) {
      failure = error instanceof Error ? error : String(error)
    } finally {
      sending = false
    }
  }

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted aria-invalid:border-state-crashed'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<Modal title="Add an Odoo server" subtitle={project.name} {onclose} testid="add-server-dialog">
  <form id="add-server-form" class="flex flex-col gap-4" onsubmit={submit} novalidate>
    <p class="text-sm text-fg-muted">
      It uses this project's Odoo, Python and modules, with its own database and port. Handy for a test or demo copy next to
      your main one.
    </p>

    <div class="flex flex-col gap-1">
      <label for="add-server-name" class="text-sm font-medium">Name</label>
      <input
        bind:this={nameInput}
        id="add-server-name"
        class="{input} font-mono"
        bind:value={server.id}
        placeholder="test"
        autocomplete="off"
        spellcheck="false"
        autocapitalize="off"
        aria-invalid={shownName !== null}
        aria-describedby={shownName ? 'add-server-name-problem' : undefined}
      />
      {#if shownName}
        <p id="add-server-name-problem" class="text-sm text-state-crashed">{shownName}</p>
      {/if}
    </div>

    <div class="flex flex-col gap-1">
      <label for="add-server-db" class="text-sm font-medium">Database</label>
      <input
        id="add-server-db"
        class="{input} font-mono"
        bind:value={server.db}
        placeholder={id !== '' && !nameProblem ? defaultDb(project.name, id) : 'Named after the server'}
        autocomplete="off"
        spellcheck="false"
        autocapitalize="off"
        aria-invalid={shownDb !== null}
        aria-describedby="add-server-db-help{shownDb ? ' add-server-db-problem' : ''}"
      />
      <p id="add-server-db-help" class="text-sm text-fg-muted">
        Leave it empty for <code class="font-mono">{project.name}_&lt;name&gt;</code>. It is created when the server first
        starts.
      </p>
      {#if shownDb}
        <p id="add-server-db-problem" class="text-sm text-state-crashed">{shownDb}</p>
      {/if}
    </div>

    <div class="flex flex-col gap-1">
      <label for="add-server-port" class="text-sm font-medium">Port</label>
      <input
        id="add-server-port"
        class="{input} font-mono"
        bind:value={server.port}
        inputmode="numeric"
        placeholder="Automatic"
        autocomplete="off"
        spellcheck="false"
        aria-invalid={shownPort !== null}
        aria-describedby="add-server-port-help{shownPort ? ' add-server-port-problem' : ''}"
      />
      <p id="add-server-port-help" class="text-sm text-fg-muted">Leave it empty to use a free port from 8069 at each start.</p>
      {#if shownPort}
        <p id="add-server-port-problem" class="text-sm text-state-crashed">{shownPort}</p>
      {/if}
    </div>

    {#if failure}
      <FriendlyError
        {failure}
        project={project.name}
        lead="Couldn't add it: "
        onrename={() => nameInput?.focus()}
      />
    {/if}
  </form>

  {#snippet footer()}
    <button type="button" class={button} onclick={onclose}>Cancel</button>
    <button type="submit" form="add-server-form" class={primary} disabled={sending}>
      {sending ? 'Adding…' : 'Add server'}
    </button>
  {/snippet}
</Modal>
