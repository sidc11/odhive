<script lang="ts">
  import { onMount } from 'svelte'
  import type { TestResult } from '../lib/api'
  import { formatTime } from '../lib/format'
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import { api as defaultApi, jobs as defaultJobs } from '../lib/stores'
  import {
    buildTree,
    countsText,
    hasFailures,
    onlyProblems,
    PICKER_KINDS,
    pickScope,
    primaryLocation,
    RUN_STATUS_LABEL,
    RUN_STATUS_TONE,
    runDuration,
    scopeText,
    shortPath,
    STEP_LABEL,
    TEST_STATUS_LABEL,
    TEST_STATUS_TONE,
    testKey,
    testProgress,
    TestRunner,
    type PickerKind,
    type TestJobs,
    type TestsApi,
    type Tone,
  } from '../lib/tests/tests.svelte'

  let {
    project,
    api = defaultApi,
    jobs = defaultJobs,
    logUrl = (run: string) => defaultApi.testRunLogUrl(project, run),
  }: {
    project: string
    api?: TestsApi
    jobs?: TestJobs
    /** Where a run's `odoo-bin` output opens. */
    logUrl?: (run: string) => string
  } = $props()

  // The page is keyed by project (App.svelte), so one runner per mount.
  // svelte-ignore state_referenced_locally
  const runner = new TestRunner(api, jobs, project)

  onMount(() => {
    void runner.load()
    return () => runner.dispose()
  })

  // A run started elsewhere (CLI, watch mode, another tab) is followed too.
  $effect(() => {
    const id = runner.active?.id
    if (id !== undefined) void runner.follow(id)
  })

  let kind = $state<PickerKind>('module')
  let module = $state('')
  let chosen = $state<string[]>([])
  let spec = $state('')
  let freshBase = $state(false)
  let pickerError = $state<string | null>(null)
  let problemsOnly = $state(false)

  const active = $derived(runner.active)
  const progress = $derived(active ? testProgress(active) : null)
  const run = $derived(runner.run)
  const results = $derived(runner.results?.status === 'ready' ? runner.results.value : null)
  const tree = $derived(results ? buildTree(problemsOnly ? onlyProblems(results.tests) : results.tests) : [])

  $effect(() => {
    if (module === '' && runner.modules.length > 0) module = runner.modules[0] ?? ''
  })

  async function startRun(event: SubmitEvent): Promise<void> {
    event.preventDefault()
    const scope = pickScope(kind, kind === 'module' ? [module.trim()] : chosen, spec)
    if ('error' in scope) {
      pickerError = scope.error
      return
    }
    pickerError = null
    if (await runner.start(scope, freshBase)) freshBase = false
  }

  function toggleChosen(name: string, on: boolean): void {
    chosen = on ? [...chosen, name] : chosen.filter((candidate) => candidate !== name)
  }

  const TONE_DOT: Record<Tone, string> = {
    ok: 'bg-state-running',
    bad: 'bg-state-crashed',
    warn: 'bg-level-warning',
    muted: 'bg-state-stopped',
    active: 'bg-state-starting animate-pulse',
  }

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = `${button} border-transparent bg-accent text-accent-fg hover:opacity-90`
  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const field = 'rounded-md border border-line bg-surface px-2 py-1.5 text-sm'
  const chip = 'inline-flex items-center gap-1 rounded-full border border-line px-2 text-xs whitespace-nowrap'
</script>

