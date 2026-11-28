<script lang="ts">
  import Modal from '../shell/Modal.svelte'
  import { shortcuts as defaultStore } from '../stores'
  import { isHelpShortcut, shortcutGroups, type ShortcutsStore } from './shortcuts.svelte'

  let { store = defaultStore, platform }: { store?: ShortcutsStore; platform?: string } = $props()

  const groups = $derived(shortcutGroups(platform))

  function onkeydown(event: KeyboardEvent): void {
    if (store.open || !isHelpShortcut(event)) return
    event.preventDefault()
    store.show()
  }
</script>

<svelte:window {onkeydown} />

{#if store.open}
  <Modal title="Keyboard shortcuts" onclose={() => store.hide()} testid="shortcuts-dialog">
    <div class="grid gap-5 sm:grid-cols-2">
      {#each groups as group, groupIndex (group.title)}
        <section aria-labelledby="shortcuts-group-{groupIndex}">
          <h3 id="shortcuts-group-{groupIndex}" class="mb-2 text-sm font-semibold">{group.title}</h3>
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
  </Modal>
{/if}
