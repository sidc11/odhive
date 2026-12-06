// Client-side routes on the History API. The server answers every path
// without a file extension with the app shell, so deep links reload fine.
import { isHelpTopicId, type HelpTopicId } from './help/topics'

export type Route =
  | { name: 'dashboard' }
  | { name: 'new_project' }
  /** `from` = a preset committed in one of a project's repositories. */
  | { name: 'new_from_preset'; from?: RepoPresetRef }
  | { name: 'environment' }
  /** Every call AI tools made through `odhive mcp`; Disconnect all. */
  | { name: 'ai_activity' }
  | { name: 'project'; project: string }
  | { name: 'instance'; project: string; instance: string }
  | { name: 'config'; project: string }
  | { name: 'databases'; project: string }
  | { name: 'mail'; project: string }
  | { name: 'modules'; project: string }
  | { name: 'tests'; project: string }
  | { name: 'features'; project: string }
  | { name: 'logs'; panes: LogPane[] }
  /** `topic: null` = the list of help topics. */
  | { name: 'help'; topic: HelpTopicId | null }
  | { name: 'about' }
  | { name: 'not_found'; path: string }

/** A repository preset: the `repo`-th entry of the project's repository presets. */
export interface RepoPresetRef {
  project: string
  repo: number
}

/** One log of the split view. */
export interface LogPane {
  project: string
  instance: string
}

/** Most logs the split view shows side by side. */
export const MAX_PANES = 4

function segment(raw: string): string | null {
  try {
    const value = decodeURIComponent(raw)
    return value === '' || value.includes('/') ? null : value
  } catch {
    return null
  }
}

export function parseRoute(path: string): Route {
  const parts = path.split('/').filter((part) => part !== '')
  const notFound: Route = { name: 'not_found', path }
  if (parts.length === 0) return { name: 'dashboard' }
  // Not below /projects/: "new" is a valid project name.
  if (parts.length === 1 && parts[0] === 'new') return { name: 'new_project' }
  if (parts.length === 2 && parts[0] === 'new' && parts[1] === 'preset') return { name: 'new_from_preset' }
  // /new/preset/<project>/<n>: the n-th preset of the project's repositories.
  if (parts.length === 4 && parts[0] === 'new' && parts[1] === 'preset') {
    const project = segment(parts[2] ?? '')
    const repo = /^(0|[1-9][0-9]{0,2})$/.test(parts[3] ?? '') ? Number(parts[3]) : null
    return project !== null && repo !== null ? { name: 'new_from_preset', from: { project, repo } } : notFound
  }
  if (parts.length === 1 && parts[0] === 'environment') return { name: 'environment' }
  if (parts.length === 1 && parts[0] === 'ai-activity') return { name: 'ai_activity' }
  if (parts[0] === 'help') {
    if (parts.length === 1) return { name: 'help', topic: null }
    // Not a topic: About has its own page.
    if (parts.length === 2 && parts[1] === 'about') return { name: 'about' }
    const topic = parts.length === 2 ? segment(parts[1] ?? '') : null
    return topic !== null && isHelpTopicId(topic) ? { name: 'help', topic } : notFound
  }
  // /logs/<project>/<instance>/<project>/<instance>…
  if (parts[0] === 'logs') {
    const rest = parts.slice(1).map(segment)
    if (rest.length % 2 !== 0 || rest.length > MAX_PANES * 2) return notFound
    const panes: LogPane[] = []
    for (let i = 0; i < rest.length; i += 2) {
      const project = rest[i]
      const instance = rest[i + 1]
      if (project == null || instance == null) return notFound
      panes.push({ project, instance })
    }
    return { name: 'logs', panes }
  }
  if (parts[0] !== 'projects') return notFound

  const project = parts[1] === undefined ? null : segment(parts[1])
  if (project === null) return notFound
  if (parts.length === 2) return { name: 'project', project }
  if (parts.length === 3 && parts[2] === 'config') return { name: 'config', project }
  if (parts.length === 3 && parts[2] === 'databases') return { name: 'databases', project }
  if (parts.length === 3 && parts[2] === 'mail') return { name: 'mail', project }
  if (parts.length === 3 && parts[2] === 'modules') return { name: 'modules', project }
  if (parts.length === 3 && parts[2] === 'tests') return { name: 'tests', project }
  if (parts.length === 3 && parts[2] === 'features') return { name: 'features', project }

  const instance = parts[3] === undefined ? null : segment(parts[3])
  if (parts.length === 4 && parts[2] === 'instances' && instance !== null) {
    return { name: 'instance', project, instance }
  }
  return notFound
}

export function routeHref(route: Exclude<Route, { name: 'not_found' }>): string {
  switch (route.name) {
    case 'dashboard':
      return '/'
    case 'new_project':
      return '/new'
    case 'new_from_preset':
      return route.from ? `/new/preset/${encodeURIComponent(route.from.project)}/${route.from.repo}` : '/new/preset'
    case 'environment':
      return '/environment'
    case 'ai_activity':
      return '/ai-activity'
    case 'project':
      return `/projects/${encodeURIComponent(route.project)}`
    case 'instance':
      return `/projects/${encodeURIComponent(route.project)}/instances/${encodeURIComponent(route.instance)}`
    case 'config':
      return `/projects/${encodeURIComponent(route.project)}/config`
    case 'databases':
      return `/projects/${encodeURIComponent(route.project)}/databases`
    case 'mail':
      return `/projects/${encodeURIComponent(route.project)}/mail`
    case 'modules':
      return `/projects/${encodeURIComponent(route.project)}/modules`
    case 'tests':
      return `/projects/${encodeURIComponent(route.project)}/tests`
    case 'features':
      return `/projects/${encodeURIComponent(route.project)}/features`
    case 'help':
      return route.topic === null ? '/help' : `/help/${route.topic}`
    case 'about':
      return '/help/about'
    case 'logs':
      return ['/logs', ...route.panes.flatMap((pane) => [pane.project, pane.instance].map(encodeURIComponent))].join(
        '/',
      )
  }
}

export class Router {
  path = $state('/')
  route: Route = $derived(parseRoute(this.path))

  constructor() {
    this.path = window.location.pathname
    window.addEventListener('popstate', () => {
      this.path = window.location.pathname
    })
  }

  navigate(href: string, options: { replace?: boolean } = {}): void {
    // A throwaway parse, never stored or mutated, so it needs no reactivity.
    // eslint-disable-next-line svelte/prefer-svelte-reactivity
    const url = new URL(href, window.location.origin)
    if (url.origin !== window.location.origin) return
    if (options.replace) window.history.replaceState(null, '', url)
    else if (url.pathname !== this.path) window.history.pushState(null, '', url)
    this.path = url.pathname
  }

  /** Click handler for in-app links: plain left clicks stay in the app. */
  link = (event: MouseEvent): void => {
    if (event.defaultPrevented || event.button !== 0) return
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
    const anchor = event.currentTarget
    if (!(anchor instanceof HTMLAnchorElement) || anchor.target === '_blank') return
    event.preventDefault()
    this.navigate(anchor.href)
  }
}

export const router = new Router()
