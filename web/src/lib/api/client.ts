// Typed REST client. Request and response types come from the generated
// `operations` (schema.d.ts), so a server change that breaks the UI fails
// `pnpm check`.
import { API_PREFIX, MUTATION_HEADER, type ApiError } from './index'
import type { operations } from './schema'

type OperationId = keyof operations

/** JSON body of the `code` response of `op`. */
type Ok<Op extends OperationId, Code extends number> = operations[Op]['responses'] extends Record<
  Code,
  { content: { 'application/json': infer T } }
>
  ? T
  : never

/** JSON request body of `op`. */
type Body<Op extends OperationId> = operations[Op] extends {
  requestBody: { content: { 'application/json': infer T } }
}
  ? T
  : never

/** Query parameters of `op`. */
type Query<Op extends OperationId> = operations[Op]['parameters'] extends { query?: infer Q } ? NonNullable<Q> : never

/** Error code of a request that never got an answer. */
export const UNREACHABLE = 'unreachable'

/** A request that failed: the server's `{error, message}` or a network error. */
export class ApiRequestError extends Error {
  /** HTTP status; 0 when the server could not be reached. */
  readonly status: number
  /** Stable error code from the server (e.g. `unknown_project`), or `unreachable`. */
  readonly code: string

  constructor(status: number, code: string, message: string) {
    super(message)
    this.name = 'ApiRequestError'
    this.status = status
    this.code = code
  }

  get unauthorized(): boolean {
    return this.status === 401
  }
}

function isErrorBody(body: unknown): body is ApiError {
  return (
    typeof body === 'object' &&
    body !== null &&
    typeof (body as ApiError).error === 'string' &&
    typeof (body as ApiError).message === 'string'
  )
}

const segment = encodeURIComponent

/** The parsed body of a `status` answer, or the `ApiRequestError` it means. */
function answer<T>(status: number, text: string): T {
  let parsed: unknown = null
  if (text !== '') {
    try {
      parsed = JSON.parse(text)
    } catch {
      parsed = null
    }
  }
  if (status >= 200 && status < 300) return parsed as T
  if (status === 401) {
    throw new ApiRequestError(401, 'unauthorized', 'Not signed in. Run `odhive` in a terminal to open a signed-in tab.')
  }
  if (isErrorBody(parsed)) throw new ApiRequestError(status, parsed.error, parsed.message)
  throw new ApiRequestError(status, 'http_error', `Request failed (HTTP ${status}).`)
}

/** Bytes sent of an upload so far, and its size. */
export interface UploadProgress {
  sent: number
  total: number
}

export interface Upload {
  url: string
  headers: Record<string, string>
  body: Blob
  onprogress?: (progress: UploadProgress) => void
  signal?: AbortSignal
}

/** Sends a raw `POST` body; answers the status and the body text. */
export type Uploader = (upload: Upload) => Promise<{ status: number; text: string }>

/** Error code of an upload the user stopped. */
export const ABORTED = 'aborted'

/** `fetch` cannot report upload progress; `XMLHttpRequest` can. */
export const xhrUpload: Uploader = (upload) =>
  new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest()
    xhr.open('POST', upload.url)
    xhr.withCredentials = true
    for (const [key, value] of Object.entries(upload.headers)) xhr.setRequestHeader(key, value)
    xhr.upload.onprogress = (event) => upload.onprogress?.({ sent: event.loaded, total: event.total })
    xhr.onload = () => resolve({ status: xhr.status, text: xhr.responseText })
    xhr.onerror = () => reject(new ApiRequestError(0, UNREACHABLE, 'OdHive is not reachable. Is the service running?'))
    xhr.onabort = () => reject(new ApiRequestError(0, ABORTED, 'Upload stopped.'))
    if (upload.signal?.aborted) {
      reject(new ApiRequestError(0, ABORTED, 'Upload stopped.'))
      return
    }
    upload.signal?.addEventListener('abort', () => xhr.abort(), { once: true })
    xhr.send(upload.body)
  })

interface Request {
  body?: unknown
  query?: Record<string, string | number | boolean | null | undefined>
}

