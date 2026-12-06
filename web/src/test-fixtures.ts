// Shapes the API sends, for component and store tests.
import { ADVANCED_SECTIONS, AdvancedStore, type AdvancedSection } from './lib/advanced/advanced.svelte'
import type {
  FeatureInfo,
  FeatureList,
  Backup,
  ClientMessage,
  Containers,
  ContainerView,
  Database,
  DatabaseList,
  Job,
  MailList,
  ModuleDetail,
  ModuleIndexList,
  ModuleSummary,
  OdooContainers,
  OdooProjectView,
  Snapshot,
  EnvCheck,
  EnvCheckReport,
  InstanceInfo,
  InstanceView,
  OdooOption,
  Project,
  ProjectOptions,
  SchemaInfo,
  ServerMessage,
  Status,
  StoredMail,
  RunRecord,
  TestResult,
} from './lib/api'
import type { DatabaseJob } from './lib/databases/progress'
import type { SocketLike } from './lib/live.svelte'

export function instanceView(id: string, extra: Partial<InstanceView> = {}): InstanceView {
  return { id, db: `db_${id}`, workers: 0, reload_mode: 'auto', autofix_mode: 'ask', sql_log: false, ...extra }
}

export function live(project: string, instance: string, status: Status): InstanceInfo {
  return {
    project,
    instance,
    http_port: 8069,
    gevent_port: 8072,
    db: `db_${instance}`,
    supervised: true,
    port_retried: false,
    port_changes: [],
    status,
  }
}

export function project(name: string, instances: InstanceView[] = [], extra: Partial<Project> = {}): Project {
  return {
    name,
    path: `/home/dev/OdHive/projects/${name}`,
    addons_paths: [],
    git: [],
    has_venv: true,
    odoo_version: '19.0',
    odoo_container: false,
    container_python: '3.12',
    instances,
    ...extra,
  }
}

/** A `fetch` that answers `GET /api/v1/projects` with `body` and `status`. */
/** A `fetch` answering every path with `body`, except the environment check (`env`). */
export function projectsFetch(body: unknown, status = 200, env: EnvCheckReport = envReport()): typeof fetch {
  return async (input) => {
    const json = String(input).endsWith('/environment') ? env : body
    return new Response(JSON.stringify(json), { status, headers: { 'Content-Type': 'application/json' } })
  }
}

/**
 * A `fetch` answering `"METHOD /path"` (path below the API prefix, with
 * query) from `routes`; anything else gets 404. Calls are recorded.
 */
export function routedFetch(routes: Record<string, [number, unknown?]>) {
  const calls: { method: string; path: string; headers: Record<string, string>; body: unknown }[] = []
  const fetcher: typeof fetch = async (input, init = {}) => {
    const method = init.method ?? 'GET'
    const path = String(input).replace(/^\/api\/v1/, '')
    const headers = (init.headers ?? {}) as Record<string, string>
    calls.push({ method, path, headers, body: init.body ? JSON.parse(String(init.body)) : undefined })
    const route = routes[`${method} ${path}`]
    if (!route) return new Response(JSON.stringify({ error: 'not_found', message: 'no route' }), { status: 404 })
    const [status, body] = route
    return new Response(body === undefined ? null : JSON.stringify(body), { status })
  }
  return { fetcher, calls }
}

/** A WebSocket stand-in the test drives by hand. */
export class FakeSocket implements SocketLike {
  readyState = 0
  sent: ClientMessage[] = []
  closed: number | null = null
  onopen: ((event: Event) => void) | null = null
  onmessage: ((event: MessageEvent) => void) | null = null
  onclose: ((event: CloseEvent) => void) | null = null
  onerror: ((event: Event) => void) | null = null
  readonly url: string

  constructor(url: string) {
    this.url = url
  }

  send(data: string): void {
    this.sent.push(JSON.parse(data) as ClientMessage)
  }

  close(code = 1005): void {
    this.readyState = 3
    this.closed = code
  }

  open(): void {
    this.readyState = 1
    this.onopen?.(new Event('open'))
  }

  receive(message: ServerMessage | string): void {
    const data = typeof message === 'string' ? message : JSON.stringify(message)
    this.onmessage?.(new MessageEvent('message', { data }))
  }

