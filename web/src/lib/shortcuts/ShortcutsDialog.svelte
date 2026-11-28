<script lang="ts">
  import Modal from '../shell/Modal.svelte'
  import { shortcuts as defaultStore } from '../stores'
  import ShortcutList from './ShortcutList.svelte'
  import { isHelpShortcut, type ShortcutsStore } from './shortcuts.svelte'

  let { store = defaultStore, platform }: { store?: ShortcutsStore; platform?: string } = $props()

  function onkeydown(event: KeyboardEvent): void {
    if (store.open || !isHelpShortcut(event)) return
    event.preventDefault()
    store.show()
  }
</script>

<svelte:window {onkeydown} />

{#if store.open}
  <Modal title="Keyboard shortcuts" onclose={() => store.hide()} testid="shortcuts-dialog">
    <ShortcutList {platform} />
  </Modal>
{/if}