export class ApiClient {
  private readonly fetcher: typeof fetch
  private readonly uploader: Uploader

  constructor(fetcher: typeof fetch = (...args) => fetch(...args), uploader: Uploader = xhrUpload) {
    this.fetcher = fetcher
    this.uploader = uploader
  }

  private url(path: string, query: Request['query'] = {}): string {
    let url = `${API_PREFIX}${path}`
    const params = new URLSearchParams()
    for (const [key, value] of Object.entries(query)) {
      if (value !== null && value !== undefined) params.set(key, String(value))
    }
    if (params.size > 0) url += `?${params}`
    return url
  }

  private async call<T>(method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, request: Request = {}): Promise<T> {
    const url = this.url(path, request.query)
    const headers: Record<string, string> = { Accept: 'application/json' }
    if (method !== 'GET') headers[MUTATION_HEADER] = '1'
    let body: string | undefined
    if (request.body !== undefined) {
      headers['Content-Type'] = 'application/json'
      body = JSON.stringify(request.body)
    }

    let response: globalThis.Response
    try {
      response = await this.fetcher(url, { method, headers, body, credentials: 'same-origin' })
    } catch {
      throw new ApiRequestError(0, UNREACHABLE, 'OdHive is not reachable. Is the service running?')
    }
    const text = await response.text().catch(() => '')
    return answer<T>(response.status, text)
  }

  private get<T>(path: string, query?: Request['query']): Promise<T> {
    return this.call<T>('GET', path, { query })
  }

  private post<T>(path: string, body?: unknown): Promise<T> {
    return this.call<T>('POST', path, { body })
  }

  private instancePath(project: string, instance: string): string {
    return `/projects/${segment(project)}/instances/${segment(instance)}`
  }

  health(): Promise<Ok<'health', 200>> {
    return this.get('/health')
  }

  quit(): Promise<void> {
    return this.post('/service/quit')
  }

  /** Signs every browser out (the session secret is replaced). */
  signOut(): Promise<void> {
    return this.post('/auth/sign-out')
  }

  // Sources

  listSources(): Promise<Ok<'list_sources', 200>> {
    return this.get('/sources')
  }

  addSource(body: Body<'add_source'>): Promise<Ok<'add_source', 201>> {
    return this.post('/sources', body)
  }

  cloneSource(body: Body<'clone_source'>): Promise<Ok<'clone_source', 202>> {
    return this.post('/sources/clone', body)
  }

  removeSource(id: string): Promise<Ok<'remove_source', 200>> {
    return this.call('DELETE', `/sources/${segment(id)}`)
  }

  sourceSchema(id: string): Promise<Ok<'source_schema', 200>> {
    return this.get(`/sources/${segment(id)}/schema`)
  }

  // Python

  listPythons(source?: string): Promise<Ok<'list_pythons', 200>> {
    return this.get('/pythons', { source })
  }

  // Environment

  checkEnvironment(): Promise<Ok<'check_environment', 200>> {
    return this.get('/environment')
  }

  // PostgreSQL in a container (off by default)

  listContainers(): Promise<Ok<'list_containers', 200>> {
    return this.get('/containers')
  }

  /** Turns PostgreSQL in a container on or off; answers like `listContainers`. */
  switchContainers(body: Body<'switch_containers'>): Promise<Ok<'switch_containers', 200>> {
    return this.call('PUT', '/containers/settings', { body })
  }

  /** Starts a job that pulls the image and creates the container. */
  createContainer(body: Body<'create_container'>): Promise<Ok<'create_container', 202>> {
    return this.post('/containers', body)
  }

  startContainer(name: string): Promise<Ok<'start_container', 200>> {
    return this.post(`/containers/${segment(name)}/start`)
  }

  stopContainer(name: string): Promise<Ok<'stop_container', 200>> {
    return this.post(`/containers/${segment(name)}/stop`)
  }

  removeContainer(name: string, body: Body<'remove_container'>): Promise<Ok<'remove_container', 200>> {
    return this.call('DELETE', `/containers/${segment(name)}`, { body })
  }

