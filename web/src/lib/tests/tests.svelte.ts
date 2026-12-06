// The Tests page of a project: start a test run with a scope, follow it,
// and read its results as a tree of modules, classes and tests with their
// tracebacks (`TestRunner`), plus the small texts the page shows.
import type {
  Job,
  RunRecord,
  RunStatus,
  SourceLocation,
  TestCounts,
  TestFailure,
  TestResult,
  TestResults,
  TestScope,
  TestStatus,
  TestStep,
  TestWatchInfo,
} from '../api'
import type { ApiClient } from '../api/client'
import { formatDuration } from '../format'
import type { JobsStore } from '../jobs.svelte'
import { routeHref } from '../router.svelte'
import type { ToastStore } from '../toasts.svelte'

/** Longest tag spec the server takes. */
export const MAX_SPEC_CHARS = 4096
/** Most modules one run takes. */
export const MAX_RUN_MODULES = 200

/** What the page needs from the API (tests pass a fake). */
export type TestsApi = Pick<
  ApiClient,
  | 'listTestRuns'
  | 'startTestRun'
  | 'testRunResults'
  | 'testWatch'
  | 'putTestWatch'
  | 'projectModules'
  | 'openFile'
  | 'cancelJob'
>

/** What the page needs from the jobs store. */
export type TestJobs = Pick<JobsStore, 'jobs' | 'upsert' | 'finished'>

type Loaded<T> = { status: 'loading' } | { status: 'ready'; value: T } | { status: 'error'; message: string }

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

// ---------------------------------------------------------------- scopes

/** The scope picker's choice. */
export type PickerKind = 'module' | 'modules' | 'tags' | 'changed'

export const PICKER_KINDS: { value: PickerKind; label: string }[] = [
  { value: 'module', label: 'One module' },
  { value: 'modules', label: 'Several modules' },
  { value: 'tags', label: 'Tag spec' },
  { value: 'changed', label: 'Changed on this feature' },
]

const MODULE_NAME = /^[A-Za-z0-9_]+$/

/**
 * The scope the picker describes, or why it can't run. The server checks
 * it again (modules in the addons path, the spec's grammar).
 */
export function pickScope(kind: PickerKind, modules: readonly string[], spec: string): TestScope | { error: string } {
  // The server reads the feature checked out and its changed modules.
  if (kind === 'changed') return { kind: 'changed' }
  if (kind === 'tags') {
    const value = spec.trim()
    if (value === '') return { error: 'Type a tag spec, e.g. /my_module or /my_module:TestSale.test_confirm.' }
    if (value.length > MAX_SPEC_CHARS) return { error: `A tag spec has at most ${MAX_SPEC_CHARS} characters.` }
    if (/\s/.test(value)) return { error: 'A tag spec has no spaces: separate filters with commas.' }
    return { kind: 'tags', spec: value }
  }
  const names = modules.filter((name, index) => modules.indexOf(name) === index)
  const bad = names.find((name) => !MODULE_NAME.test(name))
  if (bad !== undefined) return { error: `“${bad}” is not a module name.` }
  if (kind === 'module') {
    const name = names[0]
    return name === undefined ? { error: 'Choose a module.' } : { kind: 'module', module: name }
  }
  if (names.length === 0) return { error: 'Choose at least one module.' }
  if (names.length > MAX_RUN_MODULES) return { error: `A run takes at most ${MAX_RUN_MODULES} modules.` }
  return { kind: 'modules', modules: [...names].sort() }
}

/** A run's scope in a few words. */
export function scopeText(scope: TestScope): string {
  switch (scope.kind) {
    case 'module':
      return scope.module
    case 'modules':
      return scope.modules.length <= 3 ? scope.modules.join(', ') : `${scope.modules.length} modules`
    case 'tags':
      return scope.spec
    case 'failed':
      return 'Failed tests again'
    case 'changed':
      return scope.feature ? `Changed on ${scope.feature}` : 'Changed on this feature'
  }
}

// ---------------------------------------------------------------- runs

export const RUN_STATUS_LABEL: Record<RunStatus, string> = {
  running: 'Running',
  passed: 'Passed',
  failed: 'Failed',
  error: "Couldn't run",
  timed_out: 'Timed out',
  cancelled: 'Cancelled',
}

export type Tone = 'ok' | 'bad' | 'warn' | 'muted' | 'active'

