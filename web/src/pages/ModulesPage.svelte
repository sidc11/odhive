<script lang="ts">
  import { onMount } from 'svelte'
  import type { DependencyNode, InstanceView } from '../lib/api'
  import { advanced as defaultAdvanced, type AdvancedStore } from '../lib/advanced/advanced.svelte'
  import AdvancedToggle from '../lib/advanced/AdvancedToggle.svelte'
  import {
    actionFor,
    appsUrl,
    autoInstallText,
    defaultSource,
    MAX_FILTER_CHARS,
    ModuleBrowser,
    problemText,
    SOURCE_FILTERS,
    sourceLabel,
    STATE_FILTERS,
    stateChip,
    type ChipTone,
    type ModulesApi,
    type SourceFilter,
    type StateFilter,
  } from '../lib/modules/modules.svelte'
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import { instancePort, instanceState } from '../lib/status'
  import { api as defaultApi, projects } from '../lib/stores'

  let {
    project,
    api = defaultApi,
    advanced = defaultAdvanced,
    instances,
  }: {
    project: string
    api?: ModulesApi
    advanced?: AdvancedStore
    /** The project's Odoo servers; read from the project list when not given. */
    instances?: InstanceView[]
  } = $props()

  // The page is keyed by project (App.svelte), so one browser per mount.
  // svelte-ignore state_referenced_locally
  const browser = new ModuleBrowser(api, project, { source: defaultSource(advanced.shown('modules')) })

  onMount(() => {
    void browser.load()
    return () => browser.dispose()
  })

  const servers = $derived(instances ?? projects.find(project)?.instances ?? [])
  const info = $derived(browser.list.status === 'ready' ? browser.list.value : null)
  const open = $derived(browser.detail?.status === 'ready' ? browser.detail.value : null)
  let copied = $state(false)

  function server(id: string): InstanceView | undefined {
    return servers.find((view) => view.id === id)
  }

  function runningPort(id: string): number | null {
    const view = server(id)
    if (!view) return null
    const state = instanceState(view)
    return state === 'running' || state === 'external' ? instancePort(view) : null
  }

  async function copyPath(path: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(path)
      copied = true
      setTimeout(() => (copied = false), 1500)
    } catch {
      browser.error = 'Could not copy: the browser refused the clipboard.'
    }
  }

  const DOT: Record<ChipTone, string> = {
    ok: 'bg-state-running',
    warn: 'bg-level-warning',
    pending: 'bg-state-starting',
    muted: 'bg-state-stopped',
    bad: 'bg-state-crashed',
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const select = 'rounded-md border border-line bg-surface px-2 py-1.5 text-sm'
  const chip = 'inline-flex items-center gap-1 rounded-full border border-line px-2 text-xs whitespace-nowrap'
</script>

{#snippet stateBadge(database: string, tone: ChipTone, label: string, title: string)}
  <span class={chip} title="{database}: {title}">
    <span class="size-1.5 rounded-full {DOT[tone]}" aria-hidden="true"></span>
    {#if info && info.databases.length > 1}<span class="text-fg-muted">{database}</span>{/if}
    {label}
  </span>
{/snippet}

{#snippet tree(node: DependencyNode)}
  <li>
    <span class="font-mono">{node.name}</span>
    {#if node.problem}<span class="text-state-crashed"> — {problemText(node.problem)}</span>{/if}
    {#if node.cycle}<span class="text-state-crashed"> — cycle</span>{/if}
    {#if node.repeated}<span class="text-fg-muted"> (shown above)</span>{/if}
    {#if node.depends && node.depends.length > 0}
      <ul class="ml-4 border-l border-line pl-3">
        {#each node.depends as child, i (i)}
          {@render tree(child)}
        {/each}
      </ul>
    {/if}
  </li>
{/snippet}

<div class="flex flex-col gap-1">
  <h1 class="text-2xl font-semibold tracking-tight">Modules</h1>
  <p class="text-sm text-fg-muted">
    Every module this project's Odoo can load — your addons, Odoo's and Enterprise's — with its state in each database.
  </p>
</div>

<div class="mt-3">
  <AdvancedToggle section="modules" {advanced} label="Show Odoo and Enterprise modules by default" />
</div>

<section aria-label="Filters" class="mt-4 flex flex-wrap items-center gap-2 rounded-lg border border-line bg-surface-raised p-3">
  <label class="sr-only" for="module-search">Search modules</label>
  <input
    id="module-search"
    type="search"
    placeholder="Search name or summary"
    maxlength={MAX_FILTER_CHARS}
    class="min-w-48 flex-1 rounded-md border border-line bg-surface px-2 py-1.5 text-sm"
    value={browser.query}
    oninput={(event) => browser.search(event.currentTarget.value)}
  />
  <label class="sr-only" for="module-source">Source</label>
  <select
    id="module-source"
    class={select}
    value={browser.source}
    onchange={(event) => void browser.setSource(event.currentTarget.value as SourceFilter)}
  >
    {#each SOURCE_FILTERS as option (option.value)}
      <option value={option.value}>{option.label}</option>
    {/each}
  </select>
  <label class="sr-only" for="module-state">State</label>
  <select
    id="module-state"
    class={select}
    value={browser.stateFilter}
    onchange={(event) => void browser.setState(event.currentTarget.value as StateFilter)}
  >
    {#each STATE_FILTERS as option (option.value)}
      <option value={option.value}>{option.label}</option>
    {/each}
  </select>
  <label class="sr-only" for="module-category">Category</label>
  <select
    id="module-category"
    class="{select} max-w-56"
    value={browser.category}
    onchange={(event) => void browser.setCategory(event.currentTarget.value)}
  >
    <option value="">Any category</option>
    {#each info?.categories ?? [] as category (category)}
      <option value={category}>{category}</option>
    {/each}
  </select>
  {#if info && info.databases.length > 1}
    <label class="sr-only" for="module-database">Database</label>
    <select
      id="module-database"
      class={select}
      value={browser.database}
      onchange={(event) => void browser.setDatabase(event.currentTarget.value)}
    >
      <option value="">All databases</option>
      {#each info.databases as database (database.name)}
        <option value={database.name}>{database.name}</option>
      {/each}
    </select>
  {/if}
  {#if browser.filtered || browser.query !== ''}
    <button type="button" class={small} onclick={() => void browser.clearFilters()}>Clear filters</button>
  {/if}
  <button type="button" class={small} onclick={() => void browser.reload()}>Reload</button>
</section>

{#if info}
  {#each info.databases.filter((database) => database.error) as database (database.name)}
    <p class="mt-2 text-sm text-fg-muted" role="status">
      States of <span class="font-mono">{database.name}</span> not shown: {database.error}
    </p>
  {/each}
  {#if info.databases.length === 0}
    <p class="mt-2 text-sm text-fg-muted">No Odoo server of this project names a database yet, so no states are shown.</p>
  {/if}
  {#if info.cycles.length > 0}
    <p class="mt-2 text-sm text-state-crashed" role="alert">
      Dependency {info.cycles.length === 1 ? 'cycle' : 'cycles'}: {info.cycles.map((cycle) => cycle.join(' → ')).join('; ')}
    </p>
  {/if}
{/if}

<div class="mt-4 grid min-h-[28rem] gap-4 lg:grid-cols-[minmax(20rem,2fr)_3fr]">
  <section aria-label="Module list" class="flex min-w-0 flex-col rounded-lg border border-line bg-surface-raised">
    {#if browser.list.status === 'loading'}
      <Skeleton label="Loading modules…" shape="rows" class="p-3" />
    {:else if browser.list.status === 'error'}
      <div class="flex flex-col items-start gap-3 p-3">
        <p class="text-sm text-state-crashed" role="alert">{browser.list.message}</p>
        <button type="button" class={button} onclick={() => void browser.load()}>Try again</button>
      </div>
    {:else if info}
      <p class="border-b border-line px-3 py-2 text-xs text-fg-muted tabular-nums" data-testid="module-count">
        {info.modules.length} of {info.total} {info.total === 1 ? 'module' : 'modules'}
      </p>
      {#if info.modules.length === 0}
        <p class="p-3 text-sm text-fg-muted">
          {#if info.total === 0}
            No module found in this project's addons path.
          {:else if browser.source === 'custom' && !browser.query && browser.category === '' && browser.stateFilter === 'all'}
            No custom module yet. Choose “All sources” to see Odoo's.
          {:else}
            No module matches.
          {/if}
        </p>
      {:else}
        <ul class="flex flex-col divide-y divide-line overflow-y-auto">
          {#each info.modules as module (module.technical_name)}
            <li>
              <button
                type="button"
                class="flex w-full flex-col gap-1 px-3 py-2 text-left hover:bg-surface-sunken aria-[current=true]:bg-surface-sunken"
                aria-current={browser.selected === module.technical_name ? 'true' : undefined}
                onclick={() => void browser.select(module.technical_name)}
              >
                <span class="flex items-baseline gap-2">
                  <span class="min-w-0 flex-1 truncate text-sm font-medium">{module.name}</span>
                  <span class="shrink-0 font-mono text-xs text-fg-muted">{module.technical_name}</span>
                </span>
                {#if module.summary}
                  <span class="truncate text-xs text-fg-muted">{module.summary}</span>
                {/if}
                <span class="flex flex-wrap items-center gap-1">
                  <span class="{chip} text-fg-muted">{sourceLabel(module.source)}</span>
                  {#if module.application}<span class="{chip} text-fg-muted">App</span>{/if}
                  {#if module.error}
                    <span class="{chip} text-state-crashed" title={module.error}>manifest error</span>
                  {:else if module.problems || module.in_cycle}
                    <span class="{chip} text-state-crashed">{module.in_cycle ? 'cycle' : 'dependency problem'}</span>
                  {/if}
                  {#each info.databases.filter((database) => !database.error) as database (database.name)}
                    {const shown = $derived(stateChip(module.states[database.name]))}
                    {@render stateBadge(database.name, shown.tone, shown.label, shown.title)}
                  {/each}
                </span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </section>

  <section aria-label="Module" class="flex min-w-0 flex-col rounded-lg border border-line bg-surface-raised">
    {#if browser.detail === null}
      <p class="p-4 text-sm text-fg-muted">Choose a module to see its manifest, dependencies and states.</p>
    {:else if browser.detail.status === 'loading'}
      <Skeleton label="Loading the module…" shape="lines" class="p-4" />
    {:else if browser.detail.status === 'error'}
      <p class="p-4 text-sm text-state-crashed" role="alert">{browser.detail.message}</p>
    {:else if open}
      {const module = $derived(open.module)}
      {const manifest = $derived(module.manifest)}
      <header class="flex flex-col gap-2 border-b border-line p-4">
        <div class="flex items-start gap-2">
          <div class="min-w-0 flex-1">
            <h2 class="text-lg font-semibold tracking-tight break-words">{manifest?.name ?? module.technical_name}</h2>
            <p class="font-mono text-xs text-fg-muted">{module.technical_name}</p>
          </div>
          <button type="button" class={small} onclick={() => browser.close()}>Close</button>
        </div>
        {#if manifest?.summary}<p class="text-sm">{manifest.summary}</p>{/if}
        <div class="flex flex-wrap gap-2">
          <button type="button" class={small} onclick={() => void browser.openManifest(module)}>Open manifest in the editor</button>
          <button type="button" class={small} onclick={() => void copyPath(module.path)} aria-live="polite"
            >{copied ? 'Copied' : 'Copy folder path'}</button
          >
        </div>
      </header>

      {#if browser.error}
        <p class="mx-4 mt-3 text-sm text-state-crashed" role="alert">{browser.error}</p>
      {/if}
      {#if browser.notice}
        <p class="mx-4 mt-3 text-sm" role="status">{browser.notice}</p>
      {/if}

      <section aria-label="States" class="border-b border-line p-4">
        <h3 class="mb-2 text-sm font-medium">In each database</h3>
        {#if open.databases.length === 0}
          <p class="text-sm text-fg-muted">No Odoo server of this project names a database yet.</p>
        {:else}
          <ul class="flex flex-col gap-2">
            {#each open.databases as database (database.name)}
              {const state = $derived(database.error ? undefined : open.states[database.name])}
              {const shown = $derived(stateChip(state))}
              {const action = $derived(actionFor(state, manifest?.installable ?? false))}
              <li class="flex flex-wrap items-center gap-2 text-sm">
                <span class="font-mono">{database.name}</span>
                {@render stateBadge(database.name, shown.tone, shown.label, database.error ?? shown.title)}
                {#if state?.installed_version}<span class="text-xs text-fg-muted">{state.installed_version}</span>{/if}
                <span class="flex-1"></span>
                {#each database.instances as instance (instance)}
                  {#if action}
                    <button
                      type="button"
                      class={small}
                      disabled={browser.busy !== null}
                      title="Restart {instance} with -{action === 'install' ? 'i' : 'u'} {module.technical_name}"
                      onclick={() => void browser.act(instance, action, module.technical_name)}
                      >{action === 'install' ? 'Install' : 'Update'}{database.instances.length > 1 ? ` on ${instance}` : ''}</button
                    >
                  {/if}
                  {#if state?.state === 'installed'}
                    {const port = $derived(runningPort(instance))}
                    {#if port !== null}
                      <a
                        class={small}
                        href={appsUrl(port)}
                        target="_blank"
                        rel="noopener noreferrer"
                        title="Odoo uninstalls modules from its Apps page"
                        >Uninstall in Odoo{database.instances.length > 1 ? ` (${instance})` : ''}</a
                      >
                    {/if}
                  {/if}
                {/each}
              </li>
            {/each}
          </ul>
        {/if}
      </section>

      <section aria-label="Manifest" class="border-b border-line p-4">
        <h3 class="mb-2 text-sm font-medium">Manifest</h3>
        {#if module.error}
          <p class="text-sm text-state-crashed" role="alert">{module.error}</p>
        {/if}
        <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-sm">
          {#if manifest}
            <dt class="text-fg-muted">Version</dt>
            <dd>{manifest.version}</dd>
            <dt class="text-fg-muted">Category</dt>
            <dd>{manifest.category}</dd>
            <dt class="text-fg-muted">License</dt>
            <dd>{manifest.license}</dd>
            <dt class="text-fg-muted">Application</dt>
            <dd>{manifest.application ? 'Yes' : 'No'}</dd>
            <dt class="text-fg-muted">Installs itself</dt>
            <dd>{autoInstallText(manifest.auto_install)}</dd>
            <dt class="text-fg-muted">Installable</dt>
            <dd>{manifest.installable ? 'Yes' : 'No'}</dd>
          {/if}
          <dt class="text-fg-muted">Source</dt>
          <dd>{sourceLabel(module.source)}</dd>
          <dt class="text-fg-muted">Folder</dt>
          <dd class="font-mono text-xs break-all">{module.path}</dd>
        </dl>
        {#if module.shadowed && module.shadowed.length > 0}
          <p class="mt-3 text-sm text-fg-muted">Other copies Odoo doesn't load (this one comes first in the addons path):</p>
          <ul class="mt-1 list-disc pl-5 font-mono text-xs break-all">
            {#each module.shadowed as copy (copy.path)}
              <li>{copy.path} <span class="font-sans text-fg-muted">({sourceLabel(copy.source)})</span></li>
            {/each}
          </ul>
        {/if}
      </section>

      <section aria-label="Dependencies" class="p-4">
        <h3 class="mb-2 text-sm font-medium">Dependencies</h3>
        {#if open.dependencies.in_cycle}
          <p class="mb-2 text-sm text-state-crashed" role="alert">This module is in a dependency cycle: Odoo can't load it.</p>
        {/if}
        {#each Object.entries(open.dependencies.problems) as [name, problem] (name)}
          <p class="text-sm text-state-crashed">
            <span class="font-mono">{name}</span>: {problemText(problem)}
          </p>
        {/each}
        {#if open.tree.root.depends && open.tree.root.depends.length > 0}
          <ul class="mt-2 text-sm" aria-label="Dependency tree">
            {#each open.tree.root.depends as child, i (i)}
              {@render tree(child)}
            {/each}
          </ul>
          {#if open.tree.truncated}
            <p class="mt-1 text-xs text-fg-muted">The tree is cut short; it goes deeper.</p>
          {/if}
        {:else}
          <p class="text-sm text-fg-muted">Depends on no other module.</p>
        {/if}
        <h3 class="mt-4 mb-1 text-sm font-medium">Used by</h3>
        {#if open.dependencies.used_by.length === 0}
          <p class="text-sm text-fg-muted">No module depends on it.</p>
        {:else}
          <ul class="flex flex-wrap gap-1" aria-label="Used by">
            {#each open.dependencies.used_by as name (name)}
              <li>
                <button type="button" class="{chip} font-mono hover:bg-surface-sunken" onclick={() => void browser.select(name)}
                  >{name}</button
                >
              </li>
            {/each}
          </ul>
          {#if open.dependencies.used_by_all.length > open.dependencies.used_by.length}
            <p class="mt-1 text-xs text-fg-muted">
              {open.dependencies.used_by_all.length} modules depend on it, directly or not.
            </p>
          {/if}
        {/if}
      </section>
    {/if}
  </section>
</div>