  // Projects' Odoo in a container

  /** Every project's Odoo containers and venv volume; the engine isn't contacted while containers are off. */
  listOdooContainers(): Promise<Ok<'list_odoo_containers', 200>> {
    return this.get('/odoo-containers')
  }

  /** Removes a project's Odoo containers and venv volume (the image stays). */
  removeOdooContainers(project: string): Promise<Ok<'remove_odoo_containers', 200>> {
    return this.call('DELETE', `/odoo-containers/${segment(project)}`)
  }

  /** Starts a setup job that builds the project's Odoo image again without the cache and makes the venv again. */
  rebuildOdooContainer(project: string): Promise<Ok<'rebuild_odoo_container', 202>> {
    return this.post(`/odoo-containers/${segment(project)}/rebuild`)
  }

  // Projects

  listProjects(): Promise<Ok<'list_projects', 200>> {
    return this.get('/projects')
  }

  getProject(name: string): Promise<Ok<'get_project', 200>> {
    return this.get(`/projects/${segment(name)}`)
  }

  createProject(body: Body<'create_project'>): Promise<Ok<'create_project', 201>> {
    return this.post('/projects', body)
  }

  /** Runs a project's Odoo in a container (`true`) or on this machine; set it up afterwards. */
  switchOdooRuntime(name: string, container: boolean): Promise<Ok<'switch_odoo_runtime', 200>> {
    return this.call('PUT', `/projects/${segment(name)}/odoo-runtime`, { body: { container } })
  }

  removeProject(name: string): Promise<void> {
    return this.call('DELETE', `/projects/${segment(name)}`)
  }

  /** Adds an Odoo server (instance) to a project. */
  addInstance(project: string, body: Body<'add_instance'>): Promise<Ok<'add_instance', 201>> {
    return this.post(`/projects/${segment(project)}/instances`, body)
  }

  setupProject(name: string, body: Body<'setup_project'>): Promise<Ok<'setup_project', 202>> {
    return this.post(`/projects/${segment(name)}/setup`, body)
  }

  /** Opens a project file at a line in the user's editor. */
  openFile(project: string, body: Body<'open_file'>): Promise<void> {
    return this.post(`/projects/${segment(project)}/open-file`, body)
  }

  projectSchema(name: string): Promise<Ok<'project_schema', 200>> {
    return this.get(`/projects/${segment(name)}/schema`)
  }

  getProjectOptions(name: string): Promise<Ok<'get_project_options', 200>> {
    return this.get(`/projects/${segment(name)}/options`)
  }

  putProjectOptions(name: string, body: Body<'put_project_options'>): Promise<Ok<'put_project_options', 200>> {
    return this.call('PUT', `/projects/${segment(name)}/options`, { body })
  }

  previewProjectOptions(name: string, body: Body<'preview_project_options'>): Promise<Ok<'preview_project_options', 200>> {
    return this.post(`/projects/${segment(name)}/options/preview`, body)
  }

  importProjectOptions(name: string, body: Body<'import_project_options'>): Promise<Ok<'import_project_options', 200>> {
    return this.post(`/projects/${segment(name)}/options/import`, body)
  }

  /** The saved value of one secret option (only for the reveal toggle; never cached). */
  revealProjectSecret(name: string, body: Body<'reveal_project_secret'>): Promise<Ok<'reveal_project_secret', 200>> {
    return this.post(`/projects/${segment(name)}/options/reveal`, body)
  }

  // Instances

  listInstances(): Promise<Ok<'list_instances', 200>> {
    return this.get('/instances')
  }

  instanceUsage(): Promise<Ok<'instance_usage', 200>> {
    return this.get('/instances/usage')
  }

  /** `anyway`: start even though the production check warns. */
  startInstance(project: string, instance: string, anyway = false): Promise<Ok<'start_instance', 200>> {
    return this.call('POST', `${this.instancePath(project, instance)}/start`, { query: anyway ? { anyway: true } : {} })
  }

  /** What is still live in the database the instance starts on (only reads). */
  productionCheck(project: string, instance: string): Promise<Ok<'instance_production_check', 200>> {
    return this.get(`${this.instancePath(project, instance)}/production-check`)
  }

