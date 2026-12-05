<script lang="ts">
  // The development password a dev-logins (or anonymize) job returned. OdHive
  // keeps no copy: it is shown here, under the finished job, and nowhere else.
  let { password }: { password: string } = $props()

  let shown = $state(false)
  let copied = $state<'idle' | 'copied' | 'failed'>('idle')
  let timer: ReturnType<typeof setTimeout> | undefined

  async function copy(): Promise<void> {
    clearTimeout(timer)
    try {
      await navigator.clipboard.writeText(password)
      copied = 'copied'
    } catch {
      copied = 'failed'
    }
    timer = setTimeout(() => (copied = 'idle'), 2000)
  }

  $effect(() => () => clearTimeout(timer))

  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken'
</script>

<section class="mt-4 rounded-md border border-state-starting/50 p-3" aria-label="Development password" data-testid="dev-password">
  <h3 class="text-sm font-medium">Development password</h3>
  <p class="text-sm text-fg-muted">
    Every active user now logs in with their own login and this password. OdHive keeps no copy: note it now, it is not
    shown again once this job is gone.
  </p>
  <div class="mt-2 flex flex-wrap items-center gap-2">
    <code class="rounded-md bg-surface-sunken px-2 py-1 font-mono text-sm" data-testid="dev-password-value"
      >{shown ? password : '•'.repeat(password.length)}</code
    >
    <button type="button" class={small} aria-pressed={shown} onclick={() => (shown = !shown)}>{shown ? 'Hide' : 'Show'}</button>
    <button type="button" class={small} onclick={copy}>Copy</button>
    {#if copied !== 'idle'}
      <span class="text-xs text-fg-muted" role="status">{copied === 'copied' ? 'Copied' : 'Could not copy; show it and select it'}</span>
    {/if}
  </div>
</section>
