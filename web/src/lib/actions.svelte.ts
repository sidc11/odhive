// Start, stop and restart from the UI. The card shows the outcome through
// the live state; failures become toasts.
import { ApiRequestError, type ApiClient } from './api/client'
import { explain, summary } from './errors/friendly'
import type { FixRunner } from './errors/fixes.svelte'
import { instanceKey, type ProjectsStore } from './projects.svelte'
import type { ToastStore } from './toasts.svelte'

export type InstanceAction = 'start' | 'stop' | 'restart' | 'update'

const VERB: Record<InstanceAction, string> = {
  start: 'start',
  stop: 'stop',
  restart: 'restart',
  update: 'update the modules of',
}

export class InstanceActions {
  /** Action under way per `instanceKey`. */
  private pending = $state<Record<string, InstanceAction>>({})
  private readonly api: ApiClient
  private readonly projects: ProjectsStore
  private readonly toasts: ToastStore
  private readonly fixes: FixRunner | null

  constructor(api: ApiClient, projects: ProjectsStore, toasts: ToastStore, fixes: FixRunner | null = null) {
    this.api = api
    this.projects = projects
    this.toasts = toasts
    this.fixes = fixes
  }

  busy(project: string, instance: string): InstanceAction | undefined {
    return this.pending[instanceKey(project, instance)]
  }

  /**
   * Runs `action` (`update` needs `modules`); a second request for the same
   * instance meanwhile is ignored. Resolves `true` when the request succeeded.
   */
  async run(action: InstanceAction, project: string, instance: string, modules: string[] = []): Promise<boolean> {
    const key = instanceKey(project, instance)
    if (this.pending[key]) return false
    this.pending[key] = action
    // A retry replaces the toast of the previous failure.
    this.toasts.dismissKey(`action:${key}`)
    try {
      if (action === 'stop') {
        const result = await this.api.stopInstance(project, instance)
        if (result.killed) {
          this.toasts.push({
            kind: 'warning',
            title: `${key} was killed`,
            body: 'It did not stop in time.',
            key: `action:${key}`,
          })
        }
        // An instance run outside this service is not in the live state.
        if (!result.status) void this.projects.load()
      } else {
        const info =
          action === 'start'
            ? await this.api.startInstance(project, instance)
            : action === 'update'
              ? await this.api.updateModules(project, instance, { modules })
              : await this.api.restartInstance(project, instance)
        this.projects.upsert(info)
      }
      return true
    } catch (error) {
      const friendly = explain(error instanceof Error ? error : String(error), { project, instance })
      this.toasts.push({
        kind: 'error',
        title: `Could not ${VERB[action]} ${key}`,
        body: summary(friendly),
        details: friendly.details ?? undefined,
        actions: this.fixes?.toastActions(friendly) ?? [],
        key: `action:${key}`,
      })
      // Our view was out of date (e.g. it was started elsewhere).
      if (error instanceof ApiRequestError && error.status === 409) void this.projects.load()
      return false
    } finally {
      // `$state` records are proxies; delete removes the key reactively.
      // eslint-disable-next-line @typescript-eslint/no-dynamic-delete
      delete this.pending[key]
    }
  }
}