  stopInstance(project: string, instance: string): Promise<Ok<'stop_instance', 200>> {
    return this.post(`${this.instancePath(project, instance)}/stop`)
  }

  /** `anyway`: as for [`startInstance`]. */
  restartInstance(project: string, instance: string, anyway = false): Promise<Ok<'restart_instance', 200>> {
    return this.call('POST', `${this.instancePath(project, instance)}/restart`, { query: anyway ? { anyway: true } : {} })
  }

  /** Restarts (or starts) the instance with `-u <modules>` for that run. */
  updateModules(project: string, instance: string, body: Body<'update_modules'>): Promise<Ok<'update_modules', 200>> {
    return this.post(`${this.instancePath(project, instance)}/update`, body)
  }

  /** Restarts (or starts) the instance with `-i <modules>` for that run. */
  installModules(project: string, instance: string, body: Body<'install_modules'>): Promise<Ok<'install_modules', 200>> {
    return this.post(`${this.instancePath(project, instance)}/install`, body)
  }

  /** Restarts (or starts) the instance with `-i`/`-u` for several modules in one run. */
  applyModuleActions(
    project: string,
    instance: string,
    body: Body<'apply_module_actions'>,
  ): Promise<Ok<'apply_module_actions', 200>> {
    return this.post(`${this.instancePath(project, instance)}/modules`, body)
  }

  projectModules(project: string): Promise<Ok<'list_project_modules', 200>> {
    return this.get(`${this.projectPath(project)}/modules`)
  }

  /** The module browser's list: manifest, problems and state per database, filtered. */
  moduleIndex(project: string, query: Query<'list_module_index'> = {}): Promise<Ok<'list_module_index', 200>> {
    return this.get(`${this.projectPath(project)}/module-index`, query)
  }

  /** One module: manifest, shadowed copies, dependencies, tree and states. */
  moduleDetail(project: string, module: string): Promise<Ok<'get_module', 200>> {
    return this.get(`${this.projectPath(project)}/module-index/${segment(module)}`)
  }

  confirmFix(project: string, instance: string): Promise<Ok<'confirm_fix', 200>> {
    return this.post(`${this.instancePath(project, instance)}/fix/confirm`)
  }

  declineFix(project: string, instance: string): Promise<Ok<'decline_fix', 200>> {
    return this.post(`${this.instancePath(project, instance)}/fix/decline`)
  }

  getInstanceSettings(project: string, instance: string): Promise<Ok<'get_instance_settings', 200>> {
    return this.get(`${this.instancePath(project, instance)}/settings`)
  }

  putInstanceSettings(
    project: string,
    instance: string,
    body: Body<'put_instance_settings'>,
  ): Promise<Ok<'put_instance_settings', 200>> {
    return this.call('PUT', `${this.instancePath(project, instance)}/settings`, { body })
  }

  instanceLogs(
    project: string,
    instance: string,
    query: Query<'instance_logs'> = {},
  ): Promise<Ok<'instance_logs', 200>> {
    return this.get(`${this.instancePath(project, instance)}/logs`, query)
  }

  // Databases

  private projectPath(project: string): string {
    return `/projects/${segment(project)}`
  }

  checkProjectPostgres(project: string): Promise<Ok<'check_project_postgres', 200>> {
    return this.get(`${this.projectPath(project)}/postgres`)
  }

  postgresLog(project: string, query: Query<'postgres_log'> = {}): Promise<Ok<'postgres_log', 200>> {
    return this.get(`${this.projectPath(project)}/postgres/log`, query)
  }

  putPostgresLog(project: string, body: Body<'put_postgres_log'>): Promise<Ok<'put_postgres_log', 200>> {
    return this.call('PUT', `${this.projectPath(project)}/postgres/log`, { body })
  }

  postgresActivity(project: string): Promise<Ok<'get_project_postgres_activity', 200>> {
    return this.get(`${this.projectPath(project)}/postgres/activity`)
  }