  /** The connection fails or the server goes away. */
  drop(code = 1006): void {
    this.readyState = 3
    this.onerror?.(new Event('error'))
    this.onclose?.(new CloseEvent('close', { code }))
  }
}

/** Creates `FakeSocket`s and remembers them. */
export function fakeSockets() {
  const sockets: FakeSocket[] = []
  return {
    sockets,
    create: (url: string): FakeSocket => {
      const socket = new FakeSocket(url)
      sockets.push(socket)
      return socket
    },
    last: (): FakeSocket => {
      const socket = sockets.at(-1)
      if (!socket) throw new Error('no socket created')
      return socket
    },
  }
}

/** An OdHive PostgreSQL container; `overrides` replace fields. */
export function pgContainer(overrides: Partial<ContainerView> = {}): ContainerView {
  return {
    name: 'pg17',
    major: 17,
    state: 'exited',
    running: false,
    port: 15432,
    loopback_only: true,
    volume: `odhive-pg-${overrides.name ?? 'pg17'}-data`,
    size: 52428800,
    projects: [],
    ...overrides,
  }
}

/** `GET /containers`: off by default; `on` lists `containers` with Podman. */
export function containersState(on = false, containers: ContainerView[] = []): Containers {
  return {
    enabled: on,
    engine: on ? { kind: 'podman', version: '5.3.1', rootless: true, socket: '/run/user/1000/podman/podman.sock' } : null,
    problem: null,
    versions: [14, 15, 16, 17, 18].map((major) => ({ major, default: major === 17 })),
    odoo_images: [
      { odoo_major: 19, python: '3.12' },
      { odoo_major: 20, python: '3.13' },
    ],
    containers: on ? containers : [],
  }
}

/** One project's Odoo in a container: `shop` on Odoo 19, a running `main` and the venv. */
export function odooProject(overrides: Partial<OdooProjectView> = {}): OdooProjectView {
  const name = overrides.project ?? 'shop'
  return {
    project: name,
    registered: true,
    in_container: true,
    odoo_major: 19,
    python: '3.12',
    venv: `odhive-odoo-${name}-venv`,
    venv_size: 314572800,
    containers: [
      { name: `odhive-odoo-${name}-main`, instance: 'main', state: 'running', running: true, http_port: 8069, loopback_only: true },
    ],
    ...overrides,
  }
}

/** `GET /odoo-containers`: off by default; `on` lists `projects`. */
export function odooContainersState(on = false, projects: OdooProjectView[] = []): OdooContainers {
  return { enabled: on, problem: null, projects: on ? projects : [] }
}

/** An environment check report; `overrides` replace checks by id. */
export function envReport(overrides: Partial<Record<EnvCheck['id'], Partial<EnvCheck>>> = {}): EnvCheckReport {
  const ids: EnvCheck['id'][] = ['postgresql', 'python', 'wkhtmltopdf', 'git', 'uv', 'containers']
  return {
    package_manager: 'apt',
    checks: ids.map((id) => ({
      id,
      status: 'ok',
      summary: 'Found',
      version: null,
      location: null,
      details: [],
      fix: null,
      container_options: [],
      ...overrides[id],
    })),
  }
}

/** An option of the Odoo option schema (a string option in "Common options" unless changed). */
export function odooOption(key: string, extra: Partial<OdooOption> = {}): OdooOption {
  return {
    key,
    type: 'string',
    flags: [`--${key.replace(/_/g, '-')}`],
    default: null,
    help: null,
    group: 'Common options',
    metavar: null,
    file_loadable: true,
    file_exportable: true,
    secret: false,
    ...extra,
  } as OdooOption
}

/** A small option schema: secrets, a choice, an int, a bool, a managed and a command-line only option. */
export const configSchema: SchemaInfo = {
  source: 'introspected',
  schema: {
    series: '19.0',
    options: [
      odooOption('admin_passwd', { group: null, flags: [], secret: true, default: 'admin' }),
      odooOption('db_password', { group: 'Database related options', secret: true }),
      odooOption('db_host', { group: 'Database related options', help: 'specify the database host' }),
      odooOption('log_level', {
        type: 'choice',
        choices: ['info', 'debug', 'warn'],
        default: 'info',
        group: 'Logging Configuration',
      } as Partial<OdooOption>),
      odooOption('limit_time_cpu', { type: 'int', default: 60, group: 'Advanced options' }),
      odooOption('list_db', { type: 'bool', default: true, group: 'Advanced options' }),
      odooOption('http_port', { type: 'int', group: 'HTTP Service Configuration' }),
      odooOption('save', { type: 'bool', file_loadable: false }),
    ],
  },
}

