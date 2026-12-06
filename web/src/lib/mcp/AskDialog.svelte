<script lang="ts">
  import { filled } from '../buttons'
  import Modal from '../shell/Modal.svelte'
  import type { AsksStore, WaitingAsk } from './asks.svelte'

  let { store, item }: { store: AsksStore; item: WaitingAsk } = $props()

  const ask = $derived(item.ask)
  const left = $derived(store.secondsLeft(item))
  const more = $derived(store.waiting.length - 1)

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken'
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')

  const deny = (): void => void store.answer(ask.id, false)
  const allow = (): void => void store.answer(ask.id, true)
</script>

<!-- Escape and the backdrop deny: closing never leaves a yes behind. -->
<Modal
  title="{ask.client} asks OdHive to: {ask.title}"
  subtitle="AI tool · {left} s left{more > 0 ? ` · ${more} more waiting` : ''}"
  onclose={deny}
  testid="mcp-ask-dialog"
>
  <div class="flex flex-col gap-3 text-sm">
    {#if ask.details.length > 0}
      <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1" data-testid="mcp-ask-details">
        {#each ask.details as detail, i (i)}
          <dt class="text-fg-muted">{detail.name}</dt>
          <dd class="font-mono break-all">{detail.value}</dd>
        {/each}
      </dl>
    {/if}
    {#if ask.deletes}
      <p class="font-medium text-state-crashed" data-testid="mcp-ask-deletes">This deletes data.</p>
    {/if}
    <p class="text-fg-muted">
      An AI tool connected through <code>odhive mcp</code> wants to run this once. The values come from the AI tool: check
      them before you allow it. Deny, Escape or no answer in time refuse it.
    </p>
  </div>

  {#snippet footer()}
    <button type="button" class={button} onclick={deny} disabled={store.busy} data-autofocus>Deny</button>
    <button type="button" class={ask.deletes ? danger : primary} onclick={allow} disabled={store.busy}>Allow</button>
  {/snippet}
</Modal>
