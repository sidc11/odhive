// Projects' Odoo in a container (`/odoo-containers`): every project's Odoo
// containers and venv volume, with Remove and Rebuild. Off with the rest of
// the container feature: the service never contacts Docker / Podman then.
import type { Job, OdooContainers, OdooContainerView, OdooProjectView } from '../api'
import type { ApiClient } from '../api/client'
import { failureOf, type Failure } from '../errors/friendly'
import type { JobsStore } from '../jobs.svelte'

type Api = Pick<ApiClient, 'listOdooContainers' | 'removeOdooContainers' | 'rebuildOdooContainer'>

export type OdooContainersState =
  { status: 'idle' } | { status: 'loading' } | { status: 'ready'; value: OdooContainers } | { status: 'error'; failure: Failure }

/** `main`, or `tool` for the project's tool container (setup, installs, database tools). */
export function odooContainerRole(c: OdooContainerView): string {
  return c.instance ?? 'tool'
}

/** `Odoo 19 · Python 3.12`, as far as it is known. */
export function odooProjectSummary(p: OdooProjectView): string {
  const odoo = p.odoo_major === null || p.odoo_major === undefined ? 'Odoo' : `Odoo ${p.odoo_major}`
  return p.python ? `${odoo} · Python ${p.python}` : odoo
}

/** Whether anything of the project is on the engine (Remove has work to do). */
export function hasSomething(p: OdooProjectView): boolean {
  return p.containers.length > 0 || Boolean(p.venv)
}

export class OdooContainersStore {
  state = $state<OdooContainersState>({ status: 'idle' })
  /** Project a remove or rebuild is running for. */
  busy = $state<string | null>(null)
  /** Why the last action failed, and for which project. */
  failure = $state<{ project: string; failure: Failure } | null>(null)

  private readonly api: Api
  private readonly jobs: Pick<JobsStore, 'upsert' | 'finished'>
  private run = 0

  constructor(api: Api, jobs: Pick<JobsStore, 'upsert' | 'finished'>) {
    this.api = api
    this.jobs = jobs
  }

  get value(): OdooContainers | null {
    return this.state.status === 'ready' ? this.state.value : null
  }

  get enabled(): boolean {
    return this.value?.enabled ?? false
  }

  get list(): OdooProjectView[] {
    return this.value?.projects ?? []
  }

  /** Reads the list again; a newer read wins over an older one. */
  async load(): Promise<void> {
    const run = ++this.run
    if (this.state.status !== 'ready') this.state = { status: 'loading' }
    try {
      const value = await this.api.listOdooContainers()
      if (run === this.run) this.state = { status: 'ready', value }
    } catch (error) {
      if (run === this.run) this.state = { status: 'error', failure: failureOf(error) }
    }
  }

  private async act(project: string, work: () => Promise<void>): Promise<boolean> {
    if (this.busy !== null) return false
    this.busy = project
    this.failure = null
    try {
      await work()
      return true
    } catch (error) {
      this.failure = { project, failure: failureOf(error) }
      return false
    } finally {
      this.busy = null
    }
  }

  /** Removes the project's Odoo containers and venv volume, then reads the list again. */
  remove(project: string): Promise<boolean> {
    return this.act(project, async () => {
      await this.api.removeOdooContainers(project)
      await this.load()
    })
  }

  /** Rebuilds the project's image and venv in a setup job; resolves when the job is done. */
  async rebuild(project: string): Promise<boolean> {
    let failed: Failure | null = null
    const ok = await this.act(project, async () => {
      const job: Job = await this.api.rebuildOdooContainer(project)
      this.jobs.upsert(job)
      try {
        const done = await this.jobs.finished(job.id)
        if (done.state === 'cancelled') failed = 'The rebuild was cancelled.'
        else if (done.state !== 'succeeded') failed = done.error ?? 'The rebuild failed.'
      } finally {
        await this.load()
      }
    })
    if (!ok) return false
    if (failed !== null) {
      this.failure = { project, failure: failed }
      return false
    }
    return true
  }
}
