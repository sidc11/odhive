// State and flow of the new-project wizard. The page renders it; all checks
// and API calls live here so they can be tested without a DOM.
import type { Containers, ContainerView, CreateProject, Job, Project, PythonList, SourceEntry } from '../api'
import { ApiRequestError, type ApiClient } from '../api/client'
import { failureOf, type Failure } from '../errors/friendly'
import type { JobsStore } from '../jobs.svelte'
import type { ProjectsStore } from '../projects.svelte'

/** Odoo (Community + optional Enterprise) → own module folders → name and create. */
export const STEPS = ['odoo', 'modules', 'create'] as const
export type StepId = (typeof STEPS)[number]

export const STEP_LABELS: Record<StepId, string> = {
  odoo: 'Odoo',
  modules: 'Your modules',
  create: 'Name & create',
}

/** Series OdHive can clone (Odoo 19 and 20 Community). */
export const CLONE_VERSIONS = ['19.0', '20.0'] as const

// Same rules as the server (odhive-core `names`).
const NAME_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/
// Not starting with '-', and not '.' or '..' (they would name a folder above the filestore).
const DB_RE = /^(?!-)(?!\.\.?$)[A-Za-z0-9_.-]{1,63}$/
const MIN_PORT = 1024
const MAX_PORT = 65535

export function nameProblem(name: string, taken: readonly string[] = []): string | null {
  if (name === '') return 'Enter a name.'
  if (!NAME_RE.test(name)) {
    return 'Use lowercase letters, digits, - and _ (up to 64), starting with a letter or digit.'
  }
  if (taken.includes(name)) return `A project named “${name}” exists already.`
  return null
}

export function pathProblem(path: string, what = 'a folder path'): string | null {
  if (path === '') return `Enter ${what}.`
  if (!path.startsWith('/')) return 'Use an absolute path (starting with /).'
  return null
}

export function dbProblem(db: string): string | null {
  if (db === '') return null
  return DB_RE.test(db) ? null : 'Use letters, digits, ., - and _ (up to 63).'
}

