<script lang="ts">
  import { filled } from '../lib/buttons'
  import { onMount, tick } from 'svelte'
  import { blockers, CHECK_LABELS, type EnvironmentStore } from '../lib/environment.svelte'
  import { routeHref, router } from '../lib/router.svelte'
  import { api, environment as defaultEnvironment, jobs, projects } from '../lib/stores'
  import FriendlyError from '../lib/errors/FriendlyError.svelte'
  import SetupProgress from '../lib/wizard/SetupProgress.svelte'
  import { cloneSummary } from '../lib/wizard/progress'
  import { containerSummary } from '../lib/containers/containers.svelte'
  import { CLONE_VERSIONS, isAdvancedError, nameProblem, ProjectWizard, STEP_LABELS, STEPS } from '../lib/wizard/wizard.svelte'
  import { advanced as defaultAdvanced, type AdvancedStore } from '../lib/advanced/advanced.svelte'
  import AdvancedToggle from '../lib/advanced/AdvancedToggle.svelte'

  let {
    wizard = new ProjectWizard(api, jobs, projects),
    environment = defaultEnvironment,
    advanced = defaultAdvanced,
  }: { wizard?: ProjectWizard; environment?: EnvironmentStore; advanced?: AdvancedStore } = $props()

  onMount(() => {
    // Pre-check: what would stop Odoo from running on this machine.
    void environment.ensure()
    if (wizard.sources.status === 'idle') void wizard.loadSources()
  })
  const envBlockers = $derived(environment.report ? blockers(environment.report) : [])

  let heading = $state<HTMLHeadingElement>()
  let communityPath = $state('')
  let enterprisePath = $state('')
  let cloneVersion = $state<string>(CLONE_VERSIONS[CLONE_VERSIONS.length - 1] ?? '19.0')
  let customPython = $state('')
  /** A step's problem is shown once Next was tried on it. */
  let tried = $state(false)
  const showAdvanced = $derived(advanced.shown('wizard'))

  // A problem in a field behind the switch opens it, so the field can be fixed.
  $effect(() => {
    if (wizard.stepId !== 'create') return
    const code = wizard.createErrorCode
    if ((tried && wizard.advancedProblem !== null) || (code !== null && isAdvancedError(code))) advanced.set('wizard', true)
  })

  const phase = $derived(wizard.phase)
  const problem = $derived(wizard.problem())
  const cloneJob = $derived(wizard.job(wizard.cloneJob))
  const setupJob = $derived('job' in phase ? wizard.job(phase.job) : undefined)
  const otherPython = $derived(
    wizard.python !== null &&
      !(wizard.pythons.status === 'ready' && wizard.pythons.value.interpreters.some((i) => i.path === wizard.python)),
  )

  // Move focus to the new step's heading so keyboard and screen-reader
  // users follow along.
  let shown = ''
  $effect(() => {
    const key = `${wizard.step}:${phase.name}`
    if (key === shown) return
    const first = shown === ''
    shown = key
    tried = false
    if (!first) void tick().then(() => heading?.focus())
  })

  function submit(event: SubmitEvent): void {
    event.preventDefault()
    tried = true
    if (wizard.isLast) void wizard.create()
    else wizard.next()
  }

  /** Enter in a side input acts on that input, not on the step. */
  function onEnter(action: () => unknown) {
    return (event: KeyboardEvent): void => {
      if (event.key !== 'Enter') return
      event.preventDefault()
      void action()
    }
  }

  async function registerCommunity(): Promise<void> {
    if (await wizard.register(communityPath, 'community')) communityPath = ''
  }

  async function registerEnterprise(): Promise<void> {
    if (await wizard.register(enterprisePath, 'enterprise')) enterprisePath = ''
  }

  function chooseOtherPython(): void {
    wizard.python = customPython
  }

  function openProject(name: string): void {
    router.navigate(routeHref({ name: 'project', project: name }))
  }

  const input =
    'min-h-9 w-full rounded-md border border-line bg-surface px-3 text-sm placeholder:text-fg-muted disabled:opacity-50'
  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const option =
    'flex cursor-pointer items-start gap-3 rounded-md border border-line p-3 has-checked:border-accent has-checked:bg-accent-soft has-disabled:cursor-not-allowed has-disabled:opacity-60'
