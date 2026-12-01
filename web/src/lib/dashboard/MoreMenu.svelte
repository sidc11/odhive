<script lang="ts" module>
  export interface MenuItem {
    label: string
    /** A link (opens in this tab unless `external`), or a button's action. */
    href?: string
    external?: boolean
    onselect?: () => void
    disabled?: boolean
    title?: string
  }
</script>

<script lang="ts">
  import { tick, type Snippet } from 'svelte'
  import { router } from '../router.svelte'

  let {
    label,
    items,
    name = `More for ${label}`,
    button,
    buttonClass = 'inline-flex min-h-9 items-center gap-1 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken',
    buttonTitle,
  }: {
    label: string
    items: MenuItem[]
    /** Accessible name of the button and the menu. */
    name?: string
    /** What the button shows instead of "More ▾". */
    button?: Snippet
    buttonClass?: string
    buttonTitle?: string
  } = $props()

  let open = $state(false)
  let toggle: HTMLButtonElement | undefined = $state()
  let menu: HTMLElement | undefined = $state()
  const uid = $props.id()

  function entries(): HTMLElement[] {
    return [...(menu?.querySelectorAll<HTMLElement>('[role="menuitem"]:not([aria-disabled="true"])') ?? [])]
  }

  async function show(focus: 'first' | 'last' = 'first'): Promise<void> {
    open = true
    await tick()
    const all = entries()
    ;(focus === 'first' ? all[0] : all[all.length - 1])?.focus()
  }

  function close(refocus = true): void {
    if (!open) return
    open = false
    if (refocus) toggle?.focus()
  }

  function onmenukey(event: KeyboardEvent): void {
    const all = entries()
    const at = all.indexOf(document.activeElement as HTMLElement)
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      const step = event.key === 'ArrowDown' ? 1 : -1
      all[(at + step + all.length) % all.length]?.focus()
    } else if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault()
      ;(event.key === 'Home' ? all[0] : all[all.length - 1])?.focus()
    } else if (event.key === 'Escape') {
      event.preventDefault()
      event.stopPropagation()
      close()
    } else if (event.key === 'Tab') {
      close(false)
    }
  }

  function ontogglekey(event: KeyboardEvent): void {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      void show(event.key === 'ArrowDown' ? 'first' : 'last')
    }
  }

  function select(item: MenuItem, event: MouseEvent): void {
    if (item.disabled) {
      event.preventDefault()
      return
    }
    if (item.href && !item.external) router.link(event)
    close(item.href === undefined)
    item.onselect?.()
  }

  function onwindowclick(event: MouseEvent): void {
    if (!open) return
    const target = event.target as Node
    if (!menu?.contains(target) && !toggle?.contains(target)) close(false)
  }

  const item =
    'flex min-h-9 w-full items-center rounded-md px-3 text-left text-sm hover:bg-surface-sunken focus:bg-surface-sunken focus:outline-none aria-disabled:cursor-not-allowed aria-disabled:opacity-50'
</script>

<svelte:window onclick={onwindowclick} />

<div class="relative">
  <button
    bind:this={toggle}
    type="button"
    class={buttonClass}
    title={buttonTitle}
    aria-label={name}
    aria-haspopup="menu"
    aria-expanded={open}
    aria-controls={open ? `${uid}-menu` : undefined}
    onclick={() => (open ? close() : void show())}
    onkeydown={ontogglekey}
  >
    {#if button}
      {@render button()}
    {:else}
      More
      <svg viewBox="0 0 24 24" class="size-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"
        ><path d="M6 9l6 6 6-6" /></svg
      >
    {/if}
  </button>
  {#if open}
    <div
      bind:this={menu}
      id="{uid}-menu"
      role="menu"
      tabindex="-1"
      aria-label={name}
      class="absolute right-0 z-30 mt-1 flex min-w-48 flex-col rounded-md border border-line bg-surface-raised p-1 shadow-lg"
      onkeydown={onmenukey}
    >
      {#each items as entry (entry.label)}
        {#if entry.href !== undefined}
          <a
            role="menuitem"
            tabindex="-1"
            class={item}
            href={entry.href}
            title={entry.title}
            aria-disabled={entry.disabled ? 'true' : undefined}
            target={entry.external ? '_blank' : undefined}
            rel={entry.external ? 'noopener noreferrer' : undefined}
            onclick={(event) => select(entry, event)}>{entry.label}</a
          >
        {:else}
          <button
            type="button"
            role="menuitem"
            tabindex="-1"
            class={item}
            title={entry.title}
            aria-disabled={entry.disabled ? 'true' : undefined}
            onclick={(event) => select(entry, event)}>{entry.label}</button
          >
        {/if}
      {/each}
    </div>
  {/if}
</div>
