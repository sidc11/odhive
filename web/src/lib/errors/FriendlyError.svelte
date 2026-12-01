<script lang="ts">
  import { router } from '../router.svelte'
  import type { FixRunner } from './fixes.svelte'
  import { explain, helpHref, type Failure } from './friendly'

  let {
    failure,
    project,
    instance,
    lead = '',
    fixes,
    onrename,
    class: extra = '',
  }: {
    failure: Failure
    project?: string
    /** The Odoo server it was about, for a "Use another port" fix. */
    instance?: string
    /** Put before the sentence, e.g. "Couldn't back up: ". */
    lead?: string
    /** Runs a Set up Python fix; without it that button is left out. */
    fixes?: Pick<FixRunner, 'run' | 'settingUp'>
    /** Runs a "Choose another name" fix; without it that button is left out. */
    onrename?: () => void
    class?: string
  } = $props()

  const friendly = $derived(explain(failure, { project, instance }))
  const fix = $derived(friendly.fix)
  const busy = $derived(fix?.kind === 'setup' && fixes?.settingUp[fix.project] === true)
  const action =
    'inline-flex min-h-8 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:opacity-50'
</script>

<div class="flex flex-col gap-1.5 text-sm {extra}" role="alert" data-problem={friendly.problem ?? undefined}>
  <p class="break-words text-state-crashed">{lead}{friendly.sentence}</p>
  {#each friendly.steps as step, i (i)}
    <p class="text-fg-muted">{step.text}</p>
    {#if step.command}
      <code class="block rounded-md bg-surface-sunken px-2 py-1 font-mono text-xs break-all select-all">{step.command}</code>
    {/if}
  {/each}
  {#if fix}
    <div class="flex flex-wrap gap-2">
      {#if fix.kind === 'link'}
        <a class={action} href={fix.href} onclick={router.link}>{fix.label}</a>
      {:else if fix.kind === 'setup' && fixes}
        <button type="button" class={action} disabled={busy} onclick={() => fixes.run(fix)}>
          {busy ? 'Setting up Python…' : fix.label}
        </button>
      {:else if fix.kind === 'port' && fixes}
        <button type="button" class={action} onclick={() => fixes.run(fix)}>{fix.label}</button>
      {:else if fix.kind === 'rename' && onrename}
        <button type="button" class={action} onclick={onrename}>{fix.label}</button>
      {/if}
    </div>
  {/if}
  {#if friendly.problem !== null}
    <p>
      <a class="text-link underline-offset-2 hover:underline" href={helpHref(friendly.problem)} onclick={router.link}
        >More help with this problem</a
      >
    </p>
  {/if}
  {#if friendly.details}
    <details>
      <summary class="cursor-pointer text-fg-muted hover:text-fg">Details</summary>
      <pre class="mt-1 max-h-48 overflow-auto rounded-md bg-surface-sunken p-2 font-mono text-xs break-words whitespace-pre-wrap">{friendly.details}</pre>
    </details>
  {/if}
</div>
