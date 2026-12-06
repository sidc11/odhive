<script lang="ts">
  // Finishing a feature after its merge: its branch is deleted only where
  // it is merged, its entry leaves odhive.toml, and its database is kept
  // unless the developer types its name to drop it.
  import type { FeatureInfo, Job } from '../api'
  import { filled } from '../buttons'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import type { Failure } from '../errors/friendly'
  import Modal from '../shell/Modal.svelte'
  import { hasStash, isJob, mergedState, repoName, type FeatureStore } from './features.svelte'

  let {
    project,
    feature,
    store,
    onclose,
    onstarted,
  }: {
    project: string
    feature: FeatureInfo
    store: Pick<FeatureStore, 'finish' | 'starting'>
    onclose: () => void
    onstarted: (job: Job) => void
  } = $props()

  const formId = 'finish-feature-form'
  let dropDatabase = $state(false)
  let confirm = $state('')
  let failure = $state<Failure | null>(null)

  const merged = $derived(mergedState(feature))
  const confirmed = $derived(!dropDatabase || confirm === feature.database)

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    if (!confirmed || store.starting) return
    failure = null
    const started = await store.finish(project, feature.name, {
      drop_database: dropDatabase,
      confirm: dropDatabase ? confirm : null,
    })
    if (!isJob(started)) {
      failure = started
      return
    }
    onstarted(started)
    onclose()
  }

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted aria-invalid:border-state-crashed disabled:opacity-50'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')
</script>

<Modal title="Finish {feature.name}" subtitle={project} {onclose} testid="finish-feature-dialog">
  <form id={formId} class="flex flex-col gap-4" onsubmit={submit} novalidate>
    <p class="text-sm">
      Deletes the branch <span class="font-mono">{feature.branch}</span> (with git branch --delete, only where it is merged
      into <span class="font-mono">{feature.base}</span>) and removes the feature from odhive.toml.
    </p>
    <ul class="flex flex-col gap-1 text-sm" aria-label="Repositories">
      {#each feature.repo_states as repo (repo.repo)}
        <li class="flex flex-wrap gap-2">
          <span class="font-mono" title={repo.repo}>{repoName(repo.repo)}</span>
          <span class="text-fg-muted">
            {!repo.branch_exists ? 'branch already gone' : repo.merged === true ? 'merged' : repo.merged === false ? 'not merged' : 'merged state unknown'}
          </span>
        </li>
      {/each}
    </ul>
    {#if merged.label === 'Not merged'}
      <p class="text-sm text-state-crashed" role="alert">
        Merge {feature.branch} into {feature.base} first: OdHive never deletes a branch that is not merged.
      </p>
    {/if}
    {#if hasStash(feature)}
      <p class="text-sm text-state-crashed" role="alert">
        OdHive still keeps stashed work of {feature.branch}. Switch to the feature to get it back first.
      </p>
    {/if}

    <label class="flex items-start gap-2 text-sm">
      <input type="checkbox" class="mt-0.5 accent-accent" bind:checked={dropDatabase} />
      <span>
        <span class="block font-medium">Also delete its database {feature.database}</span>
        <span class="block text-fg-muted">With its filestore. Without it the database is kept.</span>
      </span>
    </label>
    {#if dropDatabase}
      <div class="flex flex-col gap-1">
        <label for="finish-confirm" class="text-sm font-medium"
          >Type <span class="font-mono">{feature.database}</span> to confirm</label
        >
        <input
          id="finish-confirm"
          class="{input} font-mono"
          bind:value={confirm}
          autocomplete="off"
          spellcheck="false"
          aria-invalid={confirm !== '' && confirm !== feature.database}
        />
      </div>
    {/if}

    {#if failure}<FriendlyError {failure} {project} lead="Can't finish: " />{/if}
  </form>

  {#snippet footer()}
    <button type="button" class={button} onclick={onclose}>Cancel</button>
    <button type="submit" form={formId} class={dropDatabase ? danger : primary} disabled={!confirmed || store.starting}>
      {store.starting ? 'Starting…' : dropDatabase ? 'Finish and delete the database' : 'Finish, keep the database'}
    </button>
  {/snippet}
</Modal>