</script>

<h1 class="text-2xl font-semibold tracking-tight">New project</h1>
<p class="mt-1 text-sm text-fg-muted">
  A teammate sent you a preset?
  <a href={routeHref({ name: 'new_from_preset' })} class="text-link underline underline-offset-2" onclick={router.link}
    >New project from preset…</a
  >
</p>

{#if envBlockers.length > 0}
  <section
    class="mt-4 rounded-lg border-l-4 border-state-crashed bg-surface-raised px-4 py-3 text-sm"
    aria-labelledby="env-precheck"
  >
    <h2 id="env-precheck" class="font-medium">This machine is not ready for Odoo yet</h2>
    <ul class="mt-1 flex flex-col gap-0.5 text-fg-muted">
      {#each envBlockers as check (check.id)}
        <li><span class="font-medium text-fg">{CHECK_LABELS[check.id]}:</span> {check.summary}</li>
      {/each}
    </ul>
    <p class="mt-2">
      You can create the project now and fix this before starting it.
      <a href={routeHref({ name: 'environment' })} class="text-link underline underline-offset-2" onclick={router.link}
        >See how to fix it</a
      >
    </p>
  </section>
{/if}

<div class="mt-4 flex flex-col gap-6 lg:flex-row lg:items-start">
  <nav aria-label="Wizard steps" class="lg:w-52 lg:shrink-0">
    <ol class="flex gap-1 overflow-x-auto pb-1 lg:flex-col lg:overflow-visible">
      {#each STEPS as id, index (id)}
        {const current = $derived(phase.name === 'editing' && index === wizard.step)}
        <li class="shrink-0">
          <button
            type="button"
            class="flex min-h-9 w-full items-center gap-2 rounded-md px-2 text-left text-sm whitespace-nowrap hover:bg-surface-sunken disabled:cursor-default disabled:hover:bg-transparent aria-[current=step]:bg-accent-soft aria-[current=step]:font-medium"
            aria-current={current ? 'step' : undefined}
            disabled={phase.name !== 'editing' || index > wizard.reached}
            onclick={() => wizard.goto(index)}
          >
            <span
              class="inline-flex size-6 shrink-0 items-center justify-center rounded-full border border-line text-xs tabular-nums"
              aria-hidden="true">{index + 1}</span
            >
            <span class={index > wizard.reached ? 'text-fg-muted' : ''}>{STEP_LABELS[id]}</span>
          </button>
        </li>
      {/each}
    </ol>
  </nav>

  <section class="min-w-0 flex-1 rounded-lg border border-line bg-surface-raised p-5 md:p-6" aria-labelledby="wizard-heading">
    {#if phase.name === 'editing' || phase.name === 'creating'}
      <form class="flex flex-col gap-4" onsubmit={submit} novalidate>
        <h2 id="wizard-heading" bind:this={heading} tabindex="-1" class="text-lg font-semibold tracking-tight">
          <span class="text-fg-muted">Step {wizard.step + 1} of {STEPS.length} ·</span>
          {STEP_LABELS[wizard.stepId]}
        </h2>

        {#if wizard.stepId === 'odoo'}
          <fieldset class="flex flex-col gap-2">
            <legend class="mb-2 text-sm font-medium">Which Odoo should this project use?</legend>
            {#if wizard.sources.status === 'loading' || wizard.sources.status === 'idle'}
              <p class="text-sm text-fg-muted">Looking for Odoo…</p>
            {:else if wizard.sources.status === 'error'}
              <p class="text-sm text-state-crashed" role="alert">{wizard.sources.message}</p>
              <button type="button" class="{button} self-start" onclick={() => wizard.loadSources()}>Try again</button>
            {:else if wizard.communitySources.length === 0}
              <p class="text-sm text-fg-muted">
                OdHive doesn't know any Odoo yet. Download Odoo Community, or use a folder where you already have it.
              </p>
            {:else}
              {#each wizard.communitySources as source (source.id)}
                <label class={option}>
                  <input
                    type="radio"
                    name="community"
                    class="mt-1 accent-accent"
                    checked={wizard.community === source.id}
                    onchange={() => wizard.chooseCommunity(source.id)}
                  />
                  <span class="min-w-0">
                    <span class="block text-sm font-medium">Odoo {source.odoo_version} <span class="text-fg-muted">· {source.id}</span></span>
                    <span class="block text-sm break-all text-fg-muted">{source.path}</span>
                  </span>
                </label>
              {/each}
            {/if}
          </fieldset>

          {#if wizard.sources.status === 'ready'}
            <div class="grid gap-4 md:grid-cols-2">
              <div class="flex flex-col gap-1.5 rounded-md border border-dashed border-line p-3">
                <label for="wiz-clone" class="text-sm font-medium">Download Odoo Community</label>
                <select id="wiz-clone" class={input} bind:value={cloneVersion} disabled={wizard.cloneJob !== null}>
                  {#each CLONE_VERSIONS as version (version)}
                    <option value={version}>Odoo {version}</option>
                  {/each}
                </select>
                {#if wizard.cloneJob !== null}
                  <p class="text-sm text-fg-muted" role="status">{cloneJob ? cloneSummary(cloneJob) : 'Starting…'}</p>
                  <button type="button" class="{button} self-start" onclick={() => wizard.cancelClone()}>Cancel download</button>
                {:else}
                  <p class="text-xs text-fg-muted">From github.com/odoo/odoo into the workspace (about 1 GB).</p>
                  <button type="button" class="{button} self-start" onclick={() => wizard.clone(cloneVersion)}>Download</button>
                {/if}
              </div>
              <div class="flex flex-col gap-1.5 rounded-md border border-dashed border-line p-3">
                <label for="wiz-community-path" class="text-sm font-medium">Use a folder you already have</label>
                <input
                  id="wiz-community-path"
                  class={input}
                  bind:value={communityPath}
                  placeholder="/home/you/src/odoo"
                  spellcheck="false"
                  onkeydown={onEnter(registerCommunity)}
                />
                <button type="button" class="{button} self-start" disabled={wizard.registering} onclick={registerCommunity}>
                  {wizard.registering ? 'Checking…' : 'Use this folder'}
                </button>
              </div>
            </div>
          {/if}

          {#if wizard.communitySource}
            <fieldset class="flex flex-col gap-2">
              <legend class="mb-2 text-sm font-medium">
                Odoo Enterprise <span class="font-normal text-fg-muted">(optional)</span>
              </legend>
              <label class={option}>
                <input
                  type="radio"
                  name="enterprise"
                  class="mt-1 accent-accent"
                  checked={wizard.enterprise === null}
                  onchange={() => (wizard.enterprise = null)}
                />
                <span class="text-sm font-medium">No, Community only</span>
              </label>
              {#each wizard.enterpriseSources as source (source.id)}
                <label class={option}>
                  <input
                    type="radio"
                    name="enterprise"
                    class="mt-1 accent-accent"
                    checked={wizard.enterprise === source.id}
                    onchange={() => (wizard.enterprise = source.id)}
                  />
                  <span class="min-w-0">
                    <span class="block text-sm font-medium">{source.id}</span>
                    <span class="block text-sm break-all text-fg-muted">{source.path}</span>
                  </span>
                </label>
              {/each}
              <details class="rounded-md border border-dashed border-line p-3">
                <summary class="cursor-pointer text-sm font-medium">
                  Use an Enterprise folder for Odoo {wizard.communitySource.odoo_version}
                </summary>
                <div class="mt-2 flex max-w-xl flex-col gap-1.5">
                  <label for="wiz-enterprise-path" class="text-sm">Enterprise folder</label>
                  <input
                    id="wiz-enterprise-path"
                    class={input}
                    bind:value={enterprisePath}
                    placeholder="/home/you/src/enterprise"
                    spellcheck="false"
                    onkeydown={onEnter(registerEnterprise)}
                  />
                  <button type="button" class="{button} self-start" disabled={wizard.registering} onclick={registerEnterprise}>
                    {wizard.registering ? 'Checking…' : 'Use this folder'}
                  </button>
                </div>
              </details>
            </fieldset>
          {/if}
          {#if wizard.sourceError}
            <p class="text-sm text-state-crashed" role="alert">{wizard.sourceError}</p>
          {/if}
        {:else if wizard.stepId === 'modules'}
          <p class="text-sm text-fg-muted">
            Do you already have folders with your own Odoo modules? Add them here (full paths), in the order to use. You can
            skip this: the project's own <code class="rounded-md bg-surface-sunken px-1">addons/</code> folder always comes first.
          </p>
          {#if wizard.addons.length > 0}
            <ul class="flex flex-col gap-2">
              {#each { length: wizard.addons.length }, index (index)}
                <li class="flex gap-2">
                  <label for="wiz-addons-{index}" class="sr-only">Module folder {index + 1}</label>
                  <input
                    id="wiz-addons-{index}"
                    class={input}
                    bind:value={wizard.addons[index]}
                    placeholder="/home/you/src/my-addons"
                    spellcheck="false"
                  />
                  <button type="button" class={button} onclick={() => wizard.removeAddons(index)}>
                    Remove<span class="sr-only"> module folder {index + 1}</span>
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
          <button type="button" class="{button} self-start" onclick={() => wizard.addAddons()}>Add a folder</button>
        {:else if wizard.stepId === 'create'}
          <div class="flex flex-col gap-1.5">
            <label for="wiz-name" class="text-sm font-medium">Project name</label>
            <input
              id="wiz-name"
              class="{input} max-w-sm"
              bind:value={wizard.name}
              autocomplete="off"
              spellcheck="false"
              placeholder="shop"
              aria-describedby="wiz-name-help"
              aria-invalid={tried && nameProblem(wizard.name, wizard.takenNames) !== null}
            />
            <p id="wiz-name-help" class="text-sm text-fg-muted">
              Lowercase letters, digits, - and _. The project folder and database names start with it.
            </p>
          </div>

          {#if wizard.offersOdooContainer}
            <fieldset class="flex flex-col gap-2" data-testid="wizard-odoo-runtime">
              <legend class="mb-2 text-sm font-medium">Run Odoo</legend>
              <label class="flex items-start gap-2 text-sm">
                <input type="radio" name="wiz-odoo-runtime" class="mt-0.5 accent-accent" value={false} bind:group={wizard.odooContainer} />
                <span>
                  <span class="block font-medium">On this machine</span>
                  <span class="block text-fg-muted">With a Python installed here.</span>
                </span>
              </label>
              <label class="flex items-start gap-2 text-sm">
                <input type="radio" name="wiz-odoo-runtime" class="mt-0.5 accent-accent" value={true} bind:group={wizard.odooContainer} />
                <span>
                  <span class="block font-medium">In a container (Python {wizard.containerPython})</span>
                  <span class="block text-fg-muted"
                    >OdHive builds an image with this Python and the system libraries Odoo needs. Use it when this machine's Python can't
                    run this Odoo.</span
                  >
                </span>
              </label>
            </fieldset>
          {/if}

          {#if wizard.offersContainers}
            <fieldset class="flex flex-col gap-2" data-testid="wizard-postgres">
              <legend class="mb-2 text-sm font-medium">Where should PostgreSQL run?</legend>
              <label class="flex items-start gap-2 text-sm">
                <input type="radio" name="wiz-postgres" class="mt-0.5 accent-accent" value={null} bind:group={wizard.postgresContainer} />
                <span>
                  <span class="block font-medium">On this machine</span>
                  <span class="block text-fg-muted">The PostgreSQL installed here, as Odoo's options say.</span>
                </span>
              </label>
              {#each wizard.postgresChoices as c (c.name)}
                <label class="flex items-start gap-2 text-sm">
                  <input type="radio" name="wiz-postgres" class="mt-0.5 accent-accent" value={c.name} bind:group={wizard.postgresContainer} />
                  <span>
                    <span class="block font-medium">OdHive container <span class="font-mono">{c.name}</span></span>
                    <span class="block text-fg-muted">{containerSummary(c)}{c.running ? '' : ' · started when the project needs it'}</span>
                  </span>
                </label>
              {/each}
              {#if wizard.postgresChoices.length === 0}
                <p class="text-sm text-fg-muted">
                  No OdHive PostgreSQL containers yet. Create one under <a
                    href={routeHref({ name: 'environment' })}
                    class="text-link underline underline-offset-2"
                    onclick={router.link}>This machine</a
                  >, then come back.
                </p>
              {/if}
              {#if tried && wizard.postgresProblem}<p class="text-sm text-state-crashed">{wizard.postgresProblem}</p>{/if}
            </fieldset>
          {/if}

          <dl class="grid gap-x-4 gap-y-1 rounded-md bg-surface-sunken p-3 text-sm sm:grid-cols-[auto_1fr]" data-testid="wizard-summary">
            <dt class="text-fg-muted">Odoo</dt>
            <dd class="break-all">{wizard.communitySource?.odoo_version} · {wizard.community}{wizard.enterprise ? ` + ${wizard.enterprise}` : ''}</dd>
            <dt class="text-fg-muted">Module folders</dt>
            <dd class="break-all">addons/{wizard.addons.filter((a) => a !== '').map((a) => `, ${a}`).join('')}</dd>
            <dt class="text-fg-muted">Python</dt>
            <dd class="break-all">
              {wizard.inContainer ? `In a container · Python ${wizard.containerPython}` : (wizard.python ?? 'Automatic')}{wizard.setupNow
                ? wizard.installRequirements
                  ? ' · set up now, with the packages Odoo needs'
                  : ' · set up now, without installing packages'
                : ' · set up later'}
            </dd>
            <dt class="text-fg-muted">Port</dt>
            <dd>{wizard.httpPort === '' ? '8069, or the next free one' : wizard.httpPort}</dd>
            <dt class="text-fg-muted">Database</dt>
            <dd class="break-all">{wizard.db === '' ? wizard.defaultDb : wizard.db}</dd>
            <dt class="text-fg-muted">Mail</dt>
            <dd>{wizard.catchMail ? 'Kept in OdHive’s inbox, never sent' : 'Sent with Odoo’s own settings'}</dd>
            <dt class="text-fg-muted">PostgreSQL</dt>
            <dd class="break-all">{wizard.postgresContainer === null ? 'On this machine' : `OdHive container ${wizard.postgresContainer}`}</dd>
          </dl>

          <AdvancedToggle section="wizard" {advanced} label="Change these defaults" controls="wiz-advanced" />
          {#if showAdvanced}
            <div id="wiz-advanced" class="flex flex-col gap-4 rounded-md border border-line p-3">
              <fieldset class="flex flex-col gap-2">
                <legend class="mb-2 text-sm font-medium" title="Interpreter of the project's virtual environment">Python</legend>
                {#if wizard.inContainer}
                  <p class="text-sm text-fg-muted">Odoo runs in a container with its own Python {wizard.containerPython}.</p>
                {:else if wizard.pythons.status === 'loading' || wizard.pythons.status === 'idle'}
                  <p class="text-sm text-fg-muted" role="status">Looking for Python…</p>
                {:else if wizard.pythons.status === 'error'}
                  <p class="text-sm text-state-crashed" role="alert">{wizard.pythons.message}</p>
                {:else}
                  {const list = $derived(wizard.pythons.value)}
                  {const recommended = $derived(list.interpreters.find((i) => i.path === list.recommended))}
                  <label class={option}>
                    <input
                      type="radio"
                      name="python"
                      class="mt-1 accent-accent"
                      checked={wizard.python === null}
                      onchange={() => (wizard.python = null)}
                    />
                    <span class="min-w-0">
                      <span class="block text-sm font-medium">Automatic <span class="font-normal text-fg-muted">(recommended)</span></span>
                      <span class="block text-sm break-all text-fg-muted">
                        {#if recommended}Python {recommended.version} · {recommended.path}{:else}{list.problem ?? 'No suitable Python found.'}{/if}
                      </span>
                    </span>
                  </label>
                  {#each list.interpreters as python (python.path)}
                    {const usable = $derived(python.compat !== 'too_old')}
                    <label class={option}>
                      <input
                        type="radio"
                        name="python"
                        class="mt-1 accent-accent"
                        disabled={!usable}
                        checked={wizard.python === python.path}
                        onchange={() => (wizard.python = python.path)}
                      />
                      <span class="min-w-0">
                        <span class="block text-sm font-medium">
                          Python {python.version}
                          {#if !python.standard}<span class="font-normal text-fg-muted">· {python.free_threaded ? 'free-threaded' : python.implementation}</span>{/if}
                          {#if python.compat === 'too_old'}<span class="font-normal text-state-crashed">· too old for this Odoo</span>
                          {:else if python.compat === 'too_new'}<span class="font-normal text-state-starting">· newer than Odoo supports</span>{/if}
                        </span>
                        <span class="block text-sm break-all text-fg-muted">{python.path}</span>
                      </span>
                    </label>
                  {/each}
                  <label class={option}>
                    <input type="radio" name="python" class="mt-1 accent-accent" checked={otherPython} onchange={chooseOtherPython} />
                    <span class="flex min-w-0 flex-1 flex-col gap-1.5">
                      <span class="text-sm font-medium">Another Python</span>
                      <input
                        class={input}
                        aria-label="Path to the Python program"
                        bind:value={customPython}
                        oninput={chooseOtherPython}
                        placeholder="/usr/bin/python3.12"
                        spellcheck="false"
                      />
                    </span>
                  </label>
                  {#if list.support}
                    <p class="text-sm text-fg-muted">This Odoo supports Python {list.support.min.join('.')}–{list.support.max.join('.')}.</p>
                  {/if}
                {/if}
              </fieldset>
              <fieldset class="flex flex-col gap-2">
                <legend class="sr-only">Setup</legend>
                <label class="flex items-center gap-2 text-sm">
                  <input type="checkbox" class="accent-accent" bind:checked={wizard.setupNow} />
                  Set up the project's Python after creating it
                </label>
                <label class="ml-6 flex items-center gap-2 text-sm has-disabled:opacity-50">
                  <input type="checkbox" class="accent-accent" bind:checked={wizard.installRequirements} disabled={!wizard.setupNow} />
                  Install the Python packages Odoo and the modules need
                </label>
              </fieldset>
              <label class="flex items-center gap-2 text-sm">
                <input type="checkbox" class="accent-accent" bind:checked={wizard.catchMail} />
                Catch the project's mail: Odoo's mail goes to OdHive's inbox, never out
              </label>
              <div class="grid max-w-xl gap-4 sm:grid-cols-2">
                <div class="flex flex-col gap-1.5">
                  <label for="wiz-instance" class="text-sm font-medium" title="Instance id">Name of this Odoo server</label>
                  <input id="wiz-instance" class={input} bind:value={wizard.instanceId} autocomplete="off" spellcheck="false" />
                </div>
                <div class="flex flex-col gap-1.5">
                  <label for="wiz-port" class="text-sm font-medium" title="HTTP port">Port</label>
                  <input
                    id="wiz-port"
                    class={input}
                    bind:value={wizard.httpPort}
                    inputmode="numeric"
                    placeholder="auto"
                    aria-describedby="wiz-port-help"
                  />
                </div>
                <div class="flex flex-col gap-1.5 sm:col-span-2">
                  <label for="wiz-db" class="text-sm font-medium">Database</label>
                  <input id="wiz-db" class={input} bind:value={wizard.db} placeholder={wizard.defaultDb} spellcheck="false" />
                </div>
              </div>
              <p id="wiz-port-help" class="text-sm text-fg-muted">
                Leave the port empty to use 8069, or the next free port when it is taken. A port you enter is kept: Odoo
                can't start while something else uses it.
              </p>
            </div>
          {/if}
        {/if}

        {#if tried && problem}
          <p class="text-sm text-state-crashed" role="alert">{problem}</p>
        {/if}
        {#if wizard.createError}
          <FriendlyError failure={wizard.createError} lead="Couldn't create the project: " />
        {/if}

        <div class="mt-2 flex flex-wrap items-center gap-2 border-t border-line pt-4">
          {#if wizard.step > 0}
            <button type="button" class={button} onclick={() => wizard.back()} disabled={phase.name === 'creating'}>Back</button>
          {:else}
            <a href="/" class={button} onclick={router.link}>Cancel</a>
          {/if}
          <span class="flex-1"></span>
          {#if wizard.isLast}
            <button type="submit" class={primary} disabled={phase.name === 'creating'}>
              {phase.name === 'creating' ? 'Creating…' : 'Create project'}
            </button>
          {:else}
            <button type="submit" class={primary}>Next</button>
          {/if}
        </div>
      </form>
    {:else if phase.name === 'setting_up' || phase.name === 'setup_failed'}
      <h2 id="wizard-heading" bind:this={heading} tabindex="-1" class="text-lg font-semibold tracking-tight">
        {phase.name === 'setting_up' ? `Setting up ${phase.project.name}` : `${phase.project.name} was created, but its setup did not finish`}
      </h2>
      <p class="mt-1 text-sm text-fg-muted">
        {phase.name === 'setting_up'
          ? "Setting up the project's Python and installing the packages Odoo needs. This can take a few minutes."
          : 'You can try again, or open the project and set it up later.'}
      </p>
      <div class="mt-4">
        {#if setupJob}
          <SetupProgress job={setupJob} install={wizard.installRequirements} />
        {:else if phase.name === 'setting_up'}
          <p class="text-sm text-fg-muted" role="status">Starting…</p>
        {/if}
      </div>
      {#if phase.name === 'setup_failed'}
        <FriendlyError failure={phase.failure} project={phase.project.name} class="mt-4" />
      {/if}
      <div class="mt-6 flex flex-wrap gap-2 border-t border-line pt-4">
        {#if phase.name === 'setting_up'}
          <button type="button" class={button} onclick={() => wizard.cancelSetup()}>Cancel setup</button>
        {:else}
          <button type="button" class={primary} onclick={() => wizard.setup(phase.project)}>Try again</button>
          <button type="button" class={button} onclick={() => openProject(phase.project.name)}>Open project</button>
        {/if}
      </div>
    {:else if phase.name === 'done'}
      <h2 id="wizard-heading" bind:this={heading} tabindex="-1" class="text-lg font-semibold tracking-tight">{phase.project.name} is ready</h2>
      <p class="mt-1 text-sm text-fg-muted">
        {phase.job !== null
          ? 'Its Python is set up. Start it from the dashboard or the project page.'
          : 'Set up its Python before starting it.'}
      </p>
      {#if setupJob}
        <div class="mt-4"><SetupProgress job={setupJob} install={wizard.installRequirements} /></div>
      {/if}
      <div class="mt-6 flex flex-wrap gap-2 border-t border-line pt-4">
        <button type="button" class={primary} onclick={() => openProject(phase.project.name)}>Open project</button>
        <a href="/" class={button} onclick={router.link}>Dashboard</a>
      </div>
    {/if}
  </section>
</div>