/** Saved options of `configSchema`'s project. */
export function projectOptions(extra: Partial<ProjectOptions> = {}): ProjectOptions {
  return {
    options: { log_level: 'debug', x_module: 'on' },
    secrets_set: ['admin_passwd'],
    secret_keys: ['admin_passwd', 'db_password', 'smtp_password', 'proxy_access_token'],
    managed_keys: ['addons_path', 'data_dir', 'http_port', 'db_name'],
    conf_path: '/home/dev/OdHive/projects/shop/odoo.conf',
    mail_keys: [],
    ...extra,
  }
}

export function database(name: string, extra: Partial<Database> = {}): Database {
  return {
    name,
    valid_name: true,
    odoo: true,
    odoo_series: '19.0',
    odoo_version: '19.0.1.3',
    size_bytes: 12 * 1024 * 1024,
    last_modified: '2026-11-26T09:05:00Z',
    instances: [],
    ...extra,
  }
}

export function databaseList(databases: Database[], extra: Partial<DatabaseList> = {}): DatabaseList {
  return {
    databases,
    hidden: 0,
    settings: { socket_dirs: ['/run/postgresql'], port: 5432, user: 'dev', password_set: false, ssl_mode: 'prefer' },
    ...extra,
  }
}

export function backup(file: string, extra: Partial<Backup> = {}): Backup {
  return { file, database: 'shop_main', format: 'zip', size: 2048, modified_at: Date.UTC(2026, 10, 26, 9, 5), ...extra }
}

export function snapshot(name: string, extra: Partial<Snapshot> = {}): Snapshot {
  return {
    name,
    database: name.split('__snap_')[0] ?? name,
    created_at: Date.UTC(2026, 10, 26, 9, 5),
    filestore: true,
    broken: false,
    size: 8 * 1024 * 1024,
    ...extra,
  }
}

/** A running database job; `extra` sets steps, state, result, … */
export function databaseJob(
  id: number,
  kind: Job['kind'] & DatabaseJob['kind'],
  database: string,
  extra: Partial<Job> = {},
): DatabaseJob {
  const base = {
    id,
    kind,
    project: 'shop',
    database,
    state: 'running',
    started_at: 1,
    steps: [],
    output: [],
    output_dropped: 0,
    ...(kind === 'duplicate_database' ? { source: 'shop_main' } : {}),
    ...(kind === 'restore_snapshot' ? { snapshot: `${database}__snap_20261126090500` } : {}),
  }
  return { ...base, ...extra } as DatabaseJob
}

/** An "Advanced" store with exactly `shown` sections switched on. */
export function advancedStore(...shown: AdvancedSection[]): AdvancedStore {
  const store = new AdvancedStore()
  for (const section of ADVANCED_SECTIONS) store.set(section, shown.includes(section))
  return store
}

/** A message of an inbox list. */
export function stored(id: string, overrides: Partial<StoredMail> = {}): StoredMail {
  return {
    id,
    received_ms: 1_796_000_000_000,
    size: 100,
    subject: `Subject ${id}`,
    from: [{ name: 'My Company', address: 'noreply@shop.test' }],
    to: [{ address: 'admin@shop.test' }],
    cc: [],
    envelope_to: ['admin@shop.test'],
    preview: 'Hello',
    attachments: 0,
    ...overrides,
  }
}

/** One page of an inbox. */
export function mailList(mails: StoredMail[], overrides: Partial<MailList> = {}): MailList {
  return {
    mails,
    matched: mails.length,
    total: mails.length,
    total_bytes: mails.length * 100,
    catching: true,
    port: 2525,
    ...overrides,
  }
}

/** A row of the module browser. */
export function moduleRow(name: string, overrides: Partial<ModuleSummary> = {}): ModuleSummary {
  return {
    technical_name: name,
    name: name.replace(/_/g, ' ').replace(/^./, (c) => c.toUpperCase()),
    version: '1.0',
    summary: `Summary of ${name}`,
    category: 'Sales',
    source: 'custom',
    application: false,
    installable: true,
    shadowed: 0,
    problems: false,
    in_cycle: false,
    states: { shop_main: { state: 'installed', installed_version: '19.0.1.0', needs_update: false } },
    ...overrides,
  }
}

