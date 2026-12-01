<script lang="ts">
  import { advanced as defaultAdvanced, type AdvancedSection, type AdvancedStore } from './advanced.svelte'

  let {
    section,
    advanced = defaultAdvanced,
    label = 'Show advanced options',
    hint,
    controls,
  }: {
    section: AdvancedSection
    advanced?: AdvancedStore
    label?: string
    /** Short note next to the switch, e.g. how many hidden options are in use. */
    hint?: string
    /** Id of the element the switch shows and hides. */
    controls?: string
  } = $props()

  const on = $derived(advanced.shown(section))
  const uid = $props.id()
</script>

<div class="flex flex-wrap items-center gap-x-3 gap-y-1" data-testid="advanced-toggle-{section}">
  <button
    type="button"
    role="switch"
    aria-checked={on}
    aria-controls={controls}
    aria-describedby={hint ? `${uid}-hint` : undefined}
    class="inline-flex min-h-9 items-center gap-2 rounded-md px-1 text-sm font-medium hover:bg-surface-sunken"
    onclick={() => advanced.toggle(section)}
  >
    <span
      class="relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border border-line transition-colors {on
        ? 'bg-accent'
        : 'bg-surface-sunken'}"
      aria-hidden="true"
    >
      <span class="absolute size-3.5 rounded-full border border-line bg-surface transition-transform {on ? 'translate-x-4.5' : 'translate-x-0.5'}"></span>
    </span>
    {label}
  </button>
  {#if hint}<span id="{uid}-hint" class="text-sm text-fg-muted">{hint}</span>{/if}
</div>
