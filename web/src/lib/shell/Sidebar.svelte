<script lang="ts">
  import Skeleton from './Skeleton.svelte'
  import { worstStatus } from '../environment.svelte'
  import { environment, mailAlerts, projects } from '../stores'
  import { routeHref, router } from '../router.svelte'
  import { instanceState, upCount } from '../status'
  import StatusDot from './StatusDot.svelte'

  /** Called after a link is followed (closes the drawer on small screens). */
  let { onnavigate }: { onnavigate?: () => void } = $props()

  const route = $derived(router.route)
  /** Shown once a check has run (the wizard and the page run it). */
  const envWorst = $derived(environment.report ? worstStatus(environment.report.checks) : null)

  function follow(event: MouseEvent): void {
    router.link(event)
    onnavigate?.()
  }

  const item =
    'flex min-h-8 items-center gap-2 rounded-md px-2 text-sm text-fg-muted hover:bg-surface-sunken hover:text-fg aria-[current=page]:bg-surface-sunken aria-[current=page]:font-medium aria-[current=page]:text-fg'
</script>

<div class="flex h-full flex-col gap-6 overflow-y-auto px-3 py-4">
  <a href="/" class="flex items-center gap-2 px-2 text-base font-semibold tracking-tight text-fg" onclick={follow}>
    <img src="/odhive-mark.svg" alt="" class="size-6 dark:hidden" />
    <img src="/odhive-mark-dark.svg" alt="" class="hidden size-6 dark:block" />
    <span>OdHive</span>
  </a>

  <nav aria-label="Main" class="flex flex-1 flex-col gap-6">
    <div class="flex flex-col gap-0.5">
    <a href="/" class={item} aria-current={route.name === 'dashboard' ? 'page' : undefined} onclick={follow}>
      Dashboard
    </a>
    <a
      href={routeHref({ name: 'logs', panes: [] })}
      class={item}
      aria-current={route.name === 'logs' ? 'page' : undefined}
      onclick={follow}
    >
      Logs
    </a>
    <a
      href={routeHref({ name: 'environment' })}
      class={item}
      aria-current={route.name === 'environment' ? 'page' : undefined}
      onclick={follow}
    >
      <span class="flex-1">This machine</span>
      {#if envWorst === 'error' || envWorst === 'warning'}
        <span
          class="inline-block size-2 shrink-0 rounded-full {envWorst === 'error' ? 'bg-state-crashed' : 'bg-level-warning'}"
          aria-hidden="true"
        ></span>
        <span class="sr-only">{envWorst === 'error' ? '(problems found)' : '(warnings)'}</span>
      {/if}
    </a>
    <a
      href={routeHref({ name: 'ai_activity' })}
      class={item}
      aria-current={route.name === 'ai_activity' ? 'page' : undefined}
      onclick={follow}
    >
      AI activity
    </a>
    </div>

    <section aria-labelledby="nav-projects" class="flex flex-col gap-1">
      <div class="flex items-center justify-between gap-2">
        <h2 id="nav-projects" class="px-2 text-xs font-medium text-fg-muted">
          Projects
        </h2>
        <a
          href={routeHref({ name: 'new_project' })}
          class="inline-flex size-7 items-center justify-center rounded-md text-fg-muted hover:bg-surface-sunken hover:text-fg aria-[current=page]:bg-surface-sunken aria-[current=page]:text-fg"
          aria-current={route.name === 'new_project' ? 'page' : undefined}
          title="New project"
          onclick={follow}
        >
          <svg viewBox="0 0 24 24" class="size-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"
            ><path d="M12 5v14M5 12h14" /></svg
          >
          <span class="sr-only">New project</span>
        </a>
      </div>

      {#if projects.state.status === 'loading'}
        <Skeleton label="Loading projects…" count={2} class="px-2 py-1" />
      {:else if projects.state.status === 'error'}
        <p class="px-2 text-sm text-state-crashed" role="alert">{projects.state.message}</p>
      {:else if projects.state.projects.length === 0}
        <p class="px-2 text-sm text-fg-muted">No projects yet.</p>
      {:else}
        <ul class="flex flex-col gap-0.5">
          {#each projects.state.projects as project (project.name)}
            {const up = $derived(upCount(project))}
            <li>
              <a
                href={routeHref({ name: 'project', project: project.name })}
                class="{item} text-fg"
                aria-current={route.name === 'project' && route.project === project.name ? 'page' : undefined}
                onclick={follow}
              >
                <span class="min-w-0 flex-1 truncate" title={project.name}>{project.name}</span>
                {#if mailAlerts.count(project.name) > 0}
                  <span
                    class="rounded-full border border-line px-1.5 text-xs font-medium text-fg tabular-nums"
                    title="{mailAlerts.count(project.name)} new mail"
                    >{mailAlerts.count(project.name)}<span class="sr-only"> new mail</span></span
                  >
                {/if}
                {#if project.instances.length > 0}
                  <span class="text-xs text-fg-muted tabular-nums" title="{up} of {project.instances.length} running">
                    {up}/{project.instances.length}
                  </span>
                {/if}
              </a>
              {#if project.instances.length > 0}
                <ul class="ml-3 flex flex-col gap-0.5 border-l border-line pl-2">
                  {#each project.instances as instance (instance.id)}
                    <li>
                      <a
                        href={routeHref({ name: 'instance', project: project.name, instance: instance.id })}
                        class="{item} text-fg-muted"
                        aria-current={route.name === 'instance' &&
                        route.project === project.name &&
                        route.instance === instance.id
                          ? 'page'
                          : undefined}
                        onclick={follow}
                      >
                        <StatusDot state={instanceState(instance)} />
                        <span class="min-w-0 flex-1 truncate" title={instance.id}>{instance.id}</span>
                      </a>
                    </li>
                  {/each}
                </ul>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </section>

    <a
      href={routeHref({ name: 'help', topic: null })}
      class="{item} mt-auto"
      aria-current={route.name === 'help' || route.name === 'about' ? 'page' : undefined}
      onclick={follow}
    >
      Help
    </a>
  </nav>
</div>