/** The module browser's list. */
export function moduleList(modules: ModuleSummary[], overrides: Partial<ModuleIndexList> = {}): ModuleIndexList {
  return {
    modules,
    total: modules.length,
    categories: ['Sales', 'Sales/CRM'],
    databases: [{ name: 'shop_main', instances: ['main'], series: '19.0', error: null }],
    cycles: [],
    ...overrides,
  }
}

/** One module of the module browser. */
export function moduleDetail(name: string, overrides: Partial<ModuleDetail> = {}): ModuleDetail {
  return {
    module: {
      technical_name: name,
      path: `/home/me/OdHive/projects/shop/addons/${name}`,
      source: 'custom',
      manifest: {
        name: 'Sale X',
        version: '1.0',
        summary: 'Extra sale things',
        category: 'Sales',
        depends: ['sale'],
        license: 'LGPL-3',
        auto_install: false,
        application: false,
        installable: true,
      },
      shadowed: [],
    },
    dependencies: { depends: ['sale'], used_by: ['sale_y'], used_by_all: ['sale_y', 'sale_z'], problems: {}, in_cycle: false },
    tree: {
      root: { name, depends: [{ name: 'sale', depends: [{ name: 'base' }] }] },
      truncated: false,
    },
    databases: [{ name: 'shop_main', instances: ['main'], series: '19.0', error: null }],
    states: { shop_main: { state: 'uninstalled', installed_version: null, needs_update: false } },
    ...overrides,
  }
}

/** A test run record (finished, passed); `extra` overrides. */
export function runRecord(id: string, extra: Partial<RunRecord> = {}): RunRecord {
  return {
    id,
    chrome: true,
    database: `odhive_test_${'0'.repeat(16)}`,
    modules: ['shop_sale'],
    scope: { kind: 'module', module: 'shop_sale' },
    spec: '/shop_sale',
    started_at: 1_000,
    finished_at: 65_000,
    status: 'passed',
    counts: { passed: 2, failed: 0, errors: 0, skipped: 0, total: 2, unfinished: 0 },
    ...extra,
  }
}

/** One test's result (passed). */
export function testResult(cls: string, method: string, extra: Partial<TestResult> = {}): TestResult {
  return { class: cls, method, module: 'shop_sale', status: 'passed', ...extra }
}

/** A running test job of project `shop`. */
export function testJob(id: number, extra: Partial<Job> = {}): Job {
  return {
    id,
    kind: 'test_run',
    project: 'shop',
    state: 'running',
    started_at: 1,
    steps: [],
    output: [],
    output_dropped: 0,
    ...extra,
  } as Job
}

/** A listed feature of project `shop` (instance `main`, one repository). */
export function featureInfo(name: string, extra: Partial<FeatureInfo> = {}): FeatureInfo {
  return {
    name,
    branch: `feature/${name}`,
    base: 'main',
    instance: 'main',
    database: `shop_main_${name}`,
    repos: ['addons'],
    current: false,
    repo_states: [{ repo: '/work/shop/addons', branch_exists: true, merged: false, checked_out: false, stashed: false }],
    ...extra,
  }
}

/** A feature list with one repository on `main`. */
export function featureList(features: FeatureInfo[] = [], extra: Partial<FeatureList> = {}): FeatureList {
  return {
    current: null,
    features,
    repos: {
      problems: [],
      repos: [
        {
          root: '/work/shop/addons',
          addons_paths: ['/work/shop/addons'],
          branch: 'main',
          branches: ['main', '19.0', ...features.map((feature) => feature.branch)],
          branches_total: 2 + features.length,
          dirty: [],
          dirty_total: 0,
        },
      ],
    },
    ...extra,
  }
}

/** A feature job of project `shop`. */
export function featureJob(id: number, extra: Partial<Job> = {}): Job {
  return {
    id,
    kind: 'switch_feature',
    project: 'shop',
    state: 'running',
    started_at: 1,
    steps: [],
    output: [],
    output_dropped: 0,
    ...extra,
  } as Job
}