export const RUN_STATUS_TONE: Record<RunStatus, Tone> = {
  running: 'active',
  passed: 'ok',
  failed: 'bad',
  error: 'bad',
  timed_out: 'warn',
  cancelled: 'muted',
}

export const TEST_STATUS_LABEL: Record<TestStatus, string> = {
  passed: 'passed',
  skipped: 'skipped',
  failed: 'failed',
  error: 'error',
  unfinished: 'unfinished',
}

export const TEST_STATUS_TONE: Record<TestStatus, Tone> = {
  passed: 'ok',
  skipped: 'muted',
  failed: 'bad',
  error: 'bad',
  unfinished: 'warn',
}

/** A run's counts in words, e.g. `12 passed · 1 failed`; '' when it has none. */
export function countsText(counts: TestCounts | null | undefined): string {
  if (!counts) return ''
  const parts: string[] = [`${counts.passed} passed`]
  if (counts.failed > 0) parts.push(`${counts.failed} failed`)
  if (counts.errors > 0) parts.push(`${counts.errors} ${counts.errors === 1 ? 'error' : 'errors'}`)
  if (counts.skipped > 0) parts.push(`${counts.skipped} skipped`)
  if (counts.unfinished > 0) parts.push(`${counts.unfinished} unfinished`)
  return parts.join(' · ')
}

/** How long a run took, e.g. `1m 04s`; null while it runs. */
export function runDuration(run: Pick<RunRecord, 'started_at' | 'finished_at'>): string | null {
  if (run.finished_at == null) return null
  return formatDuration(run.finished_at - run.started_at)
}

/** Whether "Re-run failed" has something to re-run in `run`. */
export function hasFailures(run: Pick<RunRecord, 'counts'>): boolean {
  const counts = run.counts
  return counts != null && counts.failed + counts.errors + counts.unfinished > 0
}

// ---------------------------------------------------------------- results tree

export interface ClassNode {
  /** `module/Class`, unique in the tree. */
  key: string
  name: string
  status: TestStatus
  tests: TestResult[]
}

export interface ModuleNode {
  name: string
  status: TestStatus
  counts: Record<TestStatus, number>
  classes: ClassNode[]
}

/** Placeholder when the log names no module for a test. */
export const UNKNOWN_MODULE = '(no module)'

const SEVERITY: TestStatus[] = ['error', 'failed', 'unfinished', 'passed', 'skipped']

/** The status a group shows: its worst test's (skipped only when all are). */
export function worstStatus(statuses: Iterable<TestStatus>): TestStatus {
  let best = SEVERITY.length - 1
  for (const status of statuses) best = Math.min(best, SEVERITY.indexOf(status))
  return SEVERITY[best] ?? 'skipped'
}

function emptyCounts(): Record<TestStatus, number> {
  return { passed: 0, skipped: 0, failed: 0, error: 0, unfinished: 0 }
}

/** Results grouped by module, then class, in the order they ran. */
export function buildTree(tests: readonly TestResult[]): ModuleNode[] {
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- local, not state
  const modules = new Map<string, { counts: Record<TestStatus, number>; classes: Map<string, TestResult[]> }>()
  for (const test of tests) {
    const name = test.module ?? UNKNOWN_MODULE
    let module = modules.get(name)
    if (!module) {
      // eslint-disable-next-line svelte/prefer-svelte-reactivity -- local, not state
      module = { counts: emptyCounts(), classes: new Map() }
      modules.set(name, module)
    }
    module.counts[test.status] += 1
    const list = module.classes.get(test.class) ?? []
    list.push(test)
    module.classes.set(test.class, list)
  }
  return [...modules].map(([name, module]) => {
    const classes = [...module.classes].map(([cls, list]) => ({
      key: `${name}/${cls}`,
      name: cls,
      status: worstStatus(list.map((test) => test.status)),
      tests: list,
    }))
    return {
      name,
      counts: module.counts,
      status: worstStatus(classes.map((node) => node.status)),
      classes,
    }
  })
}

/** Keeps only the tests that did not pass (or were not skipped). */
export function onlyProblems(tests: readonly TestResult[]): TestResult[] {
  return tests.filter((test) => test.status !== 'passed' && test.status !== 'skipped')
}

/** A test's id in the page, e.g. `sale/TestSale.test_confirm`. */
export function testKey(test: Pick<TestResult, 'module' | 'class' | 'method'>): string {
  return `${test.module ?? UNKNOWN_MODULE}/${test.class}.${test.method}`
}

