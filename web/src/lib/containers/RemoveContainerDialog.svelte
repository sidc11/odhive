<script lang="ts">
  import type { ContainerView } from '../api'
  import { filled } from '../buttons'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { routeHref, router } from '../router.svelte'
  import Modal from '../shell/Modal.svelte'
  import type { ContainersStore } from './containers.svelte'

  let {
    store,
    container,
    onclose,
  }: { store: ContainersStore; container: ContainerView; onclose: () => void } = $props()

  const formId = 'remove-container-form'
  let keepData = $state(true)
  let confirm = $state('')
  const confirmed = $derived(keepData || confirm === container.name)
  const working = $derived(store.busy === container.name)

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    if (!confirmed || working) return
    if (await store.remove(container.name, keepData, keepData ? null : confirm)) onclose()
  }

  function open(event: MouseEvent, href: string): void {
    event.preventDefault()
    onclose()
    router.navigate(href)
  }

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted aria-invalid:border-state-crashed disabled:opacity-50'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')
</script>

<Modal title="Remove {container.name}" subtitle="OdHive PostgreSQL container" {onclose} testid="remove-container-dialog">
  <form id={formId} class="flex flex-col gap-4" onsubmit={submit} novalidate>
    <p class="text-sm">
      This stops and removes the container <span class="font-mono">odhive-pg-{container.name}</span>.
      {#if container.projects.length > 0}
        {container.projects.length === 1 ? 'Project' : 'Projects'}
        <strong>{container.projects.join(', ')}</strong>
        {container.projects.length === 1 ? 'uses' : 'use'} it and can't reach PostgreSQL until it is created again.
      {/if}
    </p>
    <label class="flex items-start gap-2 text-sm">
      <input type="checkbox" class="mt-0.5 accent-accent" bind:checked={keepData} disabled={working} />
      <span>
        <span class="block font-medium">Keep the data</span>
        <span class="block text-fg-muted">
          The databases stay in the volume <span class="font-mono">{container.volume}</span>. Creating {container.name} again
          with PostgreSQL {container.major ?? ''} picks them up.
        </span>
      </span>
    </label>
    {#if !keepData}
      <div class="rounded-md border border-state-crashed/50 px-3 py-2 text-sm" data-testid="remove-data-warning">
        <p class="font-medium">Every database in this container is deleted. This cannot be undone.</p>
        {#if container.projects.length > 0}
          <p class="mt-1 text-fg-muted">Back up what you need first:</p>
          <ul class="mt-1 flex flex-col gap-1">
            {#each container.projects as project (project)}
              {const href = $derived(routeHref({ name: 'databases', project }))}
              <li><a class="text-link underline underline-offset-2" {href} onclick={(e) => open(e, href)}>Back up the databases of {project}</a></li>
            {/each}
          </ul>
        {/if}
      </div>
      <div class="flex flex-col gap-1">
        <label for="container-confirm" class="text-sm font-medium"
          >Type <span class="font-mono">{container.name}</span> to confirm</label
        >
        <input
          id="container-confirm"
          class="{input} font-mono"
          bind:value={confirm}
          autocomplete="off"
          spellcheck="false"
          aria-invalid={confirm !== '' && confirm !== container.name}
          disabled={working}
        />
      </div>
    {/if}
    {#if store.failure}<FriendlyError failure={store.failure} />{/if}
  </form>

  {#snippet footer()}
    <button type="button" class={button} onclick={onclose}>Cancel</button>
    <button type="submit" form={formId} class={danger} disabled={!confirmed || working}>
      {working ? 'Removing…' : keepData ? 'Remove, keep the data' : 'Remove with the data'}
    </button>
  {/snippet}
</Modal>
