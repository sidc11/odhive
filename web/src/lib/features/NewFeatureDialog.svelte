<script lang="ts">
  // New feature: its name, the base branch it starts from, the instance
  // that runs it, the repositories that get the branch, and how its
  // database starts (a client-safe copy of the instance's database, or
  // empty). The job is followed by the Features page.
  import type { Job, Project } from '../api'
  import { filled } from '../buttons'
  import SafetyChoice from '../databases/SafetyChoice.svelte'
  import type { SafetyChoice as Choice } from '../databases/safety'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import type { Failure } from '../errors/friendly'
  import Modal from '../shell/Modal.svelte'
  import { instanceState, isUp } from '../status'
  import {
    branchProblem,
    currentFeature,
    defaultBranch,
    featureDatabase,
    featureNameProblem,
    isJob,
    type FeatureStore,
  } from './features.svelte'
  import type { FeatureList } from '../api'

  let {
    project,
    list,
    store,
    onclose,
    oncreated,
  }: {
    project: Project
    list: FeatureList
    store: Pick<FeatureStore, 'create' | 'starting'>
    onclose: () => void
    /** The job started; `switchAfter` = switch to the feature once it is made. */
    oncreated: (job: Job, name: string, switchAfter: boolean) => void
  } = $props()

  const formId = 'new-feature-form'

  // The first repository's branches; a feature's own branches are left out
  // of the bases offered first, but any branch can be typed.
  // svelte-ignore state_referenced_locally
  const firstRepo = list.repos.repos[0]
  // svelte-ignore state_referenced_locally
  const featureBranches = new Set(list.features.map((feature) => feature.branch))
  const bases = (firstRepo?.branches ?? []).filter((branch) => !featureBranches.has(branch))
  // svelte-ignore state_referenced_locally
  const startBase = currentFeature(list)?.base ?? firstRepo?.branch ?? bases[0] ?? ''

  let name = $state('')
  let base = $state(startBase)
  let branch = $state('')
  // svelte-ignore state_referenced_locally
  let instance = $state(project.instances[0]?.id ?? '')
  // svelte-ignore state_referenced_locally
  let repos = $state<string[]>(project.addons_paths.slice(0, 1))
  let copy = $state(true)
  let safety = $state<Choice>('neutralize')
  let stopInstances = $state(true)
  let switchAfter = $state(true)
  let tried = $state(false)
  let failure = $state<Failure | null>(null)

  const view = $derived(project.instances.find((candidate) => candidate.id === instance))
  const source = $derived(view?.db ?? '')
  const database = $derived(name === '' || source === '' ? '' : featureDatabase(source, name))
  const sourceInUse = $derived(
    project.instances.some((candidate) => candidate.db === source && isUp(instanceState(candidate))),
  )
  const nameError = $derived(featureNameProblem(name))
  const baseError = $derived(base.trim() === '' ? 'Choose the branch it starts from.' : branchProblem(base.trim()))
  const branchError = $derived(branch.trim() === '' ? null : branchProblem(branch.trim()))
  const reposError = $derived(repos.length === 0 ? 'Choose at least one repository.' : null)
  const valid = $derived(!nameError && !baseError && !branchError && !reposError && instance !== '')

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    tried = true
    if (!valid || store.starting) return
    failure = null
    const started = await store.create(project.name, {
      name,
      base: base.trim(),
      branch: branch.trim() === '' ? null : branch.trim(),
      instance,
      repos,
      database: copy ? { kind: 'copy', safety: safety === 'none' ? 'neutralize' : safety } : { kind: 'empty' },
      stop_instances: copy && stopInstances,
    })
    if (!isJob(started)) {
      failure = started
      return
    }
    oncreated(started, name, switchAfter)
    onclose()
  }

  function toggleRepo(path: string, on: boolean): void {
    repos = on ? [...repos, path] : repos.filter((candidate) => candidate !== path)
  }

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted aria-invalid:border-state-crashed disabled:opacity-50'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const check = 'mt-0.5 accent-accent'
</script>

