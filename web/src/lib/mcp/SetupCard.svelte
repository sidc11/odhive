<script lang="ts">
  // How to connect an AI tool to `odhive mcp`: pick the tool, copy the
  // command or the config snippet. OdHive only shows these; it never writes
  // another tool's config. Everything is shown as text.
  import type { McpSetup } from '../api'
  import HelpText from '../help/HelpText.svelte'

  let { setups }: { setups: McpSetup[] } = $props()

  let chosen = $state<string>('claude-code')
  const setup = $derived(setups.find((s) => s.client === chosen) ?? setups[0])

  /** What was just copied (`command` or `snippet`), shown as “Copied” for a moment. */
  let copied = $state<'command' | 'snippet' | null>(null)
  let copyFailed = $state(false)
  let timer: ReturnType<typeof setTimeout> | undefined

  async function copy(what: 'command' | 'snippet', text: string): Promise<void> {
    clearTimeout(timer)
    try {
      await navigator.clipboard.writeText(text)
      copied = what
      copyFailed = false
    } catch {
      copied = null
      copyFailed = true
    }
    timer = setTimeout(() => {
      copied = null
      copyFailed = false
    }, 2000)
  }

  $effect(() => () => clearTimeout(timer))

  const copyButton =
    'inline-flex min-h-9 shrink-0 items-center rounded-md border border-line px-2.5 text-xs font-medium hover:bg-surface-sunken'
</script>

<section class="mt-6 rounded-lg border border-line bg-surface-raised p-4 text-sm" aria-labelledby="mcp-setup-heading">
  <h2 id="mcp-setup-heading" class="font-medium">Connect an AI tool</h2>
  {#if !setup}
    <p class="mt-1 text-fg-muted">
      Run <code>odhive mcp install --client claude-code</code> (or <code>cursor</code>, <code>vscode</code>, …) in a terminal
      for the steps.
    </p>
  {:else}
    <p class="mt-1 text-fg-muted">
      Copy the command or the snippet into your AI tool. OdHive never changes another tool's settings.
    </p>
    <label class="mt-3 flex flex-wrap items-center gap-2">
      <span class="font-medium">AI tool</span>
      <select
        class="min-h-9 rounded-md border border-line bg-surface px-2"
        bind:value={chosen}
        data-testid="mcp-setup-client"
      >
        {#each setups as s (s.client)}
          <option value={s.client}>{s.title}</option>
        {/each}
      </select>
    </label>

    <ol class="mt-3 flex list-decimal flex-col gap-1 pl-5" data-testid="mcp-setup-steps">
      {#each setup.steps as step, i (i)}
        <li><HelpText text={step} /></li>
      {/each}
    </ol>

    {#if setup.command}
      <div class="mt-3 flex items-stretch gap-2">
        <code
          class="min-w-0 flex-1 rounded-md border border-line bg-surface-sunken px-2 py-1.5 font-mono text-xs break-all whitespace-pre-wrap"
          data-testid="mcp-setup-command">{setup.command}</code
        >
        <button
          type="button"
          class={copyButton}
          onclick={() => copy('command', setup.command ?? '')}
          aria-label="Copy command for {setup.title}"
        >
          {copied === 'command' ? 'Copied' : 'Copy'}
        </button>
      </div>
    {/if}

    <p class="mt-3 text-xs text-fg-muted">Snippet for <code>{setup.file}</code></p>
    <div class="mt-1 flex items-start gap-2">
      <pre
        class="min-w-0 flex-1 overflow-x-auto rounded-md border border-line bg-surface-sunken px-2 py-1.5 font-mono text-xs"
        data-testid="mcp-setup-snippet">{setup.snippet}</pre>
      <button
        type="button"
        class={copyButton}
        onclick={() => copy('snippet', setup.snippet)}
        aria-label="Copy snippet for {setup.title}"
      >
        {copied === 'snippet' ? 'Copied' : 'Copy'}
      </button>
    </div>
    {#if copyFailed}
      <p class="mt-1 text-xs text-state-crashed" role="alert">Could not copy; select the text instead.</p>
    {/if}
  {/if}
</section>
