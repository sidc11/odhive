<script lang="ts">
  import type { ApiClient } from '../api/client'

  let { project, instances, api }: { project: string; instances: string[]; api: ApiClient } = $props()

  /** Instances whose logs are left out (all are in by default). */
  let excluded = $state<string[]>([])
  let postgres = $state(true)
  let sql = $state(false)

  const chosen = $derived(instances.filter((id) => !excluded.includes(id)))
  const href = $derived(api.debugBundleUrl(project, { instances: chosen, sql, postgres }))

  function toggle(id: string, on: boolean): void {
    excluded = on ? excluded.filter((x) => x !== id) : [...excluded, id]
  }
</script>

<section aria-labelledby="bundle-title" class="mt-6">
  <h2 id="bundle-title" class="text-lg font-semibold tracking-tight">Debug bundle</h2>
  <p class="mt-1 text-sm text-fg-muted">
    A zip for a bug report: odhive.toml, odoo.conf, versions and environment checks, and the logs chosen below.
    Passwords, tokens and keys are masked; look the files over before sharing them.
  </p>
  <fieldset class="mt-3 flex flex-wrap gap-x-5 gap-y-2 text-sm">
    <legend class="sr-only">What goes in</legend>
    {#each instances as id (id)}
      <label class="inline-flex items-center gap-2">
        <input
          type="checkbox"
          checked={!excluded.includes(id)}
          onchange={(event) => toggle(id, event.currentTarget.checked)}
        />
        Log of {id}
      </label>
    {/each}
    <label class="inline-flex items-center gap-2">
      <input type="checkbox" bind:checked={postgres} />
      PostgreSQL server log
    </label>
    <label class="inline-flex items-center gap-2">
      <input type="checkbox" bind:checked={sql} aria-describedby="bundle-sql-hint" />
      SQL query lines
    </label>
  </fieldset>
  {#if sql}
    <p id="bundle-sql-hint" class="mt-2 text-sm text-state-crashed">
      SQL lines can hold the values queries were run with; known secrets and password hashes are masked, other data
      is not.
    </p>
  {:else}
    <p id="bundle-sql-hint" class="sr-only">SQL query lines are left out.</p>
  {/if}
  <a
    {href}
    download
    class="mt-3 inline-flex min-h-9 items-center rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken"
    >Download debug bundle</a
  >
</section>
