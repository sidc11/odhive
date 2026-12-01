<script lang="ts">
  import { router } from '../router.svelte'
  import { parseInline } from './markup'

  /** Help text in the inline markup of markup.ts, rendered as text only. */
  let { text }: { text: string } = $props()

  const parts = $derived(parseInline(text))
  const link = 'font-medium text-link underline-offset-2 hover:underline'
</script>

{#each parts as part, index (index)}{#if part.kind === 'text'}{part.text}{:else if part.kind === 'strong'}<strong
      class="font-semibold text-fg">{part.text}</strong
    >{:else if part.kind === 'code'}<code class="rounded-md bg-surface-sunken px-1 font-mono text-[0.9em] break-words"
      >{part.text}</code
    >{:else if part.target === 'external'}<a href={part.href} class={link} target="_blank" rel="noopener noreferrer"
      >{part.text}<span class="sr-only"> (opens in a new tab)</span></a
    >{:else if part.target === 'in_app'}<a href={part.href} class={link} onclick={router.link}>{part.text}</a
    >{:else}<a href={part.href} class={link}>{part.text}</a>{/if}{/each}
