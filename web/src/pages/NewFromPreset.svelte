<script lang="ts">
  // "New project from preset…": paste a preset or choose its file, review
  // what the import would do on this computer, confirm, follow the job.
  // The preset comes from someone else: it is only ever shown as text.
  import { tick } from 'svelte'
  import type { Job } from '../lib/api'
  import type { ApiClient } from '../lib/api/client'
  import { failureOf } from '../lib/errors/friendly'
  import { filled } from '../lib/buttons'
  import FriendlyError from '../lib/errors/FriendlyError.svelte'
  import PresetReview from '../lib/preset/PresetReview.svelte'
  import { PresetImport } from '../lib/preset/presetImport.svelte'
  import { routeHref, router, type RepoPresetRef } from '../lib/router.svelte'
  import { api, jobs, projects } from '../lib/stores'
  import SetupProgress from '../lib/wizard/SetupProgress.svelte'

  let {
    flow = new PresetImport(api, jobs, projects),
    from,
    source = api,
  }: {
    flow?: PresetImport
    /** Start from a preset committed in one of a project's repositories. */
    from?: RepoPresetRef
    source?: Pick<ApiClient, 'repoPresets'>
  } = $props()

  // The repository's preset only fills the text: it is reviewed like any
  // other before anything runs.
  $effect(() => {
    if (!from) return
    const { project, repo } = from
    let current = true
    source.repoPresets(project).then(
      (list) => {
        if (!current) return
        const found = list[repo]
        if (found?.content != null) {
          flow.useText(found.content, `${found.repo_name}/${found.file} (project ${project})`)
        } else {
          flow.problem = found?.problem ?? `That repository preset of ${project} is no longer there.`
        }
      },
      (error: unknown) => {
        if (current) flow.problem = failureOf(error)
      },
    )
    return () => {
      current = false
    }
  })

  const phase = $derived(flow.phase)
  const job = $derived(flow.job)
  const reviewed = $derived('review' in phase ? phase.review : null)
  const busy = $derived(phase.name === 'reviewing' || phase.name === 'starting' || phase.name === 'importing')
  let tried = $state(false)
  let heading = $state<HTMLHeadingElement>()

  // Move focus to the review / progress heading when it appears.
  let shown = 'editing'
  $effect(() => {
    const key = phase.name
    if (key === shown) return
    shown = key
    if (key !== 'reviewing' && key !== 'starting') void tick().then(() => heading?.focus())
  })

  /** One line per import step the job reported so far. */
  function importLines(job: Job | undefined): string[] {
    const lines: string[] = []
    for (const step of job?.steps ?? []) {
      if (step.job !== 'import_preset') continue
      switch (step.step) {
        case 'python':
          lines.push(`Python ${step.version} · ${step.path}`)
          break
        case 'postgres_container':
          lines.push(
            `PostgreSQL ${step.major} container ${step.name} ${step.created ? 'created' : '(already there)'}`,
          )
          break
        case 'cloning':
          lines.push(`Cloning ${step.url} (branch ${step.branch})…`)
          break
        case 'cloned':
          lines.push(`Cloned ${step.name}`)
          break
        case 'project_created':
          lines.push(`Project ${step.name} created in ${step.folder}`)
          break
      }
    }
    return lines
  }

  const lines = $derived(importLines(job))
  const settingUp = $derived(job?.steps.some((step) => step.job === 'setup') ?? false)

  function submit(event: SubmitEvent): void {
    event.preventDefault()
    tried = true
    void flow.review()
  }

  async function pick(event: Event): Promise<void> {
    const input = event.currentTarget as HTMLInputElement
    const file = input.files?.[0]
    if (file) await flow.readFile(file)
    // Choosing the same file again reads it again.
    input.value = ''
  }

  function openProject(name: string): void {
    router.navigate(routeHref({ name: 'project', project: name }))
  }

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted disabled:opacity-50'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
</script>

<h1 class="text-2xl font-semibold tracking-tight">New project from preset</h1>
<p class="mt-1 text-sm text-fg-muted">
  A preset is a file a teammate exported from their project: Odoo version and edition, addons repositories, Python,
  PostgreSQL and Odoo settings. You see everything it would do before anything runs.
  <a href={routeHref({ name: 'new_project' })} class="text-link underline underline-offset-2" onclick={router.link}
    >Set up a project by hand instead</a
  >
</p>

