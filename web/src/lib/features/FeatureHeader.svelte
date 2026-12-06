<script lang="ts">
  // The project header's feature line: the feature checked out (or the
  // base branch), the branch of each repository, and a switcher that opens
  // the switch dialog. Nothing is shown for a project without a git
  // repository and without features.
  import { routeHref, router } from '../router.svelte'
  import { checkedOut, currentFeature, dirtyCount, featureJobTitle, featureJobStep, hasFeatureSupport, type FeatureStore } from './features.svelte'

  let {
    project,
    store,
    onswitch,
    link = true,
  }: {
    project: string
    store: Pick<FeatureStore, 'lists' | 'list' | 'active'>
    /** Opens the switch dialog for a feature (null: the base branch). */
    onswitch: (to: string | null) => void
    /** Shows the link to the Features page. */
    link?: boolean
  } = $props()

  const list = $derived(store.list(project))
  const current = $derived(list ? currentFeature(list) : undefined)
  const branches = $derived(list ? checkedOut(list) : [])
  const dirty = $derived(list ? dirtyCount(list) : 0)
  const job = $derived(store.active(project))
  /** The `<select>` always shows the current entry; a pick opens the dialog. */
  const BASE = ' base'

  function pick(event: Event): void {
    const select = event.currentTarget as HTMLSelectElement
    const value = select.value
    select.value = current?.name ?? BASE
    if (value === (current?.name ?? BASE)) return
    onswitch(value === BASE ? null : value)
  }

  const chip = 'inline-flex items-center gap-1 rounded-full border border-line px-2 text-xs whitespace-nowrap'
  const field = 'min-h-8 rounded-md border border-line bg-surface px-2 text-sm disabled:opacity-50'
</script>

{#if list && hasFeatureSupport(list)}
  <div class="mt-2 flex flex-wrap items-center gap-2 text-sm" data-testid="feature-header">
    <span class="text-fg-muted">{current ? 'Feature' : 'On'}</span>
    {#if current}
      <span class="font-medium" data-testid="current-feature">{current.name}</span>
      <span class="text-fg-muted">·</span>
    {/if}
    <span class="font-mono break-all" data-testid="current-branch">{branches.join(', ') || 'no branch'}</span>
    {#if dirty > 0}
      <span class={chip} title="Uncommitted files">{dirty} uncommitted</span>
    {/if}
    {#if job}
      <span class="{chip} border-state-starting" role="status">{featureJobTitle(job)}: {featureJobStep(job) ?? 'starting'}…</span>
    {/if}
    {#if list.features.length > 0}
      <label class="ml-auto flex items-center gap-1 text-xs text-fg-muted">
        <span class="sr-only">Switch feature</span>
        <select class={field} value={current?.name ?? BASE} onchange={pick} disabled={job !== undefined} aria-label="Switch feature">
          <option value={BASE}>{current ? `Base branch (${current.base})` : 'Base branch'}</option>
          {#each list.features as feature (feature.name)}
            <option value={feature.name}>{feature.name}</option>
          {/each}
        </select>
      </label>
    {/if}
    {#if link}
      <a
        class="{list.features.length > 0 ? '' : 'ml-auto'} text-xs text-link underline underline-offset-2"
        href={routeHref({ name: 'features', project })}
        onclick={router.link}>Features</a
      >
    {/if}
  </div>
{/if}