/** Frames of Odoo's test machinery and of Python itself, never what to open first. */
const LIBRARY_PATH = /(\/odoo\/tests\/|\/site-packages\/|\/lib\/python3[^/]*\/|^<)/

/**
 * The traceback frame to open first: the deepest one outside Odoo's test
 * machinery and Python's libraries (the test's own line, usually), else
 * the deepest one.
 */
export function primaryLocation(failure: Pick<TestFailure, 'locations'>): SourceLocation | null {
  const frames = failure.locations
  for (let i = frames.length - 1; i >= 0; i -= 1) {
    const frame = frames[i]
    if (frame && !LIBRARY_PATH.test(frame.path)) return frame
  }
  return frames[frames.length - 1] ?? null
}

/** A path cut to its last `parts` folders, for buttons. */
export function shortPath(path: string, parts = 3): string {
  const pieces = path.split('/').filter((piece) => piece !== '')
  return pieces.length <= parts ? path : `…/${pieces.slice(-parts).join('/')}`
}

// ---------------------------------------------------------------- live progress

export const STEP_LABEL: Record<TestStep, string> = {
  build_base: 'Building the template database with the dependencies',
  copy_base: 'Copying it for this run',
  run_tests: 'Running the tests',
  cleanup: 'Dropping the run database',
}

export interface Progress {
  step: TestStep | null
  /** Tests started so far (`Starting … ...` lines). */
  started: number
  /** `FAIL:` blocks so far. */
  failed: number
  /** `ERROR:` blocks so far. */
  errors: number
  /** The module Odoo is loading, from `Loading module <m>` lines. */
  module: string | null
}

const STARTING = /: Starting \S+ \.\.\.\s*$/
const FAIL = /: FAIL: /
const ERROR = /: ERROR: /
const LOADING = /: Loading module (\w+) /

/** What a running test job has done so far, from its steps and Odoo's output. */
export function testProgress(job: Pick<Job, 'steps'>): Progress {
  const progress: Progress = { step: null, started: 0, failed: 0, errors: 0, module: null }
  for (const step of job.steps) {
    if (step.job !== 'test_run') continue
    if (step.event === 'step') progress.step = step.step
    else if (step.event === 'output') {
      const line = step.line
      if (STARTING.test(line)) progress.started += 1
      else if (FAIL.test(line)) progress.failed += 1
      else if (ERROR.test(line)) progress.errors += 1
      else {
        const loading = LOADING.exec(line)
        if (loading?.[1]) progress.module = loading[1]
      }
    }
  }
  return progress
}

/** The project's running test job (a manual run or a watch run), if any. */
export function runningTestJob(jobs: readonly Job[], project: string): Job | undefined {
  return jobs.find((job) => job.kind === 'test_run' && job.project === project && job.state === 'running')
}

// ---------------------------------------------------------------- the page

export class TestRunner {
  runs = $state<Loaded<RunRecord[]>>({ status: 'loading' })
  /** The project's own modules, for the scope picker. */
  modules = $state<string[]>([])
  watch = $state<TestWatchInfo | null>(null)
  selected = $state<string | null>(null)
  results = $state<Loaded<TestResults> | null>(null)
  /** Last failure to start, cancel, open or switch. */
  error = $state<string | null>(null)
  /** A start request is on its way. */
  starting = $state(false)

  private resultsSeq = 0
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- ids only, never rendered
  private followed = new Set<number>()
  private disposed = false

  constructor(
    private readonly api: TestsApi,
    private readonly jobs: TestJobs,
    readonly project: string,
  ) {}

  get list(): RunRecord[] {
    return this.runs.status === 'ready' ? this.runs.value : []
  }

  get run(): RunRecord | undefined {
    return this.list.find((run) => run.id === this.selected)
  }

  /** The project's running test job, if any. */
  get active(): Job | undefined {
    return runningTestJob(this.jobs.jobs, this.project)
  }

  /** Reads the runs, watch mode and the modules; opens the newest run when none is open. */
  async load(): Promise<void> {
    await Promise.all([this.loadRuns(), this.loadWatch(), this.loadModules()])
  }

  async loadRuns(): Promise<void> {
    try {
      const value = await this.api.listTestRuns(this.project)
      if (this.disposed) return
      this.runs = { status: 'ready', value }
      const open = this.selected === null ? undefined : value.find((run) => run.id === this.selected)
      const target = open ?? value.find((run) => run.status !== 'running')
      if (target && (target.id !== this.selected || this.results === null || open?.status === 'running')) {
        await this.select(target.id)
      }
    } catch (error) {
      if (!this.disposed) this.runs = { status: 'error', message: message(error) }
    }
  }