  listDatabases(project: string): Promise<Ok<'list_project_databases', 200>> {
    return this.get(`${this.projectPath(project)}/databases`)
  }

  createDatabase(project: string, body: Body<'create_project_database'>): Promise<Ok<'create_project_database', 202>> {
    return this.post(`${this.projectPath(project)}/databases`, body)
  }

  /** Uploads a dump (Odoo zip, pg_dump archive or SQL script) and starts restoring it. */
  async restoreDatabase(
    project: string,
    file: Blob,
    query: Query<'restore_project_database'>,
    options: { onprogress?: (progress: UploadProgress) => void; signal?: AbortSignal } = {},
  ): Promise<Ok<'restore_project_database', 202>> {
    const { status, text } = await this.uploader({
      url: this.url(`${this.projectPath(project)}/databases/restore`, query),
      headers: { Accept: 'application/json', [MUTATION_HEADER]: '1', 'Content-Type': 'application/octet-stream' },
      body: file,
      ...options,
    })
    return answer(status, text)
  }

  deleteDatabase(
    project: string,
    database: string,
    body: Body<'delete_project_database'>,
  ): Promise<Ok<'delete_project_database', 202>> {
    return this.call('DELETE', `${this.projectPath(project)}/databases/${segment(database)}`, { body })
  }

  duplicateDatabase(
    project: string,
    database: string,
    body: Body<'duplicate_project_database'>,
  ): Promise<Ok<'duplicate_project_database', 202>> {
    return this.post(`${this.projectPath(project)}/databases/${segment(database)}/duplicate`, body)
  }

  backupDatabase(
    project: string,
    database: string,
    body: Body<'backup_project_database'>,
  ): Promise<Ok<'backup_project_database', 202>> {
    return this.post(`${this.projectPath(project)}/databases/${segment(database)}/backup`, body)
  }

  /** The client-safe level and report stored in a database. Reads only. */
  databaseSafety(project: string, database: string): Promise<Ok<'get_project_database_safety', 200>> {
    return this.get(`${this.projectPath(project)}/databases/${segment(database)}/safety`)
  }

  /** Makes a database the project has client-safe in place, a snapshot first. */
  makeDatabaseSafe(
    project: string,
    database: string,
    body: Body<'make_project_database_safe'>,
  ): Promise<Ok<'make_project_database_safe', 202>> {
    return this.post(`${this.projectPath(project)}/databases/${segment(database)}/make-safe`, body)
  }

  snapshotDatabase(
    project: string,
    database: string,
    body: Body<'snapshot_project_database'>,
  ): Promise<Ok<'snapshot_project_database', 202>> {
    return this.post(`${this.projectPath(project)}/databases/${segment(database)}/snapshot`, body)
  }

  // Backups

  listBackups(project: string): Promise<Ok<'list_project_backups', 200>> {
    return this.get(`${this.projectPath(project)}/backups`)
  }

  backupSettings(project: string): Promise<Ok<'get_backup_settings', 200>> {
    return this.get(`${this.projectPath(project)}/backup-settings`)
  }

  putBackupSettings(project: string, body: Body<'put_backup_settings'>): Promise<Ok<'put_backup_settings', 200>> {
    return this.call('PUT', `${this.projectPath(project)}/backup-settings`, { body })
  }

  /** Where the browser downloads a backup (a plain link; the cookie signs it in). */
  backupUrl(project: string, file: string): string {
    return this.url(`${this.projectPath(project)}/backups/${segment(file)}`)
  }

  /**
   * Where the browser downloads a project's debug bundle (a plain link; the
   * cookie signs it in). `instances` = whose logs go in (all when omitted).
   */
  debugBundleUrl(project: string, options: { instances?: string[]; sql?: boolean; postgres?: boolean } = {}): string {
    return this.url(`${this.projectPath(project)}/debug-bundle`, {
      instances: options.instances?.join(','),
      sql: options.sql,
      postgres: options.postgres,
    })
  }

  deleteBackup(project: string, file: string): Promise<void> {
    return this.call('DELETE', `${this.projectPath(project)}/backups/${segment(file)}`)
  }

  // Snapshots

