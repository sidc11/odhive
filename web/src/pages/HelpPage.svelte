<script lang="ts">
  import { tick } from 'svelte'
  import HelpBlocks from '../lib/help/HelpBlocks.svelte'
  import {
    DOCS_URL,
    HELP_GROUPS,
    HELP_TOPICS,
    helpTopic,
    ISSUES_URL,
    REPO_URL,
    type HelpTopicId,
  } from '../lib/help/topics'
  import { routeHref, router } from '../lib/router.svelte'

  /** `null` = the list of topics. */
  let { topic: id, platform }: { topic: HelpTopicId | null; platform?: string } = $props()

  const topic = $derived(id === null ? null : helpTopic(id))
  const next = $derived.by(() => {
    if (id === null) return null
    const at = HELP_TOPICS.findIndex((entry) => entry.id === id)
    return HELP_TOPICS[at + 1] ?? null
  })

  const links = [
    { label: 'Documentation', hint: 'Install, command line and configuration', href: DOCS_URL },
    { label: 'Report a problem', hint: 'Open an issue on GitHub', href: ISSUES_URL },
    { label: 'Source code', hint: 'The OdHive repository on GitHub', href: REPO_URL },
  ]

  // A link to "/help/<topic>#<section>" lands on that section.
  $effect(() => {
    void id
    const hash = window.location.hash.slice(1)
    if (hash === '') return
    void tick().then(() => document.getElementById(hash)?.scrollIntoView())
  })

  const card = 'block rounded-lg border border-line bg-surface-raised p-4 hover:border-accent hover:bg-surface-sunken'
  const navItem =
    'block rounded-md px-2 py-1.5 text-sm text-fg-muted hover:bg-surface-sunken hover:text-fg aria-[current=page]:bg-accent-soft aria-[current=page]:font-medium aria-[current=page]:text-fg'
</script>

{#if topic === null}
  <h1 class="text-2xl font-semibold">Help</h1>
  <p class="mt-1 max-w-prose text-sm text-fg-muted">
    How to run Odoo with OdHive, and what to do when something goes wrong. This help comes with the app, so it works offline.
  </p>

  {#each HELP_GROUPS as group (group)}
    {@const topics = HELP_TOPICS.filter((entry) => entry.group === group)}
    <section aria-labelledby="help-group-{group.replace(/\W+/g, '-')}" class="mt-6">
      <h2 id="help-group-{group.replace(/\W+/g, '-')}" class="mb-2 text-sm font-semibold tracking-wide text-fg-muted uppercase">
        {group}
      </h2>
      <ul class="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
        {#each topics as entry (entry.id)}
          <li>
            <a href={routeHref({ name: 'help', topic: entry.id })} class="{card} h-full" onclick={router.link}>
              <span class="block font-medium text-fg">{entry.title}</span>
              <span class="mt-1 block text-sm text-fg-muted">{entry.summary}</span>
            </a>
          </li>
        {/each}
      </ul>
    </section>
  {/each}

  <section aria-labelledby="help-links" class="mt-6">
    <h2 id="help-links" class="mb-2 text-sm font-semibold tracking-wide text-fg-muted uppercase">Online</h2>
    <ul class="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
      {#each links as link (link.href)}
        <li>
          <a href={link.href} class="{card} h-full" target="_blank" rel="noopener noreferrer">
            <span class="flex items-center gap-1 font-medium text-fg"
              >{link.label}
              <svg viewBox="0 0 24 24" class="size-3.5 text-fg-muted" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
                ><path d="M7 17 17 7M9 7h8v8" /></svg
              ></span
            >
            <span class="mt-1 block text-sm text-fg-muted">{link.hint}</span>
            <span class="sr-only">(opens in a new tab)</span>
          </a>
        </li>
      {/each}
    </ul>
  </section>
{:else}
  <div class="lg:grid lg:grid-cols-[13rem_minmax(0,1fr)] lg:gap-8">
    <nav aria-label="Help topics" class="hidden lg:block">
      <a href={routeHref({ name: 'help', topic: null })} class="{navItem} font-medium text-fg" onclick={router.link}>All help</a>
      <ul class="mt-1 flex flex-col gap-0.5">
        {#each HELP_TOPICS as entry (entry.id)}
          <li>
            <a
              href={routeHref({ name: 'help', topic: entry.id })}
              class={navItem}
              aria-current={entry.id === topic.id ? 'page' : undefined}
              onclick={router.link}>{entry.title}</a
            >
          </li>
        {/each}
      </ul>
    </nav>

    <article aria-labelledby="help-title" class="min-w-0 max-w-prose">
      <a href={routeHref({ name: 'help', topic: null })} class="text-sm text-fg-muted hover:text-fg hover:underline lg:hidden" onclick={router.link}
        >← All help</a
      >
      <h1 id="help-title" class="text-2xl font-semibold">{topic.title}</h1>
      <p class="mt-1 text-sm text-fg-muted">{topic.summary}</p>

      {#if topic.sections.length > 3}
        <nav aria-label="On this page" class="mt-4 rounded-lg border border-line bg-surface-raised p-3">
          <p class="mb-1 text-xs font-semibold tracking-wide text-fg-muted uppercase">On this page</p>
          <ul class="flex flex-col gap-0.5 text-sm">
            {#each topic.sections as section (section.id)}
              <li><a href="#{section.id}" class="text-accent hover:underline">{section.heading}</a></li>
            {/each}
          </ul>
        </nav>
      {/if}

      {#each topic.sections as section (section.id)}
        <section id={section.id} aria-labelledby="{section.id}-heading" class="mt-6 scroll-mt-20">
          <h2 id="{section.id}-heading" class="text-lg font-semibold">{section.heading}</h2>
          <div class="mt-2 flex flex-col gap-3 text-sm leading-relaxed">
            <HelpBlocks blocks={section.blocks} {platform} />
          </div>
        </section>
      {/each}

      <footer class="mt-8 flex flex-wrap items-center justify-between gap-3 border-t border-line pt-4 text-sm">
        {#if next}
          <a href={routeHref({ name: 'help', topic: next.id })} class="font-medium text-accent hover:underline" onclick={router.link}
            >Next: {next.title} →</a
          >
        {:else}
          <a href={routeHref({ name: 'help', topic: null })} class="font-medium text-accent hover:underline" onclick={router.link}
            >All help</a
          >
        {/if}
        <a href={ISSUES_URL} class="text-fg-muted hover:text-fg hover:underline" target="_blank" rel="noopener noreferrer"
          >Report a problem<span class="sr-only"> (opens in a new tab)</span></a
        >
      </footer>
    </article>
  </div>
{/if}
