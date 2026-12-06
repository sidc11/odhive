// Features of a project: a git branch of its addons repositories with its
// own database. `FeatureStore` keeps each project's feature list (the
// project header, the Features page and Ctrl+K read it) and starts the
// switch, create and finish jobs; `FeatureDialogs` says which switch dialog
// is open. The rest are the small texts the views show.
import type {
  CreateFeature,
  DirtyFile,
  FeatureInfo,
  FeatureList,
  FeatureStep,
  FinishFeature,
  Job,
  SwitchFeature,
  SwitchPreview,
  SwitchStep,
} from '../api'
import type { ApiClient } from '../api/client'
import { failureOf, type Failure } from '../errors/friendly'
import type { JobsStore } from '../jobs.svelte'

/** What the views need from the API (tests pass a fake). */
export type FeaturesApi = Pick<
  ApiClient,
  'listFeatures' | 'previewFeatureSwitch' | 'switchFeature' | 'createFeature' | 'finishFeature'
>

/** What they need from the jobs store. */
export type FeatureJobs = Pick<JobsStore, 'jobs' | 'upsert' | 'finished'>

export type Loaded<T> = { status: 'loading' } | { status: 'ready'; value: T } | { status: 'error'; failure: Failure }

// ---------------------------------------------------------------- names

/** A feature name, as the server checks it. */
export const FEATURE_NAME = /^[a-z0-9][a-z0-9_-]{0,39}$/
/** Longest branch name the server takes. */
export const MAX_BRANCH_BYTES = 200

/** Why `name` can't be a feature name, or null. */
export function featureNameProblem(name: string): string | null {
  if (name === '') return 'Type a name, e.g. invoice-qr.'
  if (name.length > 40) return 'A feature name has at most 40 characters.'
  if (!FEATURE_NAME.test(name)) {
    return 'Use lower-case letters, digits, - and _, starting with a letter or a digit.'
  }
  return null
}

/**
 * Why `branch` can't be a branch name, or null. Git's rules narrowed to
 * what the server takes; it checks again.
 */
export function branchProblem(branch: string): string | null {
  if (branch === '') return 'Type a branch name.'
  if (new TextEncoder().encode(branch).length > MAX_BRANCH_BYTES) {
    return `A branch name has at most ${MAX_BRANCH_BYTES} characters.`
  }
  if (!/^[A-Za-z0-9._/-]+$/.test(branch)) return 'Use letters, digits, ., _, / and - only.'
  if (branch.startsWith('-')) return 'A branch name never starts with -.'
  if (
    branch.startsWith('/') ||
    branch.endsWith('/') ||
    branch.endsWith('.') ||
    branch.endsWith('.lock') ||
    branch.includes('..') ||
    branch.includes('//') ||
    branch.split('/').some((part) => part.startsWith('.'))
  ) {
    return `“${branch}” is not a valid git branch name.`
  }
  return null
}

/** The branch a new feature gets when none is typed. */
export function defaultBranch(name: string): string {
  return `feature/${name}`
}

/** The database a new feature gets: `<instance database>_<name>`. */
export function featureDatabase(instanceDatabase: string, name: string): string {
  return `${instanceDatabase}_${name}`
}

// ---------------------------------------------------------------- states

export type Tone = 'ok' | 'bad' | 'warn' | 'muted'

/** A feature's merged state over its repositories, for the list. */
export function mergedState(feature: Pick<FeatureInfo, 'repo_states' | 'problem'>): { label: string; tone: Tone } {
  if (feature.problem) return { label: "Can't read", tone: 'bad' }
  const repos = feature.repo_states
  if (repos.length > 0 && repos.every((repo) => !repo.branch_exists)) return { label: 'Branch gone', tone: 'muted' }
  const present = repos.filter((repo) => repo.branch_exists)
  if (present.some((repo) => repo.merged === false)) return { label: 'Not merged', tone: 'warn' }
  if (present.length > 0 && present.every((repo) => repo.merged === true)) return { label: 'Merged', tone: 'ok' }
  return { label: 'Unknown', tone: 'muted' }
}

/** Whether OdHive keeps stashed work of the feature's branch somewhere. */
export function hasStash(feature: Pick<FeatureInfo, 'repo_states'>): boolean {
  return feature.repo_states.some((repo) => repo.stashed)
}

/** The current feature's entry, if the list names one. */
export function currentFeature(list: FeatureList): FeatureInfo | undefined {
  return list.current == null ? undefined : list.features.find((feature) => feature.name === list.current)
}

/**
 * The branches checked out, without repeats, in repository order (a
 * detached head shows as its commit).
 */
export function checkedOut(list: Pick<FeatureList, 'repos'>): string[] {
  const names = list.repos.repos.map((repo) => repo.branch ?? (repo.commit ? `detached at ${repo.commit}` : 'detached'))
  return names.filter((name, index) => names.indexOf(name) === index)
}