<section class="mt-4 rounded-lg border border-line bg-surface-raised p-5 md:p-6" aria-labelledby="preset-heading">
  {#if phase.name === 'editing' || phase.name === 'reviewing'}
    <form class="flex flex-col gap-4" onsubmit={submit} novalidate>
      <h2 id="preset-heading" bind:this={heading} tabindex="-1" class="text-lg font-semibold tracking-tight">
        The preset
      </h2>
      <div class="flex flex-col gap-1.5">
        <label for="preset-file" class="text-sm font-medium">Choose the file</label>
        <input
          id="preset-file"
          type="file"
          accept=".toml,application/toml,text/plain"
          class="text-sm"
          disabled={busy}
          onchange={pick}
        />
        {#if flow.fileName}<p class="text-xs text-fg-muted">Read from {flow.fileName}</p>{/if}
      </div>
      <div class="flex flex-col gap-1.5">
        <label for="preset-text" class="text-sm font-medium">Or paste it</label>
        <textarea
          id="preset-text"
          class="{input} min-h-48 py-2 font-mono text-xs"
          spellcheck="false"
          autocomplete="off"
          placeholder="format = 1"
          disabled={busy}
          bind:value={flow.content}
        ></textarea>
      </div>
      <div class="flex flex-col gap-1.5">
        <label for="preset-name" class="text-sm font-medium">Project name</label>
        <input
          id="preset-name"
          class={input}
          autocomplete="off"
          spellcheck="false"
          placeholder="the name in the preset"
          disabled={busy}
          bind:value={flow.name}
        />
        <p class="text-xs text-fg-muted">Leave it empty to use the name the preset suggests.</p>
      </div>
      {#if tried && flow.reviewProblem}<p class="text-sm text-state-crashed" role="alert">{flow.reviewProblem}</p>{/if}
      {#if flow.problem}<FriendlyError failure={flow.problem} lead="Couldn't use this preset: " />{/if}
      <div class="flex flex-wrap gap-2 border-t border-line pt-4">
        <button type="submit" class={primary} disabled={busy}>
          {phase.name === 'reviewing' ? 'Reviewing…' : 'Review'}
        </button>
      </div>
    </form>
  {:else if reviewed}
    <h2 id="preset-heading" bind:this={heading} tabindex="-1" class="text-lg font-semibold tracking-tight">
      {#if phase.name === 'reviewed' || phase.name === 'starting'}
        Review: {reviewed.name}
      {:else if phase.name === 'importing'}
        Importing {reviewed.name}
      {:else if phase.name === 'done'}
        {reviewed.name} is ready
      {:else}
        The import of {reviewed.name} stopped
      {/if}
    </h2>

    {#if phase.name === 'reviewed' || phase.name === 'starting'}
      <div class="mt-3"><PresetReview review={reviewed} /></div>
      <label class="mt-4 flex items-start gap-2 text-sm">
        <input type="checkbox" class="mt-1 accent-accent" bind:checked={flow.setup} disabled={busy} />
        <span>Set up Python and install Odoo's packages at the end (you can do it later from the project page)</span>
      </label>
      <div class="mt-6 flex flex-wrap gap-2 border-t border-line pt-4">
        <button
          type="button"
          class={primary}
          disabled={busy || reviewed.blockers.length > 0}
          onclick={() => void flow.confirm()}>{phase.name === 'starting' ? 'Starting…' : 'Import'}</button
        >
        <button type="button" class={button} disabled={busy} onclick={() => flow.back()}>Back</button>
      </div>
    {:else}
      {#if lines.length > 0}
        <ol class="mt-3 flex flex-col gap-1 text-sm" aria-label="Import steps">
          {#each lines as line, i (i)}<li class="break-all">{line}</li>{/each}
        </ol>
      {:else if phase.name === 'importing'}
        <p class="mt-3 text-sm text-fg-muted" role="status">Starting…</p>
      {/if}
      {#if job && settingUp}
        <div class="mt-4"><SetupProgress {job} install={true} /></div>
      {/if}
      {#if phase.name === 'failed'}
        <FriendlyError failure={phase.failure} project={flow.project ?? undefined} class="mt-4" />
      {/if}
      <div class="mt-6 flex flex-wrap gap-2 border-t border-line pt-4">
        {#if phase.name === 'importing'}
          <button type="button" class={button} onclick={() => void flow.cancel()}>Cancel import</button>
        {:else if flow.project}
          {const made = $derived(flow.project)}
          <button type="button" class={primary} onclick={() => openProject(made)}>Open project</button>
          <a href="/" class={button} onclick={router.link}>Dashboard</a>
        {:else}
          <button type="button" class={primary} onclick={() => flow.back()}>Back to the preset</button>
        {/if}
      </div>
    {/if}
  {/if}
</section>
