<script lang="ts">
  import type { ProductionWarning } from '../actions.svelte'
  import { filled } from '../buttons'
  import Modal from '../shell/Modal.svelte'
  import { liveLines } from './production'

  let {
    warning,
    onmakesafe,
    onanyway,
    oncancel,
  }: {
    warning: ProductionWarning
    /** **Make safe now** (only offered when the database exists). */
    onmakesafe: () => void
    /** **Start anyway**. */
    onanyway: () => void
    /** **Cancel**, Escape and the backdrop. */
    oncancel: () => void
  } = $props()

  const lines = $derived(warning.check ? liveLines(warning.check) : [])
  const database = $derived(warning.check?.database ?? `the database of ${warning.instance}`)

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken'
  const canMakeSafe = $derived(warning.check?.exists === true)
  const primary = filled(button, 'border-transparent bg-accent text-accent-fg hover:opacity-90')
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')
</script>

<Modal
  title="{database} looks like a production database"
  subtitle="{warning.project}/{warning.instance}"
  onclose={oncancel}
  testid="production-check-dialog"
>
  <div class="flex flex-col gap-3 text-sm">
    <p>
      Odoo has not neutralized this database, and these still reach outside your machine. Started as it is, Odoo
      may send real mail, charge real payments or run scheduled jobs against real services.
    </p>
    {#if lines.length > 0}
      <ul class="flex list-disc flex-col gap-1 pl-5" data-testid="production-live">
        {#each lines as line (line)}
          <li>{line}</li>
        {/each}
      </ul>
    {:else}
      <p class="text-fg-muted" data-testid="production-message">{warning.message}</p>
    {/if}
    <p class="text-fg-muted">
      Nothing has changed in the database yet.
      {#if canMakeSafe}
        <strong>Make safe now</strong> takes a snapshot first (restore it to undo), neutralizes the database, switches
        off its mail servers and webhooks, points web.base.url at this machine, and then starts the instance.
      {:else}
        To work on a copy safely, restore or duplicate it with a safety level.
      {/if}
    </p>
  </div>

  {#snippet footer()}
    <button type="button" class={button} onclick={oncancel} data-autofocus>Cancel</button>
    <button type="button" class={danger} onclick={onanyway}>Start anyway</button>
    {#if canMakeSafe}
      <button type="button" class={primary} onclick={onmakesafe}>Make safe now</button>
    {/if}
  {/snippet}
</Modal>