{#snippet status(tone: Tone, label: string)}
  <span class={chip}><span class="size-1.5 rounded-full {TONE_DOT[tone]}" aria-hidden="true"></span>{label}</span>
{/snippet}

{#snippet testRow(test: TestResult)}
  {const location = $derived((test.failures ?? []).map(primaryLocation).find((found) => found !== null) ?? null)}
  <li class="flex flex-col gap-1 py-1" data-testid="test-row" data-test={testKey(test)} data-status={test.status}>
    <div class="flex flex-wrap items-center gap-2">
      {@render status(TEST_STATUS_TONE[test.status], TEST_STATUS_LABEL[test.status])}
      <span class="font-mono text-sm break-all">{test.method}</span>
      {#if test.fixture}<span class="text-xs text-fg-muted">(class or module set-up)</span>{/if}
      {#if test.time_ms != null}<span class="text-xs text-fg-muted tabular-nums">{test.time_ms} ms</span>{/if}
      {#if location}
        <button
          type="button"
          class={small}
          title="Open {location.path}:{location.line} in the editor"
          onclick={() => void runner.open(location)}>Open in editor</button
        >
      {/if}
    </div>
    {#if test.reason}<p class="pl-2 text-xs text-fg-muted">Skipped: {test.reason}</p>{/if}
    {#each test.failures ?? [] as failure, i (i)}
      <details class="ml-2 rounded-md border border-line" open={i === 0}>
        <summary class="cursor-pointer px-2 py-1 text-sm break-words text-state-crashed">
          {failure.kind === 'fail' ? 'Failed' : 'Error'}{failure.subtest ? ` ${failure.subtest}` : ''}: {failure.message ??
            'see the traceback'}
        </summary>
        {#if failure.locations.length > 0}
          <ul class="flex flex-col gap-0.5 px-2 py-1" aria-label="Traceback frames">
            {#each failure.locations as frame, j (j)}
              <li>
                <button
                  type="button"
                  class="cursor-pointer font-mono text-xs break-all text-link underline decoration-dotted underline-offset-2 hover:decoration-solid"
                  title="Open {frame.path}:{frame.line} in the editor"
                  data-path={frame.path}
                  data-line={frame.line}
                  onclick={() => void runner.open(frame)}
                  >{shortPath(frame.path)}:{frame.line}{frame.function ? ` in ${frame.function}` : ''}</button
                >
              </li>
            {/each}
          </ul>
        {/if}
        {#if failure.traceback}
          <pre class="max-h-72 overflow-auto bg-surface-sunken p-2 text-xs leading-relaxed" aria-label="Traceback">{failure.traceback}</pre>
        {/if}
        {#if failure.truncated}<p class="px-2 pb-1 text-xs text-fg-muted">The traceback was cut.</p>{/if}
      </details>
    {/each}
  </li>
{/snippet}

<div class="flex flex-col gap-1">
  <h1 class="text-2xl font-semibold tracking-tight">Tests</h1>
  <p class="text-sm text-fg-muted">
    Runs Odoo's tests of your modules on a throwaway database — never on your own databases.
  </p>
</div>

<section aria-label="Run tests" class="mt-4 flex flex-col gap-3 rounded-lg border border-line bg-surface-raised p-3">
  <form class="flex flex-wrap items-end gap-2" onsubmit={startRun}>
    <label class="flex flex-col gap-1 text-xs text-fg-muted">
      What to test
      <select class={field} bind:value={kind} data-testid="scope-kind">
        {#each PICKER_KINDS as option (option.value)}
          <option value={option.value}>{option.label}</option>
        {/each}
      </select>
    </label>
    {#if kind === 'module'}
      <label class="flex flex-col gap-1 text-xs text-fg-muted">
        Module
        {#if runner.modules.length > 0}
          <select class="{field} font-mono" bind:value={module} data-testid="scope-module">
            {#each runner.modules as name (name)}
              <option value={name}>{name}</option>
            {/each}
          </select>
        {:else}
          <input class="{field} font-mono" bind:value={module} placeholder="my_module" maxlength={200} data-testid="scope-module" />
        {/if}
      </label>
    {:else if kind === 'tags'}
      <label class="flex min-w-64 flex-1 flex-col gap-1 text-xs text-fg-muted">
        Tag spec (Odoo's --test-tags)
        <input
          class="{field} font-mono"
          bind:value={spec}
          placeholder="/my_module:TestSale.test_confirm,-at_install"
          maxlength={4096}
          data-testid="scope-spec"
        />
      </label>
    {:else if kind === 'changed'}
      <p class="max-w-md self-center text-sm text-fg-muted" data-testid="scope-changed">
        The modules changed on the feature checked out since it left its base branch, uncommitted work included.
      </p>
    {/if}
    <label class="flex items-center gap-1.5 self-center text-sm" title="Build the database with the dependencies again (after a dependency's code changed)">
      <input type="checkbox" bind:checked={freshBase} />
      Fresh base
    </label>
    <button type="submit" class={primary} disabled={runner.starting || active !== undefined} data-testid="run-tests">
      {runner.starting ? 'Starting…' : 'Run tests'}
    </button>
  </form>
  {#if kind === 'modules'}
    {#if runner.modules.length === 0}
      <p class="text-sm text-fg-muted">This project has no module of its own yet.</p>
    {:else}
      <fieldset class="flex flex-wrap gap-x-4 gap-y-1" data-testid="scope-modules">
        <legend class="sr-only">Modules</legend>
        {#each runner.modules as name (name)}
          <label class="flex items-center gap-1.5 font-mono text-sm">
            <input type="checkbox" checked={chosen.includes(name)} onchange={(event) => toggleChosen(name, event.currentTarget.checked)} />
            {name}
          </label>
        {/each}
      </fieldset>
    {/if}
  {/if}
  {#if pickerError}<p class="text-sm text-state-crashed" role="alert">{pickerError}</p>{/if}

  {#if active && progress}
    <div class="flex flex-wrap items-center gap-3 rounded-md border border-line p-2" role="status" data-testid="test-progress">
      <span class="size-2.5 shrink-0 animate-pulse rounded-full bg-state-starting" aria-hidden="true"></span>
      <span class="text-sm font-medium">{progress.step ? STEP_LABEL[progress.step] : 'Preparing…'}</span>
      {#if progress.module}<span class="font-mono text-xs text-fg-muted">{progress.module}</span>{/if}
      <span class="text-sm text-fg-muted tabular-nums" data-testid="progress-counts">
        {progress.started} started{progress.failed > 0 ? ` · ${progress.failed} failed` : ''}{progress.errors > 0
          ? ` · ${progress.errors} ${progress.errors === 1 ? 'error' : 'errors'}`
          : ''}
      </span>
      <button type="button" class="{small} ml-auto" onclick={() => void runner.cancel()}>Cancel</button>
    </div>
  {/if}

  {#if runner.watch}
    <label class="flex items-center gap-2 text-sm">
      <input
        type="checkbox"
        checked={runner.watch.enabled}
        onchange={(event) => void runner.setWatch(event.currentTarget.checked)}
        data-testid="watch-toggle"
      />
      Watch mode: after a Smart Reload of a module, run its tests on its own test database
      {#if runner.watch.enabled && runner.watch.databases.length > 0}
        <span class="text-xs text-fg-muted">({runner.watch.databases.length} kept)</span>
      {/if}
    </label>
  {/if}
  {#if runner.error}<p class="text-sm text-state-crashed" role="alert">{runner.error}</p>{/if}
</section>

<div class="mt-4 grid min-h-[24rem] gap-4 lg:grid-cols-[minmax(18rem,2fr)_5fr]">
  <section aria-label="Run history" class="flex min-w-0 flex-col rounded-lg border border-line bg-surface-raised">
    {#if runner.runs.status === 'loading'}
      <Skeleton label="Loading test runs…" shape="rows" class="p-3" />
    {:else if runner.runs.status === 'error'}
      <div class="flex flex-col items-start gap-3 p-3">
        <p class="text-sm text-state-crashed" role="alert">{runner.runs.message}</p>
        <button type="button" class={button} onclick={() => void runner.loadRuns()}>Try again</button>
      </div>
    {:else if runner.list.length === 0}
      <p class="p-3 text-sm text-fg-muted">No test run yet. Choose what to test and press Run tests.</p>
    {:else}
      <ul class="flex flex-col divide-y divide-line overflow-y-auto" data-testid="run-history">
        {#each runner.list as entry (entry.id)}
          <li>
            <button
              type="button"
              class="flex w-full flex-col gap-1 px-3 py-2 text-left hover:bg-surface-sunken aria-[current=true]:bg-surface-sunken"
              aria-current={runner.selected === entry.id ? 'true' : undefined}
              data-run={entry.id}
              onclick={() => void runner.select(entry.id)}
            >
              <span class="flex items-center gap-2">
                {@render status(RUN_STATUS_TONE[entry.status], RUN_STATUS_LABEL[entry.status])}
                <span class="min-w-0 flex-1 truncate font-mono text-sm">{scopeText(entry.scope)}</span>
                {#if entry.watch}<span class="{chip} text-fg-muted">watch</span>{/if}
              </span>
              <span class="text-xs text-fg-muted tabular-nums">
                {formatTime(entry.started_at)}{runDuration(entry) ? ` · ${runDuration(entry)}` : ''}
              </span>
              {#if entry.counts}<span class="text-xs tabular-nums">{countsText(entry.counts)}</span>{/if}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section aria-label="Results" class="flex min-w-0 flex-col rounded-lg border border-line bg-surface-raised">
    {#if run}
      <header class="flex flex-col gap-2 border-b border-line p-3">
        <div class="flex flex-wrap items-center gap-2">
          {@render status(RUN_STATUS_TONE[run.status], RUN_STATUS_LABEL[run.status])}
          <h2 class="min-w-0 flex-1 font-mono text-sm font-semibold break-all">{scopeText(run.scope)}</h2>
          {#if hasFailures(run)}
            <button
              type="button"
              class={small}
              disabled={runner.starting || active !== undefined}
              onclick={() => void runner.rerunFailed(run.id)}
              data-testid="rerun-failed">Re-run failed</button
            >
          {/if}
          <a class={small} href={logUrl(run.id)} target="_blank" rel="noopener noreferrer">Odoo output</a>
        </div>
        {#if run.counts}<p class="text-sm tabular-nums" data-testid="run-counts">{countsText(run.counts)}</p>{/if}
        {#if run.message}<p class="text-sm text-state-crashed">{run.message}</p>{/if}
        {#if !run.chrome}
          <p class="text-xs text-fg-muted">Chrome was not found, so browser (tour) tests were skipped.</p>
        {/if}
        {#if run.summary && run.counts && (run.summary.total !== run.counts.total || run.summary.failed !== run.counts.failed || run.summary.errors !== run.counts.errors)}
          <p class="text-xs text-fg-muted">
            Odoo's own summary says {run.summary.total} tests, {run.summary.failed} failed, {run.summary.errors} errors.
          </p>
        {/if}
      </header>
      {#if runner.results?.status === 'loading'}
        <Skeleton label="Loading results…" shape="lines" class="p-3" />
      {:else if runner.results?.status === 'error'}
        <p class="p-3 text-sm text-fg-muted">No results for this run: {runner.results.message}</p>
      {:else if results}
        <div class="flex items-center gap-3 px-3 pt-2">
          <label class="flex items-center gap-1.5 text-sm">
            <input type="checkbox" bind:checked={problemsOnly} data-testid="problems-only" />
            Only failures and errors
          </label>
          {#if results.truncated}<span class="text-xs text-fg-muted">Some results or tracebacks were cut.</span>{/if}
        </div>
        {#if tree.length === 0}
          <p class="p-3 text-sm text-fg-muted">{problemsOnly ? 'Nothing failed.' : 'No test ran.'}</p>
        {:else}
          <ul class="flex flex-col gap-2 overflow-y-auto p-3" aria-label="Tests by module" data-testid="results-tree">
            {#each tree as node (node.name)}
              <li>
                <details open={node.status !== 'passed' && node.status !== 'skipped'}>
                  <summary class="flex cursor-pointer flex-wrap items-center gap-2">
                    {@render status(TEST_STATUS_TONE[node.status], TEST_STATUS_LABEL[node.status])}
                    <span class="font-mono text-sm font-semibold">{node.name}</span>
                    <span class="text-xs text-fg-muted tabular-nums">
                      {node.counts.passed} passed{node.counts.failed + node.counts.error > 0
                        ? ` · ${node.counts.failed + node.counts.error} failed or errored`
                        : ''}
                    </span>
                  </summary>
                  <ul class="mt-1 ml-3 flex flex-col gap-1 border-l border-line pl-3">
                    {#each node.classes as cls (cls.key)}
                      <li>
                        <details open={cls.status !== 'passed' && cls.status !== 'skipped'}>
                          <summary class="flex cursor-pointer items-center gap-2">
                            {@render status(TEST_STATUS_TONE[cls.status], TEST_STATUS_LABEL[cls.status])}
                            <span class="font-mono text-sm">{cls.name}</span>
                            <span class="text-xs text-fg-muted tabular-nums">{cls.tests.length}</span>
                          </summary>
                          <ul class="ml-3 flex flex-col border-l border-line pl-3">
                            {#each cls.tests as test, k (k)}
                              {@render testRow(test)}
                            {/each}
                          </ul>
                        </details>
                      </li>
                    {/each}
                  </ul>
                </details>
              </li>
            {/each}
          </ul>
        {/if}
      {/if}
    {:else if runner.list.length > 0}
      <p class="p-4 text-sm text-fg-muted">Choose a run to see its tests.</p>
    {/if}
  </section>
</div>
