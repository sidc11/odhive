<script lang="ts">
  import { untrack } from 'svelte'
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import { advanced } from '../lib/advanced/advanced.svelte'
  import {
    actions,
    api,
    containers,
    featureDialogs,
    features,
    fixes,
    mailAlerts,
    projects,
    settingsDrawer,
    updateDialog,
    usage,
  } from '../lib/stores'
  import FeatureHeader from '../lib/features/FeatureHeader.svelte'
  import PresetExport from '../lib/preset/PresetExport.svelte'
  import DebugBundle from '../lib/bundle/DebugBundle.svelte'
  import OdooRow from '../lib/dashboard/OdooRow.svelte'
  import AddServerDialog from '../lib/project/AddServerDialog.svelte'
  import OdooRuntime from '../lib/project/OdooRuntime.svelte'
  import { routeHref, router } from '../lib/router.svelte'
  import { upCount } from '../lib/status'

  let { name }: { name: string } = $props()

  const project = $derived(projects.find(name))
  const several = $derived((project?.instances.length ?? 0) > 1)

  $effect(() => usage.start())
  // Whether containers are on decides if "Run Odoo" can switch to a container.
  $effect(() => {
    if (containers.state.status === 'idle') void containers.load()
  })

  // The header's feature line; read again when the page opens.
  $effect(() => {
    const project = name
    untrack(() => void features.load(project))
  })

  let adding = $state(false)

  const link =
    'inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken'
</script>

<h1 class="truncate text-2xl font-semibold tracking-tight">{name}</h1>

{#if project}
  {#if project.error}
    <p class="mt-2 text-sm text-state-crashed" role="alert">{project.error}</p>
  {/if}
  <p class="mt-2 text-sm text-fg-muted">
    {project.odoo_version ? `Odoo ${project.odoo_version}` : 'Odoo version unknown'}{project.enterprise ? ' Enterprise' : ''}
  </p>
  <FeatureHeader project={name} store={features} onswitch={(to) => featureDialogs.showSwitch(name, to)} />

  <section aria-labelledby="odoo-heading" class="mt-4 rounded-lg border border-line bg-surface-raised p-5">
    <h2 id="odoo-heading" class={several ? 'mb-3 text-lg font-semibold tracking-tight' : 'sr-only'} title="Instances">
      {several ? 'Odoo servers' : 'Odoo'}
    </h2>
    {#if project.instances.length === 0}
      <p class="text-sm text-fg-muted">No Odoo server set up yet.</p>
    {:else}
      <div class="flex flex-col gap-4 {several ? 'divide-y divide-line [&>*:not(:first-child)]:pt-4' : ''}">
        {#each project.instances as view (view.id)}
          <OdooRow
            {project}
            {view}
            usage={usage.get(name, view.id)}
            now={usage.now}
            busy={actions.busy(name, view.id)}
            details={advanced.shown('dashboard')}
            named={several}
            onaction={(action) => void actions.run(action, name, view.id)}
            onupdate={() => updateDialog.show(name, view.id)}
            onsettings={() => settingsDrawer.show(name, view.id)}
          />
        {/each}
      </div>
    {/if}
    {#if !project.error}
      <div class="mt-4 border-t border-line pt-4">
        <button type="button" class={link} onclick={() => (adding = true)}>Add Odoo server</button>
      </div>
    {/if}
  </section>

  {#if !project.error}
    <OdooRuntime
      {project}
      {api}
      containersEnabled={containers.enabled}
      running={upCount(project) > 0}
      onswitched={(saved, setup) => {
        void projects.load()
        if (setup) void fixes.run({ kind: 'setup', label: 'Set up', project: saved.name, recreate: false })
      }}
    />
  {/if}

  {#if adding}
    <AddServerDialog {project} {api} onclose={() => (adding = false)} onadded={() => void projects.load()} />
  {/if}

  <nav aria-label="Project" class="mt-4 flex flex-wrap gap-2">
    <a href={routeHref({ name: 'databases', project: name })} class={link} onclick={router.link}>Databases</a>
    <a href={routeHref({ name: 'modules', project: name })} class={link} onclick={router.link}>Modules</a>
    <a href={routeHref({ name: 'tests', project: name })} class={link} onclick={router.link}>Tests</a>
    <a href={routeHref({ name: 'features', project: name })} class={link} onclick={router.link}>Features</a>
    <a href={routeHref({ name: 'config', project: name })} class={link} onclick={router.link}>Odoo settings</a>
    <a href={routeHref({ name: 'mail', project: name })} class="{link} gap-2" onclick={router.link}>
      Mail
      {#if mailAlerts.count(name) > 0}
        <span class="rounded-full bg-accent px-1.5 text-xs text-accent-fg tabular-nums" data-testid="mail-badge"
          >{mailAlerts.count(name)}<span class="sr-only"> new</span></span
        >
      {/if}
    </a>
    {#each project.instances as view (view.id)}
      <a href={routeHref({ name: 'instance', project: name, instance: view.id })} class={link} onclick={router.link}
        >{several ? `Log of ${view.id}` : 'Log'}</a
      >
    {/each}
  </nav>

  <PresetExport project={name} {api} />
  <DebugBundle project={name} instances={project.instances.map((instance) => instance.id)} {api} />
{:else if projects.state.status === 'ready'}
  <p class="mt-2 text-sm text-fg-muted">No project named “{name}”.</p>
{:else if projects.state.status === 'loading'}
  <Skeleton label="Loading the project…" shape="cards" count={1} class="mt-4" />
{/if}
