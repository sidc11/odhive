<script lang="ts">
  import ShortcutList from '../shortcuts/ShortcutList.svelte'
  import HelpText from './HelpText.svelte'
  import type { Block } from './topics'

  let { blocks, platform }: { blocks: Block[]; platform?: string } = $props()
</script>

{#each blocks as block, index (index)}
  {#if block.kind === 'p'}
    <p><HelpText text={block.text} /></p>
  {:else if block.kind === 'steps'}
    <ol class="flex list-decimal flex-col gap-1.5 pl-5 marker:text-fg-muted">
      {#each block.items as item, itemIndex (itemIndex)}
        <li><HelpText text={item} /></li>
      {/each}
    </ol>
  {:else if block.kind === 'list'}
    <ul class="flex list-disc flex-col gap-1.5 pl-5 marker:text-fg-muted">
      {#each block.items as item, itemIndex (itemIndex)}
        <li><HelpText text={item} /></li>
      {/each}
    </ul>
  {:else if block.kind === 'command'}
    <pre class="rounded-md border border-line bg-surface-sunken px-3 py-2 font-mono text-sm whitespace-pre-wrap break-all"><code
        >{block.command}</code
      ></pre>
  {:else if block.kind === 'tip'}
    <p class="rounded-md border-l-4 border-accent bg-accent-soft px-3 py-2">
      <span class="font-semibold">Tip:&nbsp;</span><HelpText text={block.text} />
    </p>
  {:else}
    <ShortcutList {platform} level={3} />
  {/if}
{/each}
