<!--
  Grey shapes where content will be while it loads, so the page doesn't jump
  when it arrives. Screen readers hear `label` once (a polite status); the
  shapes themselves are hidden from them. The pulse only runs for people
  who haven't asked for less motion.
-->
<script lang="ts">
  let {
    label,
    shape = 'lines',
    count = 3,
    class: extra = '',
  }: {
    /** What is loading, e.g. "Loading databases…". */
    label: string
    /** `cards`: framed blocks like project cards; `rows`: table rows; `lines`: lines of text. */
    shape?: 'cards' | 'rows' | 'lines'
    count?: number
    class?: string
  } = $props()

  const bar = 'rounded-md bg-surface-sunken motion-safe:animate-pulse'
  // Varied widths read as text rather than as a striped box.
  const widths = ['w-3/4', 'w-1/2', 'w-2/3', 'w-5/12']
</script>

<div role="status" class={extra} data-testid="skeleton">
  <span class="sr-only">{label}</span>
  {#if shape === 'cards'}
    <div class="grid grid-cols-1 gap-4 md:grid-cols-2 2xl:grid-cols-3" aria-hidden="true">
      {#each { length: count }, i (i)}
        <div class="flex flex-col gap-3 rounded-lg border border-line bg-surface-raised p-5">
          <div class="h-5 w-1/3 {bar}"></div>
          <div class="h-4 w-1/4 {bar}"></div>
          <div class="mt-2 h-4 w-1/2 {bar}"></div>
          <div class="flex gap-2">
            <div class="h-9 w-20 {bar}"></div>
            <div class="h-9 w-24 {bar}"></div>
          </div>
        </div>
      {/each}
    </div>
  {:else if shape === 'rows'}
    <div class="divide-y divide-line rounded-lg border border-line bg-surface-raised" aria-hidden="true">
      {#each { length: count }, i (i)}
        <div class="flex items-center gap-4 px-3 py-3">
          <div class="h-4 flex-1 {bar}"></div>
          <div class="h-4 w-16 {bar}"></div>
          <div class="hidden h-4 w-24 sm:block {bar}"></div>
          <div class="h-8 w-20 {bar}"></div>
        </div>
      {/each}
    </div>
  {:else}
    <div class="flex flex-col gap-2" aria-hidden="true">
      {#each { length: count }, i (i)}
        <div class="h-4 {widths[i % widths.length]} {bar}"></div>
      {/each}
    </div>
  {/if}
</div>
