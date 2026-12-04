// Start, stop and restart from the UI. The card shows the outcome through
// the live state; failures become toasts.
import type { ProductionCheck } from './api'
import { ApiRequestError, type ApiClient } from './api/client'
import { explain, summary } from './errors/friendly'
import type { FixRunner } from './errors/fixes.svelte'
import { instanceKey, type ProjectsStore } from './projects.svelte'
import type { ToastStore } from './toasts.svelte'

/** The server's code for a start held back by the production check. */
export const PRODUCTION_DATABASE = 'production_database'

export type InstanceAction = 'start' | 'stop' | 'restart' | 'update'

const VERB: Record<InstanceAction, string> = {
  start: 'start',
  stop: 'stop',
  restart: 'restart',
  update: 'update the modules of',
}

/**
 * A start or restart the server held back: the database is not neutralized
 * and something in it is still live. The production check dialog shows it.
 */
export interface ProductionWarning {
  project: string
  instance: string
  action: 'start' | 'restart'
  /** The server's message (what is live), shown when the check can't be read. */
  message: string
  /** What is live, read after the refusal; `null` when it could not be read. */
  check: ProductionCheck | null
}

export class InstanceActions {
  /** Action under way per `instanceKey`. */
  private pending = $state<Record<string, InstanceAction>>({})
  /** The start waiting for **Start anyway** or **Cancel**. */
  productionWarning = $state<ProductionWarning | null>(null)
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
  async run(
    action: InstanceAction,
    project: string,
    instance: string,
    modules: string[] = [],
    anyway = false,
  ): Promise<boolean> {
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
            ? await this.api.startInstance(project, instance, anyway)
            : action === 'update'
              ? await this.api.updateModules(project, instance, { modules })
              : await this.api.restartInstance(project, instance, anyway)
        this.projects.upsert(info)
      }
      return true
    } catch (error) {
      if (
        error instanceof ApiRequestError &&
        error.code === PRODUCTION_DATABASE &&
        (action === 'start' || action === 'restart')
      ) {
        // Reading the check changes nothing in the database.
        const check = await this.api.productionCheck(project, instance).catch(() => null)
        this.productionWarning = { project, instance, action, message: error.message, check }
        return false
      }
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

  /** **Start anyway**: the held-back start, without the check. */
  async startAnyway(): Promise<boolean> {
    const warning = this.productionWarning
    if (!warning) return false
    this.productionWarning = null
    return this.run(warning.action, warning.project, warning.instance, [], true)
  }

  /**
   * **Make safe now**: a job snapshots the database, neutralizes it, runs
   * OdHive's steps (level `neutralize`) and then starts the held instance.
   * Its progress and outcome come as job toasts. Resolves `true` when the
   * job started.
   */
  async makeSafeNow(): Promise<boolean> {
    const warning = this.productionWarning
    const database = warning?.check?.exists ? warning.check.database : null
    if (!warning || !database) return false
    this.productionWarning = null
    const key = instanceKey(warning.project, warning.instance)
    this.toasts.dismissKey(`action:${key}`)
    try {
      await this.api.makeDatabaseSafe(warning.project, database, { start_instance: warning.instance })
      this.toasts.push({
        kind: 'info',
        title: `Making ${database} safe`,
        body: `A snapshot is taken first; ${key} starts when it is done.`,
        key: `action:${key}`,
      })
      return true
    } catch (error) {
      const friendly = explain(error instanceof Error ? error : String(error), {
        project: warning.project,
        instance: warning.instance,
      })
      this.toasts.push({
        kind: 'error',
        title: `Could not make ${database} safe`,
        body: summary(friendly),
        details: friendly.details ?? undefined,
        key: `action:${key}`,
      })
      return false
    }
  }

  /** **Cancel**: nothing starts. */
  cancelProductionWarning(): void {
    this.productionWarning = null
  }
}