/** Whether the project has anything to show about features (a repository or a feature). */
export function hasFeatureSupport(list: Pick<FeatureList, 'repos' | 'features'>): boolean {
  return list.repos.repos.length > 0 || list.features.length > 0
}

/** Uncommitted files of every repository. */
export function dirtyCount(list: Pick<FeatureList, 'repos'>): number {
  return list.repos.repos.reduce((sum, repo) => sum + repo.dirty_total, 0)
}

/** Git's two-letter status code in a word. */
export function dirtyLabel(file: Pick<DirtyFile, 'code'>): string {
  const code = file.code
  if (code === '??') return 'untracked'
  if (code.includes('U') || code === 'AA' || code === 'DD') return 'conflict'
  if (code.includes('R')) return 'renamed'
  if (code.includes('D')) return 'deleted'
  if (code.includes('A')) return 'added'
  return 'modified'
}

/** A repository root in a few words: its last two folders. */
export function repoName(root: string): string {
  const parts = root.split('/').filter((part) => part !== '')
  return parts.length <= 2 ? root : `…/${parts.slice(-2).join('/')}`
}

// ---------------------------------------------------------------- switch preview

/** Uncommitted files the switch would stash, over every repository. */
export function previewDirty(preview: Pick<SwitchPreview, 'repos'>): number {
  return preview.repos.reduce((sum, repo) => sum + repo.dirty_total, 0)
}

/**
 * Why the switch can't go as the preview stands, or null: work in a
 * repository where an older OdHive stash of the same branch is still
 * pending (two stashes would conflict).
 */
export function previewBlocker(preview: Pick<SwitchPreview, 'repos'>): string | null {
  const blocked = preview.repos.filter((repo) => repo.stash_pending && repo.dirty_total > 0)
  if (blocked.length === 0) return null
  const where = blocked.map((repo) => `${repoName(repo.repo)} (${repo.from})`).join(', ')
  return `OdHive still keeps an earlier stash of ${where} that could not be applied. Apply or drop it with git first (git stash list), then switch.`
}

/** The `-u` list in words. */
export function updateText(update: readonly string[]): string {
  if (update.length === 0) return 'No module changes: nothing is updated.'
  if (update.length === 1 && update[0] === 'all') return 'Too many modules changed: every module is updated (-u all).'
  return `Updated with -u: ${update.join(', ')}`
}

// ---------------------------------------------------------------- jobs

export const SWITCH_STEP_LABEL: Record<SwitchStep, string> = {
  check: 'Checking the repositories',
  stop_instances: 'Stopping the running instances',
  snapshot: 'Taking a snapshot',
  switch_branches: 'Switching branches',
  start_instances: 'Starting the instances with the changed modules',
  roll_back: 'Going back to where it was',
}

export const FEATURE_STEP_LABEL: Record<FeatureStep, string> = {
  branches: 'Branches',
  stop_instances: 'Stopping the instances on the database copied',
  copy_database: 'Copying the database',
  restart_instances: 'Starting the instances again',
  save_settings: 'Saving odhive.toml',
  drop_database: 'Dropping the database',
  undo: 'Undoing what was done',
}

export type FeatureJobKind = 'switch_feature' | 'create_feature' | 'finish_feature'

const FEATURE_JOBS: readonly string[] = ['switch_feature', 'create_feature', 'finish_feature']

/** The project's running switch, create or finish job (one at a time). */
export function runningFeatureJob(jobs: readonly Job[], project: string): Job | undefined {
  return jobs.find(
    (job) => FEATURE_JOBS.includes(job.kind) && 'project' in job && job.project === project && job.state === 'running',
  )
}

/** What a feature job does now, from its last step; null before its first. */
export function featureJobStep(job: Pick<Job, 'steps'>): string | null {
  let label: string | null = null
  for (const step of job.steps) {
    if (step.job === 'switch_feature') {
      if (step.event === 'step') label = SWITCH_STEP_LABEL[step.step]
    } else if (step.job === 'create_feature' || step.job === 'finish_feature') {
      if (step.event === 'step') label = FEATURE_STEP_LABEL[step.step]
    }
  }
  return label
}

/** A feature job in a few words, e.g. "Switching to invoice-qr". */
export function featureJobTitle(job: Job): string {
  switch (job.kind) {
    case 'switch_feature':
      return 'Switching feature'
    case 'create_feature':
      return `Making feature ${job.feature}`
    case 'finish_feature':
      return `Finishing feature ${job.feature}`
    default:
      return 'Working'
  }
}

