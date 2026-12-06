<script lang="ts">
  import MoreMenu, { type MenuItem } from '../dashboard/MoreMenu.svelte'
  import { helpTopic, ISSUES_URL } from '../help/topics'
  import { shortcutLabel } from '../palette/palette.svelte'
  import { routeHref, router, type Route } from '../router.svelte'
  import { desktopApp } from '../desktop'
  import { api, connection, palette, shortcuts, toasts } from '../stores'
  import ConnectionStatus from './ConnectionStatus.svelte'
  import { SIGN_OUT_HINT, signOut } from './signout'
  import ThemeToggle from './ThemeToggle.svelte'

  let {
    drawerOpen,
    onmenu,
    menuButton = $bindable(),
  }: { drawerOpen: boolean; onmenu: () => void; menuButton?: HTMLButtonElement } = $props()

  type Crumb = { label: string; href?: string }

  function crumbs(route: Route): Crumb[] {
    switch (route.name) {
      case 'dashboard':
        return [{ label: 'Dashboard' }]
      case 'new_project':
        return [{ label: 'New project' }]
      case 'new_from_preset':
        return [{ label: 'New project', href: routeHref({ name: 'new_project' }) }, { label: 'From preset' }]
      case 'environment':
        return [{ label: 'This machine' }]
      case 'ai_activity':
        return [{ label: 'AI activity' }]
      case 'project':
        return [{ label: route.project }]
      case 'instance':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: route.instance },
        ]
      case 'config':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: 'Odoo settings' },
        ]
      case 'features':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: 'Features' },
        ]
      case 'databases':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: 'Databases' },
        ]
      case 'mail':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: 'Mail' },
        ]
      case 'modules':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: 'Modules' },
        ]
      case 'tests':
        return [
          { label: route.project, href: routeHref({ name: 'project', project: route.project }) },
          { label: 'Tests' },
        ]
      case 'logs':
        return [{ label: 'Logs' }]
      case 'help':
        return route.topic === null
          ? [{ label: 'Help' }]
          : [{ label: 'Help', href: routeHref({ name: 'help', topic: null }) }, { label: helpTopic(route.topic).title }]
      case 'about':
        return [{ label: 'Help', href: routeHref({ name: 'help', topic: null }) }, { label: 'About' }]
      case 'not_found':
        return [{ label: 'Not found' }]
    }
  }

  const trail = $derived(crumbs(router.route))
  const shortcut = shortcutLabel()

  const helpItems: MenuItem[] = [
    { label: 'Help topics', href: routeHref({ name: 'help', topic: null }) },
    { label: 'Getting started', href: routeHref({ name: 'help', topic: 'getting-started' }) },
    { label: 'Troubleshooting', href: routeHref({ name: 'help', topic: 'troubleshooting' }) },
    { label: 'Keyboard shortcuts', onselect: () => shortcuts.show(), title: 'Press ? anywhere' },
    { label: 'Report a problem', href: ISSUES_URL, external: true },
    { label: 'About OdHive', href: routeHref({ name: 'about' }) },
    // The desktop window signs itself in with the API token: no sign-out there.
    ...(desktopApp() === null ? [{ label: 'Sign out', onselect: () => void signOut(api, toasts), title: SIGN_OUT_HINT }] : []),
  ]
</script>

<header class="sticky top-0 z-30 flex h-14 items-center gap-2 border-b border-line bg-surface/90 px-2 backdrop-blur md:px-6">
  <button
    bind:this={menuButton}
    type="button"
    class="inline-flex size-9 items-center justify-center rounded-md text-fg-muted hover:bg-surface-sunken hover:text-fg md:hidden"
    aria-label="Open navigation"
    aria-expanded={drawerOpen}
    aria-controls="nav-drawer"
    onclick={onmenu}
  >
    <svg viewBox="0 0 24 24" class="size-5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true">
      <path d="M4 6h16M4 12h16M4 18h16" />
    </svg>
  </button>

  <nav aria-label="Breadcrumb" class="min-w-0 flex-1">
    <ol class="flex min-w-0 items-center gap-1.5 text-sm">
      {#each trail as crumb, index (index)}
        {#if index > 0}
          <li aria-hidden="true" class="text-fg-muted">/</li>
        {/if}
        <li class="min-w-0 truncate {index === trail.length - 1 ? 'font-medium' : 'text-fg-muted'}">
          {#if crumb.href}
            <a href={crumb.href} class="hover:text-fg hover:underline" onclick={router.link}>{crumb.label}</a>
          {:else}
            <span aria-current="page">{crumb.label}</span>
          {/if}
        </li>
      {/each}
    </ol>
  </nav>

  <ConnectionStatus {connection} />
  <button
    type="button"
    class="inline-flex size-9 items-center justify-center gap-2 rounded-md text-sm text-fg-muted hover:bg-surface-sunken hover:text-fg sm:w-auto sm:border sm:border-line sm:px-2.5"
    aria-haspopup="dialog"
    aria-keyshortcuts="Control+K Meta+K"
    title="Command palette ({shortcut})"
    onclick={() => palette.show()}
  >
    <svg viewBox="0 0 24 24" class="size-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"
      ><circle cx="11" cy="11" r="6.5" /><path d="m16 16 4 4" /></svg
    >
    <!-- The name includes the visible shortcut (WCAG 2.5.3, label in name). -->
    <span class="sr-only">Command palette</span>
    <kbd class="hidden font-sans text-xs sm:inline">{shortcut}</kbd>
  </button>
  <MoreMenu
    label="Help"
    name="Help"
    items={helpItems}
    buttonClass="inline-flex size-9 items-center justify-center rounded-md text-fg-muted hover:bg-surface-sunken hover:text-fg"
    buttonTitle="Help"
  >
    {#snippet button()}
      <svg viewBox="0 0 24 24" class="size-5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
        ><circle cx="12" cy="12" r="9" /><path d="M9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6v.6M12 17h.01" /></svg
      >
    {/snippet}
  </MoreMenu>
  <ThemeToggle />
</header>