  listSnapshots(project: string): Promise<Ok<'list_project_snapshots', 200>> {
    return this.get(`${this.projectPath(project)}/snapshots`)
  }

  restoreSnapshot(
    project: string,
    snapshot: string,
    body: Body<'restore_project_snapshot'>,
  ): Promise<Ok<'restore_project_snapshot', 202>> {
    return this.post(`${this.projectPath(project)}/snapshots/${segment(snapshot)}/restore`, body)
  }

  deleteSnapshot(project: string, snapshot: string): Promise<void> {
    return this.call('DELETE', `${this.projectPath(project)}/snapshots/${segment(snapshot)}`)
  }

  // Mail

  listMail(project: string, query: Query<'list_project_mail'> = {}): Promise<Ok<'list_project_mail', 200>> {
    return this.call('GET', `${this.projectPath(project)}/mail`, { query })
  }

  getMail(project: string, id: string): Promise<Ok<'get_project_mail', 200>> {
    return this.get(`${this.projectPath(project)}/mail/${segment(id)}`)
  }

  deleteMail(project: string, id: string): Promise<void> {
    return this.call('DELETE', `${this.projectPath(project)}/mail/${segment(id)}`)
  }

  clearMail(project: string): Promise<Ok<'clear_project_mail', 200>> {
    return this.call('DELETE', `${this.projectPath(project)}/mail`)
  }

  mailSettings(project: string): Promise<Ok<'get_mail_settings', 200>> {
    return this.get(`${this.projectPath(project)}/mail-settings`)
  }

  putMailSettings(project: string, body: Body<'put_mail_settings'>): Promise<Ok<'put_mail_settings', 200>> {
    return this.call('PUT', `${this.projectPath(project)}/mail-settings`, { body })
  }

  /**
   * Where a message's HTML body is served as its own sandboxed document:
   * only ever the `src` of an `<iframe sandbox>`.
   */
  mailHtmlUrl(project: string, id: string): string {
    return this.url(`${this.projectPath(project)}/mail/${segment(id)}/html`)
  }

  /** Where the browser downloads a message as `.eml` (a plain link). */
  mailRawUrl(project: string, id: string): string {
    return this.url(`${this.projectPath(project)}/mail/${segment(id)}/raw`)
  }

  /** Where the browser downloads attachment `index` of a message (a plain link). */
  mailAttachmentUrl(project: string, id: string, index: number): string {
    return this.url(`${this.projectPath(project)}/mail/${segment(id)}/attachments/${index}`)
  }

  // Test runs

  /** The project's test runs, newest first. */
  listTestRuns(project: string): Promise<Ok<'list_test_runs', 200>> {
    return this.get(`${this.projectPath(project)}/test-runs`)
  }

  startTestRun(project: string, body: Body<'start_test_run'>): Promise<Ok<'start_test_run', 202>> {
    return this.post(`${this.projectPath(project)}/test-runs`, body)
  }

  testRunResults(project: string, run: string): Promise<Ok<'get_test_run_results', 200>> {
    return this.get(`${this.projectPath(project)}/test-runs/${segment(run)}/results`)
  }

  /** Where the browser opens a run's `odoo-bin` output (plain text; a plain link). */
  testRunLogUrl(project: string, run: string): string {
    return this.url(`${this.projectPath(project)}/test-runs/${segment(run)}/log`)
  }

  testWatch(project: string): Promise<Ok<'get_test_watch', 200>> {
    return this.get(`${this.projectPath(project)}/test-watch`)
  }

  putTestWatch(project: string, body: Body<'put_test_watch'>): Promise<Ok<'put_test_watch', 200>> {
    return this.call('PUT', `${this.projectPath(project)}/test-watch`, { body })
  }

  // Features

  /** The project's setup as a preset file, and what it leaves out. Reads only. */
  exportPreset(project: string): Promise<Ok<'export_project_preset', 200>> {
    return this.get(`${this.projectPath(project)}/preset`)
  }

