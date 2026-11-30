<script lang="ts">
  import { filled } from '../buttons'
  import type { ModuleEntry } from '../api'
  import { ApiRequestError, type ApiClient } from '../api/client'
  import type { InstanceActions } from '../actions.svelte'
  import type { ProjectsStore } from '../projects.svelte'
  import Modal from '../shell/Modal.svelte'
  import { instanceState, isUp } from '../status'
  import { modulesProblem, parseModules, pickSuggestion, rememberedModules, rememberModules, suggestions } from './modules'
  import type { UpdateTarget } from './update.svelte'

  let {
    server,
    onclose,
    api,
    projects,
    actions,
  }: {
    server: UpdateTarget
    onclose: () => void
    api: Pick<ApiClient, 'projectModules'>
    projects: Pick<ProjectsStore, 'find'>
    actions: Pick<InstanceActions, 'run' | 'busy'>
  } = $props()

  // One dialog per target (keyed by the caller).
  // svelte-ignore state_referenced_locally
  let text = $state(rememberedModules(server.project, server.instance))
  let known = $state<ModuleEntry[] | null>(null)
  let loadError = $state<string | null>(null)
  let tried = $state(false)
  let input: HTMLInputElement | undefined = $state()

  // svelte-ignore state_referenced_locally
  void api.projectModules(server.project).then(
    (list) => (known = list.modules),
    (error: unknown) => (loadError = error instanceof ApiRequestError ? error.message : String(error)),
  )

  const project = $derived(projects.find(server.project))
  const view = $derived(project?.instances.find((i) => i.id === server.instance))
  const several = $derived((project?.instances.length ?? 0) > 1)
  const up = $derived(view ? isUp(instanceState(view)) : false)
  const names = $derived(parseModules(text))
  const problem = $derived(modulesProblem(names, known))
  const offered = $derived(known ? suggestions(text, known) : [])
  const busy = $derived(actions.busy(server.project, server.instance))
  const shownProblem = $derived(tried || (text.trim() !== '' && known !== null) ? problem : null)

  function pick(name: string): void {
    text = pickSuggestion(text, name)
    input?.focus()
  }

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    tried = true
    if (problem) {
      input?.focus()
      return
    }
    if (await actions.run('update', server.project, server.instance, names)) {
      rememberModules(server.project, server.instance, text)
      onclose()
    }
  }

  const formId = 'update-module-form'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<Modal
  title="Update modules"
  subtitle={several ? `${server.project} · Odoo server ${server.instance}` : server.project}
  {onclose}
  testid="update-dialog"
>
  <form id={formId} class="flex flex-col gap-3" onsubmit={submit} novalidate>
    <div class="flex flex-col gap-1">
      <label for="update-modules" class="text-sm font-medium">Modules to update</label>
      <input
        bind:this={input}
        id="update-modules"
        class="min-h-9 w-full rounded-md border border-line bg-surface px-3 font-mono text-sm placeholder:text-fg-muted aria-invalid:border-state-crashed"
        bind:value={text}
        placeholder="my_module, sale"
        autocomplete="off"
        spellcheck="false"
        autocapitalize="off"
        aria-invalid={shownProblem !== null}
        aria-describedby="update-modules-help{shownProblem ? ' update-modules-problem' : ''}"
      />
      <p id="update-modules-help" class="text-sm text-fg-muted">
        Technical names, separated by commas. Odoo {up ? 'restarts' : 'starts'} and updates them, so changed views and data
        are loaded (<code class="font-mono">-u</code>).
      </p>
      {#if shownProblem}
        <p id="update-modules-problem" class="text-sm text-state-crashed">{shownProblem}</p>
      {/if}
    </div>

    {#if loadError}
      <p class="text-sm text-fg-muted">The module list couldn't be read ({loadError}); type the names.</p>
    {:else if known === null}
      <p class="text-sm text-fg-muted">Reading the modules…</p>
    {:else if offered.length > 0}
      <div class="flex flex-col gap-1">
        <p id="update-suggestions-label" class="text-xs text-fg-muted">
          {text.trim() === '' || /[\s,]$/.test(text) ? "This project's modules" : 'Matching modules'}
        </p>
        <ul class="flex flex-wrap gap-1" aria-labelledby="update-suggestions-label" data-testid="update-suggestions">
          {#each offered as module (module.name)}
            <li>
              <button
                type="button"
                class="inline-flex min-h-8 items-center rounded-md border border-line px-2 font-mono text-xs hover:bg-surface-sunken"
                aria-label="Add {module.name}"
                onclick={() => pick(module.name)}>{module.name}</button
              >
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </form>

  {#snippet footer()}
    <button type="button" class={button} onclick={onclose}>Cancel</button>
    <button type="submit" form={formId} class={primary} disabled={busy !== undefined}>
      {busy === 'update' ? 'Updating…' : up ? 'Update and restart' : 'Start and update'}
    </button>
  {/snippet}
</Modal>
