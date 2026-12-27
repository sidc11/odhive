<script lang="ts">
  // A project's features: the branch each repository is on, the running
  // feature job, and the list (branch, database, last used, merged state)
  // with Switch and Finish; New feature makes one.
  import { onMount } from 'svelte'
  import type { FeatureInfo, Job } from '../lib/api'
  import { filled } from '../lib/buttons'
  import FriendlyError from '../lib/errors/FriendlyError.svelte'
  import FeatureHeader from '../lib/features/FeatureHeader.svelte'
  import {
    featureJobStep,
    featureJobTitle,
    hasStash,
    mergedState,
    repoName,
    type FeatureDialogs,
    type FeatureStore,
    type Tone,
  } from '../lib/features/features.svelte'
  import FinishFeatureDialog from '../lib/features/FinishFeatureDialog.svelte'
  import NewFeatureDialog from '../lib/features/NewFeatureDialog.svelte'
  import { formatTime } from '../lib/format'
  import type { ProjectsStore } from '../lib/projects.svelte'
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import {
    featureDialogs as defaultDialogs,
    features as defaultStore,
    projects as defaultProjects,
  } from '../lib/stores'

  let {
    project,
    store = defaultStore,
    dialogs = defaultDialogs,
    projects = defaultProjects,
  }: {
    project: string
    store?: FeatureStore
    dialogs?: Pick<FeatureDialogs, 'showSwitch'>
    projects?: Pick<ProjectsStore, 'find'>
  } = $props()

  onMount(() => {
    void store.load(project)
  })

  const loaded = $derived(store.lists[project])
  const list = $derived(store.list(project))
  const info = $derived(projects.find(project))
  const job = $derived(store.active(project))

  // A job started elsewhere (CLI, another tab) is followed too.
  $effect(() => {
    const id = job?.id
    if (id !== undefined) void store.follow(project, id)
  })

  let creating = $state(false)
  let finishing = $state<FeatureInfo | null>(null)
  let lastFailure = $state<Job | null>(null)

  async function created(started: Job, name: string, switchAfter: boolean): Promise<void> {
    lastFailure = null
    const done = await store.follow(project, started.id)
    if (done?.state === 'failed') lastFailure = done
    else if (done?.state === 'succeeded' && switchAfter) dialogs.showSwitch(project, name)
  }

  async function finished(started: Job): Promise<void> {
    lastFailure = null
    const done = await store.follow(project, started.id)
    if (done?.state === 'failed') lastFailure = done
  }

  const TONE: Record<Tone, string> = {
    ok: 'bg-state-running',
    bad: 'bg-state-crashed',
    warn: 'bg-level-warning',
    muted: 'bg-state-stopped',
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const chip = 'inline-flex items-center gap-1 rounded-full border border-line px-2 text-xs whitespace-nowrap'
</script>

<div class="flex flex-col gap-1">
  <h1 class="text-2xl font-semibold tracking-tight">Features</h1>
  <p class="text-sm text-fg-muted">
    A feature is a git branch of {project}'s addons with its own database. Switching moves the branch and the database
    together and updates only the modules that changed.
  </p>
</div>

<FeatureHeader {project} {store} link={false} onswitch={(to) => dialogs.showSwitch(project, to)} />

{#if loaded === undefined || (loaded.status === 'loading' && !list)}
  <Skeleton label="Reading the repositories…" shape="cards" count={1} class="mt-4" />
{:else if loaded.status === 'error'}
  <FriendlyError failure={loaded.failure} {project} lead="Can't read the features: " class="mt-4" />
{:else if list}
  {#if list.repos.problems.length > 0}
    <ul class="mt-4 flex flex-col gap-1 text-sm" aria-label="Repository problems">
      {#each list.repos.problems as problem (problem.addons_path)}
        <li>
          <span class="font-mono break-all">{problem.addons_path}</span>:
          <span class="text-fg-muted">{problem.not_a_repo ? 'not inside a git repository' : problem.message}</span>
        </li>
      {/each}
    </ul>
  {/if}

  {#if list.repos.repos.length === 0}
    <p class="mt-4 text-sm text-fg-muted">
      No addons path of {project} is inside a git repository, so it has no features. Put your addons in a git repository
      to use them.
    </p>
  {:else}
    <div class="mt-4 flex flex-wrap items-center gap-2">
      <button type="button" class={primary} onclick={() => (creating = true)} disabled={!info || job !== undefined || store.starting}
        >New feature</button
      >
      {#if list.current != null}
        <button type="button" class={button} onclick={() => dialogs.showSwitch(project, null)} disabled={job !== undefined}
          >Back to the base branch</button
        >
      {/if}
    </div>
  {/if}

  {#if job}
    <p class="mt-3 text-sm" role="status" data-testid="feature-job">
      {featureJobTitle(job)}: {featureJobStep(job) ?? 'starting'}…
    </p>
  {/if}
  {#if lastFailure?.error}
    <FriendlyError failure={lastFailure.error} {project} lead="{featureJobTitle(lastFailure)} failed: " class="mt-3" />
  {/if}

  <section aria-label="Feature list" class="mt-4 rounded-lg border border-line bg-surface-raised">
    {#if list.features.length === 0}
      <p class="p-4 text-sm text-fg-muted">No features yet.</p>
    {:else}
      <ul class="divide-y divide-line">
        {#each list.features as feature (feature.name)}
          {const merged = $derived(mergedState(feature))}
          <li class="flex flex-wrap items-start gap-3 p-3" data-testid="feature-row" data-feature={feature.name}>
            <div class="flex min-w-0 flex-1 flex-col gap-1">
              <div class="flex flex-wrap items-center gap-2">
                <span class="font-medium">{feature.name}</span>
                {#if feature.current}<span class="{chip} border-accent">current</span>{/if}
                <span class={chip}><span class="size-1.5 rounded-full {TONE[merged.tone]}" aria-hidden="true"></span>{merged.label}</span>
                {#if hasStash(feature)}<span class={chip} title="OdHive keeps stashed work of this branch">stashed work</span>{/if}
              </div>
              <dl class="grid grid-cols-[auto_1fr] gap-x-3 text-xs">
                <dt class="text-fg-muted">Branch</dt>
                <dd class="font-mono break-all">{feature.branch} <span class="text-fg-muted">from {feature.base}</span></dd>
                <dt class="text-fg-muted">Database</dt>
                <dd class="font-mono break-all">{feature.database} <span class="text-fg-muted">on {feature.instance}</span></dd>
                <dt class="text-fg-muted">Last used</dt>
                <dd>{feature.last_used != null ? formatTime(feature.last_used) : 'never'}</dd>
                {#if feature.repo_states.length > 1}
                  <dt class="text-fg-muted">Repositories</dt>
                  <dd class="font-mono break-all">{feature.repo_states.map((repo) => repoName(repo.repo)).join(', ')}</dd>
                {/if}
              </dl>
              {#if feature.problem}<p class="text-xs text-state-crashed">{feature.problem}</p>{/if}
            </div>
            <div class="flex gap-2">
              <button
                type="button"
                class={small}
                disabled={feature.current || job !== undefined}
                onclick={() => dialogs.showSwitch(project, feature.name)}>Switch</button
              >
              <button
                type="button"
                class={small}
                disabled={feature.current || job !== undefined}
                title={feature.current ? 'Switch to another branch first' : undefined}
                onclick={() => (finishing = feature)}>Finish</button
              >
            </div>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  {#if creating && info}
    <NewFeatureDialog
      project={info}
      {list}
      {store}
      onclose={() => (creating = false)}
      oncreated={(started, name, switchAfter) => void created(started, name, switchAfter)}
    />
  {/if}
  {#if finishing}
    <FinishFeatureDialog
      {project}
      feature={finishing}
      {store}
      onclose={() => (finishing = null)}
      onstarted={(started) => void finished(started)}
    />
  {/if}
{/if}