/** What a finished switch did, in short lines for the dialog. */
export function switchSummary(job: Job): string[] {
  if (job.result?.kind !== 'switch_feature') return []
  const outcome = job.result.outcome
  const lines = [`Now on ${outcome.to ? `feature ${outcome.to}` : 'the base branch'} (${outcome.branch}).`]
  lines.push(
    outcome.updated.length === 0
      ? 'No module needed an update.'
      : outcome.updated.length === 1 && outcome.updated[0] === 'all'
        ? 'Every module was updated.'
        : `Updated: ${outcome.updated.join(', ')}.`,
  )
  for (const repo of outcome.repos) {
    if (repo.stashed) lines.push(`Your work on ${repo.from} in ${repoName(repo.repo)} was stashed; it comes back when you switch back.`)
    if (repo.restored) lines.push(`Work stashed earlier in ${repoName(repo.repo)} was put back.`)
    if (repo.restore_problem) lines.push(`Stashed work in ${repoName(repo.repo)} was kept, not applied: ${repo.restore_problem}`)
  }
  if (outcome.snapshot) lines.push(`Snapshot taken: ${outcome.snapshot}.`)
  if (outcome.started.length > 0) lines.push(`Started: ${outcome.started.join(', ')}.`)
  return lines
}

// ---------------------------------------------------------------- the store

export class FeatureStore {
  /** Each project's feature list, by project name. */
  lists = $state<Record<string, Loaded<FeatureList>>>({})
  /** A request to start a job is on its way. */
  starting = $state(false)

  private seq: Record<string, number> = {}
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- ids only, never rendered
  private followed = new Set<number>()

  constructor(
    private readonly api: FeaturesApi,
    private readonly jobs: FeatureJobs,
  ) {}

  /** The project's list once read. */
  list(project: string): FeatureList | undefined {
    const loaded = this.lists[project]
    return loaded?.status === 'ready' ? loaded.value : undefined
  }

  /** Reads the project's list (again). */
  async load(project: string): Promise<void> {
    const seq = (this.seq[project] = (this.seq[project] ?? 0) + 1)
    if (!this.lists[project] || this.lists[project].status === 'error') this.lists[project] = { status: 'loading' }
    try {
      const value = await this.api.listFeatures(project)
      if (!isFeatureList(value)) throw new Error('OdHive answered with something that is not a feature list.')
      if (seq === this.seq[project]) this.lists[project] = { status: 'ready', value }
    } catch (error) {
      if (seq === this.seq[project]) this.lists[project] = { status: 'error', failure: failureOf(error) }
    }
  }

  /** Reads the list unless it was read already (Ctrl+K). */
  ensure(project: string): void {
    if (this.lists[project] === undefined) void this.load(project)
  }

  /** The project's running feature job, if any. */
  active(project: string): Job | undefined {
    return runningFeatureJob(this.jobs.jobs, project)
  }

  /** Job `id` as the jobs store has it now. */
  job(id: number): Job | undefined {
    return this.jobs.jobs.find((job) => job.id === id)
  }

  preview(project: string, to: string | null): Promise<SwitchPreview> {
    return this.api.previewFeatureSwitch(project, to)
  }

  switch(project: string, request: SwitchFeature): Promise<Job | Failure> {
    return this.start(project, () => this.api.switchFeature(project, request))
  }

  create(project: string, request: CreateFeature): Promise<Job | Failure> {
    return this.start(project, () => this.api.createFeature(project, request))
  }

  finish(project: string, feature: string, request: FinishFeature): Promise<Job | Failure> {
    return this.start(project, () => this.api.finishFeature(project, feature, request))
  }

  /**
   * Waits for job `id` of the project to end and reads the list again
   * (once per job); resolves with the job as it ended, or null when it
   * was lost.
   */
  async follow(project: string, id: number): Promise<Job | null> {
    let job: Job | null = null
    try {
      job = await this.jobs.finished(id)
    } catch {
      // The job is gone (service restarted): read what is there.
    }
    if (!this.followed.has(id)) {
      this.followed.add(id)
      await this.load(project)
    }
    return job
  }

  private async start(project: string, request: () => Promise<Job>): Promise<Job | Failure> {
    if (this.starting) return failureOf(new Error('A request is already on its way.'))
    this.starting = true
    try {
      const job = await request()
      this.jobs.upsert(job)
      void this.follow(project, job.id)
      return job
    } catch (error) {
      return failureOf(error)
    } finally {
      this.starting = false
    }
  }
}

/** Whether `value` has the shape of a feature list (the views read it without checks). */
export function isFeatureList(value: unknown): value is FeatureList {
  if (typeof value !== 'object' || value === null) return false
  const list = value as Partial<FeatureList>
  return (
    Array.isArray(list.features) &&
    typeof list.repos === 'object' &&
    list.repos !== null &&
    Array.isArray(list.repos.repos) &&
    Array.isArray(list.repos.problems)
  )
}

/** Whether a start answered with a job (else it is the failure). */
export function isJob(value: Job | Failure): value is Job {
  return typeof value === 'object' && value !== null && 'id' in value && 'kind' in value && 'state' in value
}

/** Which switch dialog is open: the project and the feature (null: the base branch). */
export interface SwitchTarget {
  project: string
  to: string | null
}

export class FeatureDialogs {
  target = $state<SwitchTarget | null>(null)

  showSwitch(project: string, to: string | null): void {
    this.target = { project, to }
  }

  hide(): void {
    this.target = null
  }
}