  private async loadWatch(): Promise<void> {
    try {
      const value = await this.api.testWatch(this.project)
      if (!this.disposed) this.watch = value
    } catch {
      // The switch stays hidden; the rest of the page works.
      if (!this.disposed) this.watch = null
    }
  }

  private async loadModules(): Promise<void> {
    try {
      const value = await this.api.projectModules(this.project)
      if (!this.disposed) this.modules = value.modules.filter((module) => module.custom).map((module) => module.name).sort()
    } catch {
      // The picker still takes typed names.
      if (!this.disposed) this.modules = []
    }
  }

  /** Opens a run's results. */
  async select(id: string): Promise<void> {
    const seq = ++this.resultsSeq
    this.selected = id
    this.results = { status: 'loading' }
    try {
      const value = await this.api.testRunResults(this.project, id)
      if (seq === this.resultsSeq && !this.disposed) this.results = { status: 'ready', value }
    } catch (error) {
      if (seq === this.resultsSeq && !this.disposed) this.results = { status: 'error', message: message(error) }
    }
  }

  /** Starts a run and follows it until it ends. */
  async start(scope: TestScope, freshBase = false): Promise<boolean> {
    if (this.starting || this.active) return false
    this.starting = true
    this.error = null
    try {
      const job = await this.api.startTestRun(this.project, freshBase ? { scope, fresh_base: true } : { scope })
      this.jobs.upsert(job)
      void this.follow(job.id)
      return true
    } catch (error) {
      this.error = message(error)
      return false
    } finally {
      this.starting = false
    }
  }

  /** Re-runs the tests that failed in `run` (the newest with results when not given). */
  rerunFailed(run?: string): Promise<boolean> {
    return this.start(run === undefined ? { kind: 'failed' } : { kind: 'failed', run })
  }

  /** Reads the runs again once job `id` ends (once per job). */
  async follow(id: number): Promise<void> {
    if (this.followed.has(id)) return
    this.followed.add(id)
    try {
      const job = await this.jobs.finished(id)
      if (this.disposed) return
      if (job.state === 'failed' && job.error) this.error = job.error.message
    } catch {
      // The job is gone (service restarted): read what was recorded.
    }
    if (this.disposed) return
    this.selected = null
    await Promise.all([this.loadRuns(), this.loadWatch()])
  }

  /** Stops the running test job; its database is dropped. */
  async cancel(): Promise<void> {
    const job = this.active
    if (!job) return
    this.error = null
    try {
      this.jobs.upsert(await this.api.cancelJob(job.id))
    } catch (error) {
      this.error = message(error)
    }
  }

  /** Opens a traceback frame in the user's editor. */
  async open(location: Pick<SourceLocation, 'path' | 'line'>): Promise<void> {
    this.error = null
    try {
      await this.api.openFile(this.project, { path: location.path, line: Math.max(1, location.line) })
    } catch (error) {
      this.error = message(error)
    }
  }

  /** Turns watch mode on or off. */
  async setWatch(enabled: boolean): Promise<void> {
    this.error = null
    try {
      this.watch = await this.api.putTestWatch(this.project, { enabled })
    } catch (error) {
      this.error = message(error)
    }
  }

  dispose(): void {
    this.disposed = true
    this.resultsSeq++
  }
}

/**
 * Starts re-running the tests that failed in the project's newest run with
 * results (the Ctrl+K entry), then opens the Tests page to follow it. A
 * refusal (no earlier run, nothing failed, a run already going) is shown
 * as a toast.
 */
export async function rerunFailedFrom(
  deps: {
    api: Pick<ApiClient, 'startTestRun'>
    jobs: Pick<JobsStore, 'upsert'>
    toasts: Pick<ToastStore, 'push'>
    navigate: (href: string) => void
  },
  project: string,
): Promise<void> {
  try {
    deps.jobs.upsert(await deps.api.startTestRun(project, { scope: { kind: 'failed' } }))
  } catch (error) {
    deps.toasts.push({ kind: 'error', title: `Failed tests of ${project} not re-run`, body: message(error) })
    return
  }
  deps.navigate(routeHref({ name: 'tests', project }))
}
