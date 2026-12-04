// PostgreSQL in a container (`/containers`): whether it is on, OdHive's
// PostgreSQL containers and what can be done with them. Off by default; the
// service never contacts Docker / Podman until it is turned on.
import type { Containers, ContainerView, Job } from '../api'
import type { ApiClient } from '../api/client'
import { failureOf, type Failure } from '../errors/friendly'
import type { JobsStore } from '../jobs.svelte'

type Api = Pick<
  ApiClient,
  'listContainers' | 'switchContainers' | 'createContainer' | 'startContainer' | 'stopContainer' | 'removeContainer'
>

export type ContainersState =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'ready'; value: Containers }
  | { status: 'error'; failure: Failure }

// Same rule as project names (odhive-core `names`).
const NAME_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/

/** What is wrong with a new container's name, or null. */
export function containerNameProblem(name: string, taken: readonly string[] = []): string | null {
  if (name === '') return 'Enter a name.'
  if (!NAME_RE.test(name)) return 'Use lowercase letters, digits, - and _ (up to 64), starting with a letter or digit.'
  if (taken.includes(name)) return `A container named “${name}” exists already.`
  return null
}

/** `PostgreSQL 17 · port 15432`, for lists and choices. */
export function containerSummary(c: ContainerView): string {
  const version = c.major === null || c.major === undefined ? 'PostgreSQL' : `PostgreSQL ${c.major}`
  return c.port === null || c.port === undefined ? version : `${version} · port ${c.port}`
}

export class ContainersStore {
  state = $state<ContainersState>({ status: 'idle' })
  /** Name of the container a start / stop / remove is running for. */
  busy = $state<string | null>(null)
  /** Turning the feature on or off. */
  switching = $state(false)
  /** The running create job. */
  creating = $state<number | null>(null)
  /** Why the last action failed (shown above the list). */
  failure = $state<Failure | null>(null)

  private readonly api: Api
  private readonly jobs: Pick<JobsStore, 'upsert' | 'finished'>
  private run = 0

  constructor(api: Api, jobs: Pick<JobsStore, 'upsert' | 'finished'>) {
    this.api = api
    this.jobs = jobs
  }

  get value(): Containers | null {
    return this.state.status === 'ready' ? this.state.value : null
  }

  get enabled(): boolean {
    return this.value?.enabled ?? false
  }

  get list(): ContainerView[] {
    return this.value?.containers ?? []
  }

  /** Reads the state again; a newer read wins over an older one. */
  async load(): Promise<void> {
    const run = ++this.run
    if (this.state.status !== 'ready') this.state = { status: 'loading' }
    try {
      const value = await this.api.listContainers()
      if (run === this.run) this.state = { status: 'ready', value }
    } catch (error) {
      if (run === this.run) this.state = { status: 'error', failure: failureOf(error) }
    }
  }

  /** Turns PostgreSQL in a container on or off. */
  async setEnabled(enabled: boolean): Promise<boolean> {
    this.switching = true
    this.failure = null
    try {
      const value = await this.api.switchContainers({ enabled })
      this.run++
      this.state = { status: 'ready', value }
      return true
    } catch (error) {
      this.failure = failureOf(error)
      return false
    } finally {
      this.switching = false
    }
  }

  /** Creates a container (pulling its image can take minutes); returns it when done. */
  async create(name: string, major: number | null): Promise<ContainerView | null> {
    if (this.creating !== null) return null
    this.failure = null
    let job: Job
    try {
      job = await this.api.createContainer({ name, major })
    } catch (error) {
      this.failure = failureOf(error)
      return null
    }
    this.jobs.upsert(job)
    this.creating = job.id
    try {
      const done = await this.jobs.finished(job.id)
      if (done.state === 'succeeded' && done.result?.kind === 'create_container') {
        await this.load()
        return done.result.container
      }
      this.failure = done.state === 'failed' && done.error ? done.error : 'The container was not created.'
      return null
    } catch (error) {
      this.failure = failureOf(error)
      return null
    } finally {
      this.creating = null
    }
  }

  private replace(c: ContainerView): void {
    const value = this.value
    if (!value) return
    const i = value.containers.findIndex((x) => x.name === c.name)
    if (i === -1) value.containers.push(c)
    else value.containers[i] = c
  }

  private async act(name: string, work: () => Promise<void>): Promise<boolean> {
    if (this.busy !== null) return false
    this.busy = name
    this.failure = null
    try {
      await work()
      return true
    } catch (error) {
      this.failure = failureOf(error)
      return false
    } finally {
      this.busy = null
    }
  }

  start(name: string): Promise<boolean> {
    return this.act(name, async () => this.replace(await this.api.startContainer(name)))
  }

  stop(name: string): Promise<boolean> {
    return this.act(name, async () => this.replace(await this.api.stopContainer(name)))
  }

  /** Removes a container; without `keepData`, `confirm` must be its name. */
  remove(name: string, keepData: boolean, confirm: string | null): Promise<boolean> {
    return this.act(name, async () => {
      await this.api.removeContainer(name, { keep_data: keepData, confirm })
      const value = this.value
      if (value) value.containers = value.containers.filter((c) => c.name !== name)
    })
  }
}
