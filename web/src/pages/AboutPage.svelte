<script lang="ts">
  import { onMount } from 'svelte'
  import type { ApiClient } from '../lib/api/client'
  import {
    AUTHOR,
    CRATES,
    filterParts,
    LICENSE,
    licenseCounts,
    RELEASES_URL,
    safeUrl,
    WEB_PARTS,
    type ThirdParty,
  } from '../lib/help/about'
  import { desktopApp, type DesktopApp } from '../lib/desktop'
  import { ISSUES_URL, REPO_URL } from '../lib/help/topics'
  import { api as defaultApi } from '../lib/stores'

  let {
    api = defaultApi,
    desktop = desktopApp(),
  }: { api?: Pick<ApiClient, 'health'>; desktop?: DesktopApp | null } = $props()

  // Set once the button was pressed: the app answers in its own dialog.
  let asked = $state(false)
  function checkForUpdates() {
    if (!desktop) return
    desktop.checkForUpdates()
    asked = true
  }

  type Version = { status: 'loading' } | { status: 'ready'; version: string } | { status: 'error' }
  let version: Version = $state({ status: 'loading' })

  onMount(() => {
    api.health().then(
      (health) => (version = { status: 'ready', version: health.version }),
      () => (version = { status: 'error' }),
    )
  })

  let query = $state('')
  const shown = $derived(filterParts(CRATES, query))
  const counts = licenseCounts(CRATES)

  const links = [
    { label: 'Source code', href: REPO_URL },
    { label: 'Releases', href: RELEASES_URL },
    { label: 'Report a problem', href: ISSUES_URL },
  ]

  const section = 'mt-6 rounded-lg border border-line bg-surface-raised p-5'
  const heading = 'text-lg font-semibold tracking-tight'
  const link = 'text-link hover:underline'
</script>

{#snippet outside(href: string, label: string, extra = '')}
  <a {href} class="{link} {extra}" target="_blank" rel="noopener noreferrer">{label}<span class="sr-only"> (opens in a new tab)</span></a>
{/snippet}

{#snippet part(entry: ThirdParty)}
  {const url = $derived(safeUrl(entry.url))}
  <li class="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 border-b border-line py-1.5 last:border-b-0">
    {#if url}
      {@render outside(url, entry.name, 'font-medium break-all')}
    {:else}
      <span class="font-medium break-all">{entry.name}</span>
    {/if}
    {#if entry.version}<span class="text-xs text-fg-muted">{entry.version}</span>{/if}
    <span class="ml-auto text-xs text-fg-muted">{entry.license}</span>
  </li>
{/snippet}

<div class="max-w-prose">
  <div aria-hidden="true" data-testid="about-logo">
    <img src="/odhive-wordmark.svg" alt="" class="h-12 w-auto dark:hidden" width="170" height="48" />
    <img src="/odhive-wordmark-dark.svg" alt="" class="hidden h-12 w-auto dark:block" width="170" height="48" />
  </div>
  <h1 class="mt-4 text-2xl font-semibold tracking-tight">About OdHive</h1>
  <p class="mt-1 text-sm text-fg-muted">Run Odoo 19 and 20 for development on your own machine, without Docker.</p>

  <dl class="mt-4 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm" data-testid="about-facts">
    <dt class="text-fg-muted">Version</dt>
    <dd data-testid="about-version">
      {#if version.status === 'loading'}
        <span class="text-fg-muted">Checking…</span>
      {:else if version.status === 'ready'}
        {version.version}
      {:else}
        <span class="text-fg-muted">Couldn't read the version. Is OdHive still running?</span>
      {/if}
    </dd>
    {#if desktop}
      <dt class="text-fg-muted">Desktop app</dt>
      <dd data-testid="about-desktop-version">{desktop.version}</dd>
    {/if}
    <dt class="text-fg-muted">Built by</dt>
    <dd data-testid="about-credit">
      {AUTHOR.name} ({@render outside(AUTHOR.url, `@${AUTHOR.handle}`)})
    </dd>
    <dt class="text-fg-muted">License</dt>
    <dd>{@render outside(LICENSE.url, LICENSE.name)}</dd>
  </dl>

  <ul class="mt-4 flex flex-wrap gap-x-4 gap-y-1 text-sm">
    {#each links as entry (entry.href)}
      <li>{@render outside(entry.href, entry.label)}</li>
    {/each}
  </ul>

  <section aria-labelledby="about-updates" class={section}>
    <h2 id="about-updates" class={heading}>Updates</h2>
    {#if desktop}
      <p id="about-updates-note" class="mt-1 text-sm text-fg-muted">
        The desktop app looks for a new version once a day. Updates are signed, and nothing is installed until you say so.
      </p>
      <button
        type="button"
        class="mt-3 rounded-md border border-line px-3 py-1.5 text-sm hover:bg-surface"
        aria-describedby="about-updates-note"
        onclick={checkForUpdates}>Check for updates</button
      >
      <p class="mt-2 text-sm text-fg-muted" role="status" data-testid="about-updates-status">
        {#if asked}Checking… OdHive answers in its own window.{/if}
      </p>
    {:else}
      <p id="about-updates-note" class="mt-1 text-sm text-fg-muted">
        A browser tab can't check for updates. The OdHive desktop app can (Help → Check for Updates); new versions are also on
        the releases page.
      </p>
      <button
        type="button"
        class="mt-3 rounded-md border border-line px-3 py-1.5 text-sm disabled:cursor-not-allowed disabled:opacity-60"
        disabled
        aria-describedby="about-updates-note">Check for updates</button
      >
    {/if}
  </section>

  <section aria-labelledby="about-thanks" class={section}>
    <h2 id="about-thanks" class={heading}>Built with</h2>
    <p class="mt-1 text-sm text-fg-muted">OdHive is made from free software by many people. Thank you.</p>

    <h3 class="mt-4 text-sm font-semibold">In the web page</h3>
    <ul class="mt-1 text-sm" aria-label="Web parts">
      {#each WEB_PARTS as entry (entry.name)}
        {@render part(entry)}
      {/each}
    </ul>

    <details class="group mt-4" data-testid="about-crates">
      <summary class="cursor-pointer text-sm font-semibold marker:content-none">
        <span aria-hidden="true" class="inline-block group-open:rotate-90">▸</span> In the program: {CRATES.length} Rust crates
      </summary>
      <p class="mt-2 text-xs text-fg-muted">
        {counts.map((entry) => `${entry.license} (${entry.count})`).join(' · ')}
      </p>
      <label class="mt-3 block text-sm">
        <span class="text-fg-muted">Find a crate or license</span>
        <input
          type="search"
          bind:value={query}
          class="mt-1 block w-full rounded-md border border-line bg-surface px-2 py-1.5 text-sm"
          autocomplete="off"
          spellcheck="false"
        />
      </label>
      <p class="sr-only" aria-live="polite">{shown.length} of {CRATES.length} crates shown</p>
      {#if shown.length === 0}
        <p class="mt-2 text-sm text-fg-muted">No crate matches “{query.trim()}”.</p>
      {:else}
        <ul class="mt-2 text-sm" aria-label="Rust crates">
          {#each shown as entry (`${entry.name}@${entry.version}`)}
            {@render part(entry)}
          {/each}
        </ul>
      {/if}
    </details>
  </section>
</div>
