<script lang="ts">
  import type { ApiClient } from '../api/client'
  import FriendlyError from '../errors/FriendlyError.svelte'
  import { failureOf, type Failure } from '../errors/friendly'
  import RepoPresets from './RepoPresets.svelte'

  type Exported = Awaited<ReturnType<ApiClient['exportPreset']>>

  let { project, api }: { project: string; api: Pick<ApiClient, 'exportPreset' | 'repoPresets'> } = $props()

  let exported = $state<Exported | null>(null)
  let busy = $state(false)
  let failure = $state<Failure | null>(null)

  /** The preset as a file the browser saves; plain text, never rendered. */
  const href = $derived(
    exported ? `data:application/toml;charset=utf-8,${encodeURIComponent(exported.content)}` : null,
  )

  async function run(): Promise<void> {
    busy = true
    failure = null
    exported = null
    try {
      exported = await api.exportPreset(project)
    } catch (error) {
      failure = failureOf(error)
    } finally {
      busy = false
    }
  }
</script>

<section aria-labelledby="preset-title" class="mt-6">
  <h2 id="preset-title" class="text-lg font-semibold tracking-tight">Share this setup</h2>
  <p class="mt-1 text-sm text-fg-muted">
    A preset file a teammate can start a project from: Odoo version and edition, addons repositories and branches,
    Python, PostgreSQL, Odoo settings and Smart Reload. Passwords, tokens and folders of this computer stay out.
  </p>
  <RepoPresets {project} {api} />
  <button
    type="button"
    class="mt-3 inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:opacity-60"
    disabled={busy}
    onclick={() => void run()}>{busy ? 'Exporting…' : 'Export preset'}</button
  >
  {#if failure}<FriendlyError {failure} {project} lead="Couldn't export the preset: " class="mt-2" />{/if}
  {#if exported && href}
    <div class="mt-3" data-testid="preset-export">
      <a
        {href}
        download={exported.file_name}
        class="inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken"
        >Save {exported.file_name}</a
      >
      {#if exported.left_out.length > 0}
        <h3 class="mt-3 text-sm font-medium">Left out</h3>
        <ul class="mt-1 list-disc pl-5 text-sm text-fg-muted">
          {#each exported.left_out as item, i (i)}
            <li><span class="text-fg">{item.item}</span>: {item.reason}</li>
          {/each}
        </ul>
      {:else}
        <p class="mt-2 text-sm text-fg-muted">Nothing was left out.</p>
      {/if}
      <details class="mt-3">
        <summary class="cursor-pointer text-sm">Show the file</summary>
        <pre class="mt-2 overflow-x-auto rounded-md bg-surface-sunken p-3 text-xs">{exported.content}</pre>
      </details>
    </div>
  {/if}
</section>
