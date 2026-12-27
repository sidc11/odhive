<script lang="ts">
  import { onMount } from 'svelte'
  import { filled } from '../lib/buttons'
  import { formatTime } from '../lib/format'
  import { KINDS, LEVELS, OUTCOMES, type ActivityStore } from '../lib/mcp/activity.svelte'
  import SetupCard from '../lib/mcp/SetupCard.svelte'
  import { mcpActivity as defaultStore } from '../lib/stores'

  let { store = defaultStore }: { store?: ActivityStore } = $props()

  onMount(() => store.start())

  const access = $derived(store.access)
  const level = $derived(access?.level ?? 'read')
  const confirmFrom = $derived(access?.confirm_from ?? 'change')

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')

  const TONE = {
    ok: 'text-state-running',
    warn: 'text-level-warning',
    bad: 'text-state-crashed',
  } as const
</script>

<div class="flex flex-wrap items-start gap-3">
  <div class="min-w-0 flex-1">
    <h1 class="text-2xl font-semibold tracking-tight">AI activity</h1>
    <p class="mt-1 text-sm text-fg-muted">
      Every call AI tools made through <code>odhive mcp</code>, newest first. Secret values are masked.
    </p>
  </div>
  {#if store.enabled}
    <button type="button" class={danger} onclick={() => store.disconnect()} disabled={store.busy}>
      Disconnect all
    </button>
  {:else}
    <button type="button" class={button} onclick={() => store.connect()} disabled={store.busy}>
      Turn AI access back on
    </button>
  {/if}
</div>

<div
  class="mt-4 rounded-lg border-l-4 bg-surface-raised px-4 py-3 {store.enabled
    ? 'border-state-running'
    : 'border-state-crashed'}"
  data-testid="mcp-access"
>
  {#if store.enabled}
    <p class="font-medium">AI tools can {LEVELS[level]}.</p>
    <p class="mt-0.5 text-xs text-fg-muted">
      Level <code>{level}</code>; from <code>{confirmFrom}</code> up they ask you first, and deleting always asks. Set in
      <code>[mcp]</code> of OdHive's <code>config.toml</code>.
    </p>
  {:else}
    <p class="font-medium">AI access is off.</p>
    <p class="mt-0.5 text-xs text-fg-muted">
      Every AI tool call is refused. Turning it back on keeps level <code>{level}</code>.
    </p>
  {/if}
</div>

<SetupCard setups={store.setups} />

{#if store.error}
  <p class="mt-4 text-sm text-state-crashed" role="alert">Couldn't read the AI activity: {store.error}</p>
{/if}

<div class="mt-6 flex items-center justify-between gap-2">
  <h2 class="text-sm font-medium text-fg-muted">
    {store.entries.length}
    {store.entries.length === 1 ? 'call' : 'calls'} since OdHive started
  </h2>
  {#if store.entries.length > 0}
    <button type="button" class={button} onclick={() => store.clear()} disabled={store.busy}>Clear</button>
  {/if}
</div>

{#if !store.loaded}
  <p class="mt-3 text-sm text-fg-muted">Reading the AI activity…</p>
{:else if store.entries.length === 0}
  <p class="mt-3 text-sm text-fg-muted" data-testid="mcp-activity-empty">
    No AI tool has used OdHive yet. The list is kept while OdHive runs.
  </p>
{:else}
  <ol class="mt-3 flex flex-col gap-2" data-testid="mcp-activity">
    {#each store.entries as entry (entry.seq)}
      {const outcome = $derived(OUTCOMES[entry.outcome])}
      <li class="rounded-lg border border-line bg-surface-raised px-4 py-3 text-sm">
        <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
          <span class="font-mono font-medium">{entry.name}</span>
          <span class="text-xs text-fg-muted">{KINDS[entry.kind]} · {entry.client}</span>
          <span class="ml-auto text-xs font-medium {TONE[outcome.tone]}">
            {outcome.label}{entry.asked ? ' · asked you' : ''}
          </span>
          <time class="text-xs text-fg-muted" datetime={new Date(entry.at * 1000).toISOString()}>
            {formatTime(entry.at * 1000, { seconds: true })}
          </time>
        </div>
        {#if entry.arguments.length > 0}
          <dl class="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-xs">
            {#each entry.arguments as argument, i (i)}
              <dt class="text-fg-muted">{argument.name}</dt>
              <dd class="font-mono break-all">{argument.value}</dd>
            {/each}
          </dl>
          {#if entry.more_arguments > 0}
            <p class="mt-1 text-xs text-fg-muted">and {entry.more_arguments} more</p>
          {/if}
        {/if}
        {#if entry.detail}
          <p class="mt-2 text-xs break-words text-fg-muted">{entry.detail}</p>
        {/if}
      </li>
    {/each}
  </ol>
{/if}
