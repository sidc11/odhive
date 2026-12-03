// The module browser page: every module of a project's addons path with
// its manifest, dependencies and state in each database the project's
// instances use (`ModuleBrowser`), and the small texts the page shows.
import type {
  DependencyProblem,
  IndexedModule,
  ModuleDbState,
  ModuleDetail,
  ModuleIndexList,
  ModuleSource,
  ModuleSummary,
} from '../api'
import type { ApiClient } from '../api/client'

/** Wait after typing before searching. */
export const SEARCH_DELAY_MS = 250
/** Longest search text or category the server takes. */
export const MAX_FILTER_CHARS = 200
/** The manifest file Odoo 19 and 20 read. */
export const MANIFEST_FILE = '__manifest__.py'

export type SourceFilter = ModuleSource | 'all'
export type StateFilter = 'all' | 'installed' | 'not_installed' | 'needs_update' | 'pending' | 'problems'
export type ModuleAction = 'install' | 'update'

export const SOURCE_FILTERS: { value: SourceFilter; label: string }[] = [
  { value: 'all', label: 'All sources' },
  { value: 'custom', label: 'Custom' },
  { value: 'odoo', label: 'Odoo' },
  { value: 'enterprise', label: 'Enterprise' },
]

export const STATE_FILTERS: { value: StateFilter; label: string }[] = [
  { value: 'all', label: 'Any state' },
  { value: 'installed', label: 'Installed' },
  { value: 'not_installed', label: 'Not installed' },
  { value: 'needs_update', label: 'Needs update' },
  { value: 'pending', label: 'Pending (to install, update or remove)' },
  { value: 'problems', label: 'With problems' },
]

/** What the page needs from the API (tests pass a fake). */
export type ModulesApi = Pick<ApiClient, 'moduleIndex' | 'moduleDetail' | 'openFile' | 'applyModuleActions'>

type Loaded<T> = { status: 'loading' } | { status: 'ready'; value: T } | { status: 'error'; message: string }

export type ChipTone = 'ok' | 'warn' | 'pending' | 'muted' | 'bad'

/** A module's state in one database, as a chip. */
export interface StateChip {
  label: string
  tone: ChipTone
  /** Longer explanation for the tooltip. */
  title: string
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** The chip for a module's state in a database. */
export function stateChip(state: ModuleDbState | undefined): StateChip {
  if (state === undefined) return { label: 'not read', tone: 'muted', title: 'This database could not be read.' }
  const installed = `Installed${state.installed_version ? ` ${state.installed_version}` : ''}`
  switch (state.state) {
    case 'installed':
      return state.needs_update
        ? { label: 'needs update', tone: 'warn', title: `${installed}; the manifest has a newer version.` }
        : { label: 'installed', tone: 'ok', title: `${installed}.` }
    case 'uninstalled':
      return { label: 'not installed', tone: 'muted', title: 'Not installed.' }
    case 'to_install':
      return { label: 'to install', tone: 'pending', title: 'Odoo installs it at its next module update.' }
    case 'to_upgrade':
      return { label: 'to update', tone: 'pending', title: 'Odoo updates it at its next module update.' }
    case 'to_remove':
      return { label: 'to remove', tone: 'pending', title: 'Odoo removes it at its next module update.' }
    case 'uninstallable':
      return { label: 'not installable', tone: 'bad', title: 'Odoo marked it as not installable.' }
    case 'other':
      return { label: 'other', tone: 'muted', title: 'A state OdHive does not know.' }
    case null:
    case undefined:
      return {
        label: 'not listed',
        tone: 'muted',
        title: "This database doesn't list it yet (added after Odoo's last Update Apps List). Installing it lists it.",
      }
  }
}

/** Install or update, as fits the module's state in a database; null when neither does. */
export function actionFor(state: ModuleDbState | undefined, installable: boolean): ModuleAction | null {
  if (state === undefined) return null
  switch (state.state) {
    case 'installed':
      return 'update'
    case 'uninstalled':
    case null:
    case undefined:
      return installable ? 'install' : null
    default:
      return null
  }
}

export function sourceLabel(source: ModuleSource): string {
  switch (source) {
    case 'custom':
      return 'Custom'
    case 'odoo':
      return 'Odoo'
    case 'enterprise':
      return 'Enterprise'
  }
}

export function problemText(problem: DependencyProblem): string {
  switch (problem) {
    case 'missing':
      return 'not found in the addons path'
    case 'unreadable':
      return "manifest can't be read"
    case 'not_installable':
      return 'not installable'
  }
}

/** `auto_install` of a manifest in words. */
export function autoInstallText(value: boolean | string[]): string {
  if (typeof value === 'boolean') return value ? 'Yes, once its dependencies are installed' : 'No'
  return value.length === 0 ? 'Yes, once its dependencies are installed' : `Yes, once ${value.join(', ')} are installed`
}

/** The module's manifest file. */
export function manifestPath(module: Pick<IndexedModule, 'path'>): string {
  return `${module.path.replace(/\/+$/, '')}/${MANIFEST_FILE}`
}

/** Odoo's Apps page of a running instance, where a module is uninstalled. */
export function appsUrl(port: number): string {
  return `http://127.0.0.1:${port}/odoo/apps`
}

/** The default source filter: custom modules in Simple mode, all in Advanced. */
export function defaultSource(advanced: boolean): SourceFilter {
  return advanced ? 'all' : 'custom'
}

/** One project's module browser. */
export class ModuleBrowser {
  list = $state<Loaded<ModuleIndexList>>({ status: 'loading' })
  query = $state('')
  source = $state<SourceFilter>('all')
  category = $state('')
  stateFilter = $state<StateFilter>('all')
  /** One database to read, or '' for all the project uses. */
  database = $state('')
  selected = $state<string | null>(null)
  detail = $state<Loaded<ModuleDetail> | null>(null)
  /** Last action or editor failure. */
  error = $state<string | null>(null)
  /** Last action that went through. */
  notice = $state<string | null>(null)
  /** Instance being restarted for an action. */
  busy = $state<string | null>(null)

