<script lang="ts">
  // Switching a project to a feature (or back to its base branch): what the
  // switch does (branch, databases, uncommitted files, modules updated),
  // Stash / Commit first / Cancel when there is uncommitted work, an
  // optional snapshot, then the job's steps until it ends.
  import { onMount } from 'svelte'
  import type { Job, SwitchPreview } from '../api'
  import { filled } from '../buttons'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { failureOf, type Failure } from '../errors/friendly'
  import Modal from '../shell/Modal.svelte'
  import {
    dirtyLabel,
    featureJobStep,
    isJob,
    previewBlocker,
    previewDirty,
    repoName,
    switchSummary,
    updateText,
    type FeatureStore,
  } from './features.svelte'

  let {
    project,
    to,
    store,
    onclose,
  }: {
    project: string
    /** The feature; null = back to the current feature's base branch. */
    to: string | null
    store: Pick<FeatureStore, 'preview' | 'switch' | 'follow' | 'job' | 'active' | 'starting'>
    onclose: () => void
  } = $props()

  const formId = 'switch-feature-form'
  /** Files listed per repository before the rest is folded away. */
  const SHOWN_FILES = 20

  let preview = $state<SwitchPreview | null>(null)
  let previewFailure = $state<Failure | null>(null)
  let loading = $state(true)
  /** What to do with uncommitted work. */
  let work = $state<'stash' | 'commit'>('stash')
  let snapshot = $state(false)
  let failure = $state<Failure | null>(null)
  let jobId = $state<number | null>(null)
  let ended = $state<Job | null>(null)

  const job = $derived(jobId === null ? undefined : store.job(jobId))
  const running = $derived(job?.state === 'running' || (jobId !== null && ended === null))
  const dirty = $derived(preview ? previewDirty(preview) : 0)
  const blocker = $derived(preview ? previewBlocker(preview) : null)
  const busy = $derived(store.active(project))
  const canSwitch = $derived(
    preview !== null && blocker === null && !(dirty > 0 && work === 'commit') && jobId === null && !store.starting && !busy,
  )
  const title = $derived(to === null ? 'Back to the base branch' : `Switch to ${to}`)

  async function load(): Promise<void> {
    loading = true
    previewFailure = null
    try {
      preview = await store.preview(project, to)
    } catch (error) {
      preview = null
      previewFailure = failureOf(error)
    } finally {
      loading = false
    }
  }

  onMount(() => {
    void load()
  })

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    if (!canSwitch) return
    failure = null
    const started = await store.switch(project, { to, stash: dirty > 0 && work === 'stash', snapshot })
    if (!isJob(started)) {
      failure = started
      return
    }
    jobId = started.id
    const done = await store.follow(project, started.id)
    ended = done ?? started
    if (done?.state === 'failed' && done.error) failure = done.error
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<Modal {title} subtitle={project} {onclose} testid="switch-feature-dialog">
  <form id={formId} class="flex flex-col gap-4" onsubmit={submit} novalidate>
    {#if loading && !preview}
      <p class="text-sm text-fg-muted">Reading the repositories…</p>
    {:else if previewFailure}
      <FriendlyError failure={previewFailure} {project} lead="Can't switch: " />
    {:else if preview}
      <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm" data-testid="switch-summary">
        <dt class="text-fg-muted">Branch</dt>
        <dd class="font-mono break-all">{preview.branch}</dd>
        <dt class="text-fg-muted">Database</dt>
        <dd>
          <span class="font-mono break-all">{preview.database}</span>
          <span class="text-fg-muted">for {preview.instance}</span>
          {#if preview.left_database !== preview.database}
            <span class="block text-xs text-fg-muted"
              >leaving <span class="font-mono">{preview.left_database}</span> as it is</span
            >
          {/if}
        </dd>
      </dl>

      <section aria-label="Modules to update" class="flex flex-col gap-1">
        <h3 class="text-sm font-medium">Modules</h3>
        <p class="text-sm text-fg-muted" data-testid="switch-update">{updateText(preview.update)}</p>
        {#if preview.modules.length > preview.update.length && !(preview.update.length === 1 && preview.update[0] === 'all')}
          <p class="text-xs text-fg-muted">
            Also changed (gone on {preview.branch}, so not updated): {preview.modules
              .filter((name) => !preview?.update.includes(name))
              .join(', ')}
          </p>
        {/if}
        <p class="text-xs text-fg-muted">Every running instance of {project} stops and starts again on the new code.</p>
      </section>

      {#if dirty > 0}
        <section aria-label="Uncommitted work" class="flex flex-col gap-2 rounded-md border border-level-warning/60 px-3 py-2">
          <h3 class="text-sm font-medium">
            {dirty === 1 ? '1 uncommitted file' : `${dirty} uncommitted files`}
          </h3>
          {#each preview.repos.filter((repo) => repo.dirty_total > 0) as repo (repo.repo)}
            <div class="flex flex-col gap-1" data-testid="dirty-repo">
              <p class="text-xs text-fg-muted">
                <span class="font-mono" title={repo.repo}>{repoName(repo.repo)}</span> on
                <span class="font-mono">{repo.from}</span>
              </p>
              <ul class="flex flex-col gap-0.5">
                {#each repo.dirty.slice(0, SHOWN_FILES) as file (file.path)}
                  <li class="flex gap-2 text-xs">
                    <span class="w-20 shrink-0 text-fg-muted">{dirtyLabel(file)}</span>
                    <span class="font-mono break-all">{file.path}</span>
                  </li>
                {/each}
              </ul>
              {#if repo.dirty_total > SHOWN_FILES}
                <p class="text-xs text-fg-muted">and {repo.dirty_total - SHOWN_FILES} more</p>
              {/if}
            </div>
          {/each}
          {#if blocker}
            <p class="text-sm text-state-crashed" role="alert">{blocker}</p>
          {:else}
            <fieldset class="flex flex-col gap-2" disabled={jobId !== null}>
              <legend class="sr-only">What to do with it</legend>
              <label class="flex items-start gap-2 text-sm">
                <input type="radio" class="mt-0.5 accent-accent" name="work" value="stash" bind:group={work} />
                <span>
                  <span class="block font-medium">Stash it</span>
                  <span class="block text-fg-muted"
                    >OdHive puts it aside with git stash and applies it again when you come back to this branch. Nothing is
                    lost.</span
                  >
                </span>
              </label>
              <label class="flex items-start gap-2 text-sm">
                <input type="radio" class="mt-0.5 accent-accent" name="work" value="commit" bind:group={work} />
                <span>
                  <span class="block font-medium">Commit first</span>
                  <span class="block text-fg-muted">Commit in your editor or terminal, then check again.</span>
                </span>
              </label>
            </fieldset>
          {/if}
        </section>
      {/if}

      {#each preview.repos.filter((repo) => repo.stash_waiting) as repo (repo.repo)}
        <p class="text-xs text-fg-muted">
          Work you left on {preview.branch} in <span class="font-mono">{repoName(repo.repo)}</span> is put back after the switch.
        </p>
      {/each}

      <label class="flex items-start gap-2 text-sm">
        <input type="checkbox" class="mt-0.5 accent-accent" bind:checked={snapshot} disabled={jobId !== null} />
        <span>
          <span class="block font-medium">Take a snapshot of {preview.left_database} first</span>
          <span class="block text-fg-muted">Restore it from the Databases page if you need it back.</span>
        </span>
      </label>
    {/if}

    {#if busy && jobId === null}
      <p class="text-sm text-fg-muted" role="status">Another feature job of {project} is running; wait for it to end.</p>
    {/if}

    {#if jobId !== null}
      <div class="flex flex-col gap-1 rounded-md border border-line px-3 py-2" role="status" data-testid="switch-progress">
        {#if running}
          <p class="text-sm font-medium">{job ? (featureJobStep(job) ?? 'Starting…') : 'Starting…'}</p>
        {:else if ended?.state === 'succeeded'}
          {#each switchSummary(ended) as line, i (i)}
            <p class="text-sm {i === 0 ? 'font-medium' : 'text-fg-muted'}">{line}</p>
          {/each}
        {:else if ended}
          <p class="text-sm font-medium">The switch did not go through; {project} was put back as it was.</p>
        {/if}
      </div>
    {/if}

    {#if failure}<FriendlyError {failure} {project} />{/if}
  </form>

  {#snippet footer()}
    {#if ended}
      <button type="button" class={primary} onclick={onclose} data-autofocus>Close</button>
    {:else}
      <button type="button" class={button} onclick={onclose} disabled={running}>Cancel</button>
      {#if dirty > 0 && work === 'commit' && jobId === null}
        <button type="button" class={button} onclick={() => void load()} disabled={loading}>Check again</button>
      {/if}
      <button type="submit" form={formId} class={primary} disabled={!canSwitch}>
        {running ? 'Switching…' : dirty > 0 && work === 'stash' ? 'Stash and switch' : 'Switch'}
      </button>
    {/if}
  {/snippet}
</Modal>
