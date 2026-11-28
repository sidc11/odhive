<script lang="ts">
  import { shortcutGroups } from './shortcuts.svelte'

  /** `level` is the heading level of the group titles. */
  let { platform, level = 3 }: { platform?: string; level?: 2 | 3 } = $props()

  const groups = $derived(shortcutGroups(platform))
  const uid = $props.id()
</script>

<div class="grid gap-5 sm:grid-cols-2">
  {#each groups as group, groupIndex (group.title)}
    <section aria-labelledby="{uid}-group-{groupIndex}">
      <svelte:element this={level === 2 ? 'h2' : 'h3'} id="{uid}-group-{groupIndex}" class="mb-2 text-sm font-semibold">
        {group.title}
      </svelte:element>
      <dl class="grid gap-1.5 text-sm">
        {#each group.shortcuts as shortcut (shortcut.does)}
          <div class="flex items-start justify-between gap-3">
            <dt class="text-fg-muted">{shortcut.does}</dt>
            <dd class="flex shrink-0 flex-wrap justify-end gap-1">
              {#each shortcut.keys as combo, comboIndex (comboIndex)}
                {#if comboIndex > 0}<span class="text-xs text-fg-muted">or</span>{/if}
                <span class="inline-flex gap-0.5">
                  {#each combo as key, keyIndex (keyIndex)}
                    <kbd class="rounded border border-line bg-surface-sunken px-1.5 py-0.5 font-sans text-xs">{key}</kbd>
                  {/each}
                </span>
              {/each}
            </dd>
          </div>
        {/each}
      </dl>
    </section>
  {/each}
</div>