  private listSeq = 0
  private detailSeq = 0
  private timer: ReturnType<typeof setTimeout> | null = null

  constructor(
    private readonly api: ModulesApi,
    readonly project: string,
    options: { source?: SourceFilter } = {},
  ) {
    this.source = options.source ?? 'all'
  }

  get modules(): ModuleSummary[] {
    return this.list.status === 'ready' ? this.list.value.modules : []
  }

  /** Any filter other than the search text is set. */
  get filtered(): boolean {
    return this.source !== 'all' || this.category !== '' || this.stateFilter !== 'all' || this.database !== ''
  }

  async load(): Promise<void> {
    const seq = ++this.listSeq
    if (this.list.status !== 'ready') this.list = { status: 'loading' }
    const query: Parameters<ModulesApi['moduleIndex']>[1] = {}
    const q = this.query.trim().slice(0, MAX_FILTER_CHARS)
    if (q !== '') query.q = q
    if (this.source !== 'all') query.source = this.source
    if (this.category !== '') query.category = this.category
    if (this.stateFilter !== 'all') query.state = this.stateFilter
    if (this.database !== '') query.database = this.database
    try {
      const value = await this.api.moduleIndex(this.project, query)
      if (seq === this.listSeq) this.list = { status: 'ready', value }
    } catch (error) {
      if (seq === this.listSeq) this.list = { status: 'error', message: message(error) }
    }
  }

  /** Searches after a short pause in typing. */
  search(text: string): void {
    this.query = text
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = setTimeout(() => {
      this.timer = null
      void this.load()
    }, SEARCH_DELAY_MS)
  }

  setSource(source: SourceFilter): Promise<void> {
    this.source = source
    return this.load()
  }

  setCategory(category: string): Promise<void> {
    this.category = category
    return this.load()
  }

  setState(state: StateFilter): Promise<void> {
    this.stateFilter = state
    return this.load()
  }

  setDatabase(database: string): Promise<void> {
    this.database = database
    return this.load()
  }

  /** Clears every filter and the search. */
  clearFilters(): Promise<void> {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    this.query = ''
    this.source = 'all'
    this.category = ''
    this.stateFilter = 'all'
    this.database = ''
    return this.load()
  }

  async select(name: string): Promise<void> {
    const seq = ++this.detailSeq
    this.selected = name
    this.error = null
    this.notice = null
    this.detail = { status: 'loading' }
    try {
      const value = await this.api.moduleDetail(this.project, name)
      if (seq === this.detailSeq) this.detail = { status: 'ready', value }
    } catch (error) {
      if (seq === this.detailSeq) this.detail = { status: 'error', message: message(error) }
    }
  }

  close(): void {
    this.detailSeq++
    this.selected = null
    this.detail = null
    this.error = null
    this.notice = null
  }

  /** Reads the list and the open module again. */
  async reload(): Promise<void> {
    const selected = this.selected
    await Promise.all([this.load(), selected === null ? Promise.resolve() : this.select(selected)])
  }

  /** Opens the module's manifest in the user's editor. */
  async openManifest(module: Pick<IndexedModule, 'path'>): Promise<void> {
    this.error = null
    try {
      await this.api.openFile(this.project, { path: manifestPath(module), line: 1 })
    } catch (error) {
      this.error = message(error)
    }
  }

  /** Restarts `instance` installing or updating `module`. */
  async act(instance: string, action: ModuleAction, module: string): Promise<void> {
    if (this.busy !== null) return
    this.busy = instance
    this.error = null
    this.notice = null
    try {
      await this.api.applyModuleActions(this.project, instance, action === 'install' ? { install: [module] } : { update: [module] })
      this.notice = `Restarting ${instance} to ${action} ${module}. The state changes once Odoo has loaded it: reload to see it.`
    } catch (error) {
      this.error = message(error)
    } finally {
      this.busy = null
    }
  }

  dispose(): void {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    this.listSeq++
    this.detailSeq++
  }
}