export function portProblem(text: string): string | null {
  if (text === '') return null
  const port = Number(text)
  if (!/^\d+$/.test(text) || port < MIN_PORT || port > MAX_PORT) {
    return `Enter a port from ${MIN_PORT} to ${MAX_PORT}, or leave it empty.`
  }
  return null
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

function failure(error: unknown): Failure {
  return error instanceof Error ? error : String(error)
}

/** The step a create error belongs to. */
export function stepOfError(code: string): StepId {
  switch (code) {
    case 'unknown_source':
      return 'odoo'
    case 'bad_addons_path':
      return 'modules'
    default:
      return 'create'
  }
}

/** Create errors about a container choice (shown next to the choices). */
const CONTAINER_ERRORS = ['unknown_container', 'containers_off', 'engine_unavailable', 'engine_error', 'no_odoo_image']

/** Whether a create error is about a field behind the last step's Advanced switch. */
export function isAdvancedError(code: string): boolean {
  return stepOfError(code) === 'create' && code !== 'invalid_name' && code !== 'exists' && !CONTAINER_ERRORS.includes(code)
}

export type Phase =
  /** Filling in the steps. */
  | { name: 'editing' }
  | { name: 'creating' }
  /** The project exists; its environment is being set up by job `job`. */
  | { name: 'setting_up'; project: Project; job: number }
  /** Created; `job` = the setup that ran, if any. */
  | { name: 'done'; project: Project; job: number | null }
  /** The project exists but its setup did not finish. */
  | { name: 'setup_failed'; project: Project; job: number | null; message: string; failure: Failure }

type Loadable<T> = { status: 'idle' } | { status: 'loading' } | { status: 'ready'; value: T } | { status: 'error'; message: string }

export class ProjectWizard {
  step = $state(0)
  /** Highest step reached, so finished steps can be revisited. */
  reached = $state(0)

  name = $state('')
  community = $state<string | null>(null)
  enterprise = $state<string | null>(null)
  addons = $state<string[]>([])
  /** Interpreter path; `null` = the one setup picks. */
  python = $state<string | null>(null)
  setupNow = $state(true)
  installRequirements = $state(true)
  instanceId = $state('main')
  db = $state('')
  httpPort = $state('')
  /** Keep the project's mail in OdHive's mail catcher instead of sending it. */
  catchMail = $state(true)
  /** OdHive PostgreSQL container to use; `null` = PostgreSQL on this machine. */
  postgresContainer = $state<string | null>(null)
  /** Run Odoo (and its Python) in a container OdHive manages; used only while offered. */
  odooContainer = $state(false)

  sources = $state<Loadable<SourceEntry[]>>({ status: 'idle' })
  pythons = $state<Loadable<PythonList>>({ status: 'idle' })
  /** PostgreSQL in a container: offered only when it is turned on. */
  containers = $state<Loadable<Containers>>({ status: 'idle' })
  private pythonsFor: string | null = null

  /** Running clone job, if any. */
  cloneJob = $state<number | null>(null)
  /** Problem with the last source registration or clone. */
  sourceError = $state<string | null>(null)
  registering = $state(false)

  phase = $state<Phase>({ name: 'editing' })
  /** Why the last create failed, shown on `step`. */
  createError = $state<Failure | null>(null)
  /** Error code of the last failed create, if the server sent one. */
  createErrorCode = $state<string | null>(null)

  private readonly api: ApiClient
  private readonly jobs: JobsStore
  private readonly projects: ProjectsStore

  constructor(api: ApiClient, jobs: JobsStore, projects: ProjectsStore) {
    this.api = api
    this.jobs = jobs
    this.projects = projects
  }

  /** A job this wizard started, as the jobs store has it now. */
  job(id: number | null): Job | undefined {
    return id === null ? undefined : this.jobs.get(id)
  }

  get stepId(): StepId {
    return STEPS[this.step] ?? 'odoo'
  }

  get takenNames(): string[] {
    return this.projects.state.status === 'ready' ? this.projects.state.projects.map((p) => p.name) : []
  }

  get communitySources(): SourceEntry[] {
    return this.sources.status === 'ready' ? this.sources.value.filter((s) => s.edition === 'community') : []
  }

  get communitySource(): SourceEntry | undefined {
    return this.communitySources.find((s) => s.id === this.community)
  }

  /** Enterprise trees of the chosen Community series. */
  get enterpriseSources(): SourceEntry[] {
    const series = this.communitySource?.odoo_version
    if (this.sources.status !== 'ready' || !series) return []
    return this.sources.value.filter((s) => s.edition === 'enterprise' && s.odoo_version === series)
  }

  /** OdHive PostgreSQL containers to choose from (none while the feature is off). */
  get postgresChoices(): ContainerView[] {
    return this.containers.status === 'ready' && this.containers.value.enabled ? this.containers.value.containers : []
  }

  /** Whether to ask where PostgreSQL runs: the feature is on. */
  get offersContainers(): boolean {
    return this.containers.status === 'ready' && this.containers.value.enabled
  }

  /** Python of the container image for the chosen Odoo series, when OdHive has one. */
  get containerPython(): string | null {
    if (this.containers.status !== 'ready') return null
    const major = Number.parseInt(this.communitySource?.odoo_version ?? '', 10)
    return this.containers.value.odoo_images.find((i) => i.odoo_major === major)?.python ?? null
  }

  /** Whether to ask where Odoo runs: containers are on and the series has an image. */
  get offersOdooContainer(): boolean {
    return this.offersContainers && this.containerPython !== null
  }

  /** The project will run Odoo in a container (chosen and still offered). */
  get inContainer(): boolean {
    return this.odooContainer && this.offersOdooContainer
  }

  get defaultDb(): string {
    return `${this.name || '<name>'}_${this.instanceId || 'main'}`
  }

  /** What keeps step `id` from being finished, or null. */
  problem(id: StepId = this.stepId): string | null {
    switch (id) {
      case 'odoo':
        if (this.cloneJob !== null) return 'Wait for the download to finish.'
        if (!this.communitySource) return 'Choose an Odoo source.'
        return this.enterprise === null || this.enterpriseSources.some((s) => s.id === this.enterprise)
          ? null
          : 'Choose an Enterprise folder of the same Odoo version, or none.'
      case 'modules':
        // Empty rows are left out of the request.
        return (
          this.addons
            .filter((path) => path !== '')
            .map((path) => pathProblem(path))
            .find((p) => p !== null) ?? null
        )
      case 'create':
        return nameProblem(this.name, this.takenNames) ?? this.postgresProblem ?? this.advancedProblem
    }
  }

  /** A chosen container that is not (or no longer) offered, or null. */
  get postgresProblem(): string | null {
    if (this.postgresContainer === null || this.containers.status !== 'ready') return null
    return this.postgresChoices.some((c) => c.name === this.postgresContainer)
      ? null
      : 'Choose a PostgreSQL container, or PostgreSQL on this machine.'
  }

  /** What is wrong with the Python, server name, database or port fields, or null. */
  get advancedProblem(): string | null {
    // A container brings its own Python.
    if (this.python !== null && !this.inContainer) {
      const python = pathProblem(this.python, 'the path to the Python program')
      if (python) return python
    }
    if (this.instanceId === '') return 'Enter a name for this Odoo server.'
    if (!NAME_RE.test(this.instanceId)) return 'Use lowercase letters, digits, - and _ for the name of this Odoo server.'
    return dbProblem(this.db) ?? portProblem(this.httpPort)
  }

  get isLast(): boolean {
    return this.step === STEPS.length - 1
  }

  /** Goes to the next step when this one is finished; returns whether it moved. */
  next(): boolean {
    if (this.problem() !== null || this.isLast) return false
    this.goto(this.step + 1, true)
    return true
  }

  back(): void {
    if (this.step > 0) this.goto(this.step - 1)
  }

  /** Jumps to a step already reached (or the next one when `forward`). */
  goto(index: number, forward = false): void {
    if (index < 0 || index >= STEPS.length) return
    if (index > this.reached && !forward) return
    this.step = index
    this.reached = Math.max(this.reached, index)
    if (STEPS[index] === 'odoo' && this.sources.status === 'idle') void this.loadSources()
    if (STEPS[index] === 'create') {
      void this.loadPythons()
      void this.loadContainers()
    }
  }

  async loadSources(): Promise<void> {
    this.sources = { status: 'loading' }
    try {
      const value = await this.api.listSources()
      this.sources = { status: 'ready', value }
      if (this.community === null) {
        // Newest series first is the likely choice.
        const newest = [...this.communitySources].sort((a, b) => b.odoo_version.localeCompare(a.odoo_version))[0]
        if (newest) this.chooseCommunity(newest.id)
      }
    } catch (error) {
      this.sources = { status: 'error', message: message(error) }
    }
  }

  chooseCommunity(id: string): void {
    this.community = id
    // An Enterprise tree of another series no longer fits.
    if (this.enterprise !== null && !this.enterpriseSources.some((s) => s.id === this.enterprise)) {
      this.enterprise = null
    }
  }

  private addSource(entry: SourceEntry): void {
    if (this.sources.status !== 'ready') return
    if (!this.sources.value.some((s) => s.id === entry.id)) this.sources.value.push(entry)
  }

  /** Registers an existing folder: Community, or Enterprise of the chosen series. */
  async register(path: string, edition: 'community' | 'enterprise'): Promise<boolean> {
    const problem = pathProblem(path)
    if (problem) {
      this.sourceError = problem
      return false
    }
    const series = this.communitySource?.odoo_version
    if (edition === 'enterprise' && !series) {
      this.sourceError = 'Choose the Odoo source first.'
      return false
    }
    this.registering = true
    this.sourceError = null
    try {
      const entry = await this.api.addSource(edition === 'enterprise' ? { path, enterprise_version: series } : { path })
      this.addSource(entry)
      if (edition === 'enterprise') this.enterprise = entry.id
      else this.chooseCommunity(entry.id)
      return true
    } catch (error) {
      this.sourceError = message(error)
      return false
    } finally {
      this.registering = false
    }
  }

  /** Clones Community `version` into the workspace and chooses it. */
  async clone(version: string): Promise<boolean> {
    if (this.cloneJob !== null) return false
    this.sourceError = null
    let job: Job
    try {
      job = await this.api.cloneSource({ version })
    } catch (error) {
      this.sourceError = message(error)
      return false
    }
    this.jobs.upsert(job)
    this.cloneJob = job.id
    try {
      const done = await this.jobs.finished(job.id)
      if (done.state === 'succeeded' && done.result?.kind === 'clone') {
        this.addSource(done.result.source)
        this.chooseCommunity(done.result.source.id)
        return true
      }
      this.sourceError = done.state === 'cancelled' ? 'The clone was cancelled.' : (done.error?.message ?? 'The clone failed.')
      return false
    } catch (error) {
      this.sourceError = message(error)
      return false
    } finally {
      this.cloneJob = null
    }
  }

  async cancelClone(): Promise<void> {
    if (this.cloneJob === null) return
    try {
      await this.api.cancelJob(this.cloneJob)
    } catch (error) {
      this.sourceError = message(error)
    }
  }

  async loadPythons(): Promise<void> {
    const source = this.community
    if (source === null || (this.pythonsFor === source && this.pythons.status === 'ready')) return
    this.pythonsFor = source
    this.pythons = { status: 'loading' }
    try {
      const value = await this.api.listPythons(source)
      if (this.pythonsFor === source) this.pythons = { status: 'ready', value }
    } catch (error) {
      if (this.pythonsFor === source) this.pythons = { status: 'error', message: message(error) }
    }
  }

  /** Reads whether PostgreSQL in a container is on and which containers exist. */
  loadContainers(): Promise<void> {
    this.containersLoad ??= this.readContainers().finally(() => {
      this.containersLoad = null
    })
    return this.containersLoad
  }

  private containersLoad: Promise<void> | null = null

  private async readContainers(): Promise<void> {
    this.containers = { status: 'loading' }
    try {
      const value = await this.api.listContainers()
      this.containers = { status: 'ready', value }
      if (this.postgresContainer !== null && !this.postgresChoices.some((c) => c.name === this.postgresContainer)) {
        this.postgresContainer = null
      }
    } catch (error) {
      // Not offering the choice is fine: the project uses this machine's PostgreSQL.
      this.containers = { status: 'error', message: message(error) }
    }
  }

  addAddons(path = ''): void {
    this.addons.push(path)
  }

  removeAddons(index: number): void {
    this.addons.splice(index, 1)
  }

  /** The create request from what was entered. */
  request(): CreateProject {
    const addons = this.addons.filter((path) => path !== '')
    return {
      name: this.name,
      community: this.community ?? '',
      enterprise: this.enterprise,
      addons_paths: addons,
      python: this.inContainer ? null : this.python,
      instance: {
        id: this.instanceId,
        db: this.db === '' ? null : this.db,
        http_port: this.httpPort === '' ? null : Number(this.httpPort),
      },
      catch_mail: this.catchMail,
      postgres_container: this.postgresContainer,
      odoo_container: this.inContainer,
    }
  }

  /** Creates the project, then sets up its environment when asked to. */
  async create(): Promise<void> {
    if (this.phase.name !== 'editing') return
    const blocked = STEPS.findIndex((id) => this.problem(id) !== null)
    if (blocked !== -1) {
      this.goto(blocked, true)
      return
    }
    this.phase = { name: 'creating' }
    this.createError = null
    this.createErrorCode = null
    let project: Project
    try {
      project = await this.api.createProject(this.request())
    } catch (error) {
      this.phase = { name: 'editing' }
      this.createError = failureOf(error)
      if (error instanceof ApiRequestError) {
        this.createErrorCode = error.code
        this.goto(STEPS.indexOf(stepOfError(error.code)), true)
      }
      return
    }
    void this.projects.load()
    if (!this.setupNow) {
      this.phase = { name: 'done', project, job: null }
      return
    }
    await this.setup(project)
  }

  /** Sets up `project`'s environment (again after a failure). */
  async setup(project: Project): Promise<void> {
    let job: Job
    try {
      job = await this.api.setupProject(project.name, { skip_requirements: !this.installRequirements })
    } catch (error) {
      this.phase = { name: 'setup_failed', project, job: null, message: message(error), failure: failure(error) }
      return
    }
    this.jobs.upsert(job)
    this.phase = { name: 'setting_up', project, job: job.id }
    try {
      const done = await this.jobs.finished(job.id)
      if (done.state === 'succeeded') {
        this.phase = { name: 'done', project, job: job.id }
        void this.projects.load()
      } else {
        const why = done.state === 'cancelled' ? 'The setup was cancelled.' : (done.error?.message ?? 'The setup failed.')
        const cause = done.state === 'failed' && done.error ? done.error : why
        this.phase = { name: 'setup_failed', project, job: job.id, message: why, failure: cause }
      }
    } catch (error) {
      this.phase = { name: 'setup_failed', project, job: job.id, message: message(error), failure: failure(error) }
    }
  }

  async cancelSetup(): Promise<void> {
    if (this.phase.name !== 'setting_up') return
    try {
      await this.api.cancelJob(this.phase.job)
    } catch {
      // The job may have just ended; its end arrives as an event.
    }
  }
}