  /**
   * Presets committed in the project's addons repositories (`.odhive/preset.toml`).
   * Reads only; the text is untrusted and goes through `reviewPreset` like any other.
   */
  repoPresets(project: string): Promise<Ok<'list_repo_presets', 200>> {
    return this.get(`${this.projectPath(project)}/repo-presets`)
  }

  /** What importing a preset (untrusted text) would do on this machine. Runs nothing. */
  reviewPreset(body: Body<'review_preset'>): Promise<Ok<'review_preset', 200>> {
    return this.post('/presets/review', body)
  }

  /**
   * Imports a preset the developer reviewed and confirmed: `fingerprint` is the
   * confirmed review's, so a changed preset or name runs nothing. Returns the job.
   */
  importPreset(body: Body<'import_preset'>): Promise<Ok<'import_preset', 202>> {
    return this.post('/presets/import', body)
  }

  /** The project's features and the branch each addons repository is on. */
  listFeatures(project: string): Promise<Ok<'list_project_features', 200>> {
    return this.get(`${this.projectPath(project)}/features`)
  }

  /** What a switch to `to` (null: back to the base branch) would do. */
  previewFeatureSwitch(project: string, to: string | null): Promise<Ok<'preview_project_feature_switch', 200>> {
    return this.get(`${this.projectPath(project)}/features/preview`, { to })
  }

  switchFeature(project: string, body: Body<'switch_project_feature'>): Promise<Ok<'switch_project_feature', 202>> {
    return this.post(`${this.projectPath(project)}/features/switch`, body)
  }

  createFeature(project: string, body: Body<'create_project_feature'>): Promise<Ok<'create_project_feature', 202>> {
    return this.post(`${this.projectPath(project)}/features`, body)
  }

  finishFeature(
    project: string,
    feature: string,
    body: Body<'finish_project_feature'>,
  ): Promise<Ok<'finish_project_feature', 202>> {
    return this.post(`${this.projectPath(project)}/features/${segment(feature)}/finish`, body)
  }

  // MCP confirmations (questions AI tools ask the developer)

  /** Questions waiting for the developer's answer, oldest first. */
  listMcpAsks(): Promise<Ok<'list_mcp_asks', 200>> {
    return this.get('/mcp/confirmations')
  }

  /** Allows (`true`) or denies (`false`) a waiting question, once. */
  answerMcpAsk(id: string, allow: boolean): Promise<Ok<'answer_mcp_ask', 200>> {
    return this.post(`/mcp/confirmations/${segment(id)}/answer`, { allow })
  }

  // AI activity (every MCP call) and Disconnect all

  /** AI tool calls, newest first (`after`: only entries with a larger `seq`). */
  mcpActivity(query: Query<'list_mcp_activity'> = {}): Promise<Ok<'list_mcp_activity', 200>> {
    return this.get('/mcp/activity', query)
  }

  /** Forgets the recorded AI activity. */
  clearMcpActivity(): Promise<void> {
    return this.call('DELETE', '/mcp/activity')
  }

  /** What AI tools may do (`[mcp]` in `config.toml`). */
  mcpAccess(): Promise<Ok<'get_mcp_access', 200>> {
    return this.get('/mcp/access')
  }

  /** Disconnect all: AI access off at once, waiting questions denied. */
  disconnectMcp(): Promise<Ok<'disconnect_mcp', 200>> {
    return this.post('/mcp/access/disconnect')
  }

  /** Turns AI access back on, with the level it had. */
  connectMcp(): Promise<Ok<'connect_mcp', 200>> {
    return this.post('/mcp/access/connect')
  }

  /** How to connect each AI tool to `odhive mcp` (text only; nothing is written). */
  mcpSetups(): Promise<Ok<'list_mcp_setups', 200>> {
    return this.get('/mcp/setup')
  }

  // Jobs

  listJobs():Promise<Ok<'list_jobs', 200>> {
    return this.get('/jobs')
  }

  getJob(id: number): Promise<Ok<'get_job', 200>> {
    return this.get(`/jobs/${id}`)
  }

  cancelJob(id: number): Promise<Ok<'cancel_job', 200>> {
    return this.post(`/jobs/${id}/cancel`)
  }
}