<Modal title="New feature" subtitle={project.name} {onclose} testid="new-feature-dialog">
  <form id={formId} class="flex flex-col gap-4" onsubmit={submit} novalidate>
    <div class="flex flex-col gap-1">
      <label for="feature-name" class="text-sm font-medium">Name</label>
      <input
        id="feature-name"
        class="{input} font-mono"
        bind:value={name}
        placeholder="invoice-qr"
        maxlength={40}
        autocomplete="off"
        spellcheck="false"
        aria-invalid={tried && nameError !== null}
        aria-describedby="feature-name-help"
      />
      <p id="feature-name-help" class="text-xs {tried && nameError ? 'text-state-crashed' : 'text-fg-muted'}">
        {tried && nameError ? nameError : 'Lower-case letters, digits, - and _.'}
      </p>
    </div>

    <div class="flex flex-col gap-1">
      <label for="feature-base" class="text-sm font-medium">Starts from</label>
      <input
        id="feature-base"
        class="{input} font-mono"
        bind:value={base}
        list="feature-bases"
        autocomplete="off"
        spellcheck="false"
        aria-invalid={tried && baseError !== null}
      />
      <datalist id="feature-bases">
        {#each bases as candidate (candidate)}<option value={candidate}></option>{/each}
      </datalist>
      <p class="text-xs {tried && baseError ? 'text-state-crashed' : 'text-fg-muted'}">
        {tried && baseError ? baseError : 'The branch it is made from and merged back into, e.g. 19.0 or main.'}
      </p>
    </div>

    <div class="flex flex-col gap-1">
      <label for="feature-branch" class="text-sm font-medium">Branch</label>
      <input
        id="feature-branch"
        class="{input} font-mono"
        bind:value={branch}
        placeholder={defaultBranch(name || '<name>')}
        autocomplete="off"
        spellcheck="false"
        aria-invalid={branchError !== null}
      />
      {#if branchError}<p class="text-xs text-state-crashed">{branchError}</p>{/if}
    </div>

    {#if project.instances.length > 1}
      <div class="flex flex-col gap-1">
        <label for="feature-instance" class="text-sm font-medium">Runs on</label>
        <select id="feature-instance" class={input} bind:value={instance}>
          {#each project.instances as candidate (candidate.id)}
            <option value={candidate.id}>{candidate.id} ({candidate.db})</option>
          {/each}
        </select>
      </div>
    {/if}

    {#if project.addons_paths.length > 1}
      <fieldset class="flex flex-col gap-1">
        <legend class="mb-1 text-sm font-medium">Repositories that get the branch</legend>
        {#each project.addons_paths as path (path)}
          <label class="flex items-start gap-2 text-sm">
            <input type="checkbox" class={check} checked={repos.includes(path)} onchange={(e) => toggleRepo(path, e.currentTarget.checked)} />
            <span class="font-mono break-all">{path}</span>
          </label>
        {/each}
        {#if tried && reposError}<p class="text-xs text-state-crashed">{reposError}</p>{/if}
      </fieldset>
    {/if}

    <fieldset class="flex flex-col gap-2">
      <legend class="mb-1 text-sm font-medium">Its database{database ? ` ${database}` : ''}</legend>
      <label class="flex items-start gap-2 text-sm">
        <input type="radio" name="feature-db" class={check} value={true} bind:group={copy} />
        <span>
          <span class="block font-medium">Copy {source || 'the instance’s database'}</span>
          <span class="block text-fg-muted">Neutralized, and never less safe than the database it copies.</span>
        </span>
      </label>
      <label class="flex items-start gap-2 text-sm">
        <input type="radio" name="feature-db" class={check} value={false} bind:group={copy} />
        <span>
          <span class="block font-medium">Empty</span>
          <span class="block text-fg-muted">Create it later from the Databases page under this name.</span>
        </span>
      </label>
    </fieldset>

    {#if copy}
      <SafetyChoice bind:choice={safety} offerNone={false} />
      {#if sourceInUse}
        <label class="flex items-start gap-2 text-sm">
          <input type="checkbox" class={check} bind:checked={stopInstances} />
          <span>
            <span class="block font-medium">Stop the instances on {source} while it is copied</span>
            <span class="block text-fg-muted">They start again afterwards. Without it the copy is refused.</span>
          </span>
        </label>
      {/if}
    {/if}

    <label class="flex items-start gap-2 text-sm">
      <input type="checkbox" class={check} bind:checked={switchAfter} />
      <span class="font-medium">Switch to it once it is made</span>
    </label>

    {#if failure}<FriendlyError {failure} project={project.name} lead="Can't make the feature: " />{/if}
  </form>

  {#snippet footer()}
    <button type="button" class={button} onclick={onclose}>Cancel</button>
    <button type="submit" form={formId} class={primary} disabled={store.starting}>
      {store.starting ? 'Starting…' : 'Make feature'}
    </button>
  {/snippet}
</Modal>
