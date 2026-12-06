<script lang="ts">
  // Presets committed in the project's addons repositories
  // (`.odhive/preset.toml`). Only offered: opening one fills "New project
  // from preset…" with its text, which is reviewed like any other preset
  // before anything runs. Everything from the repository is shown as text.
  import type { RepoPreset } from '../api'
  import type { ApiClient } from '../api/client'
  import { routeHref, router } from '../router.svelte'

  let { project, api }: { project: string; api: Pick<ApiClient, 'repoPresets'> } = $props()

  let found = $state<RepoPreset[]>([])

  $effect(() => {
    const name = project
    let current = true
    found = []
    api.repoPresets(name).then(
      (list) => {
        if (current) found = Array.isArray(list) ? list : []
      },
      () => {
        // Only an offer: without it the page works as before.
      },
    )
    return () => {
      current = false
    }
  })
</script>

{#if found.length > 0}
  <div class="mt-3 flex flex-col gap-2" data-testid="repo-presets">
    {#each found as preset, i (i)}
      <div class="rounded-md border border-line p-3 text-sm">
        {#if preset.problem === null}
          <p>
            The repository <span class="font-medium">{preset.repo_name}</span> shares a setup in
            <code class="text-xs">{preset.file}</code>{#if preset.preset_name}
              ({preset.preset_name}{#if preset.odoo_version}, Odoo {preset.odoo_version}{/if}){/if}.
          </p>
          <a
            href={routeHref({ name: 'new_from_preset', from: { project, repo: i } })}
            class="mt-2 inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken"
            onclick={router.link}>New project from this preset…</a
          >
        {:else}
          <p>
            The repository <span class="font-medium">{preset.repo_name}</span> has
            <code class="text-xs">{preset.file}</code>, but it can't be offered: {preset.problem}
          </p>
        {/if}
      </div>
    {/each}
  </div>
{/if}
