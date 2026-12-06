// "New project from preset…": read a preset (pasted or picked), review it on
// this machine, and import it only after the developer confirms that review.
//
// The preset is untrusted text from someone else. The browser never parses
// it: the service checks it twice (review, then import). What is confirmed is
// a snapshot — the exact text and name that were reviewed, with the review's
// fingerprint — so editing the text or the name after the review drops the
// review, and the service refuses an import whose preset changed.
import type { ImportReview, Job } from '../api'
import type { ApiClient } from '../api/client'
import { failureOf, type Failure } from '../errors/friendly'
import type { JobsStore } from '../jobs.svelte'
import type { ProjectsStore } from '../projects.svelte'

/** Largest preset the service accepts (64 KiB); a bigger file is not sent. */
export const MAX_PRESET_BYTES = 64 * 1024

/** What was reviewed: the confirm sends exactly this. */
export interface Reviewed {
  content: string
  /** `null` = the preset's own name. */
  projectName: string | null
  review: ImportReview
}

export type PresetPhase =
  | { name: 'editing' }
  | { name: 'reviewing' }
  | ({ name: 'reviewed' } & Reviewed)
  | ({ name: 'starting' } & Reviewed)
  | ({ name: 'importing'; job: number } & Reviewed)
  | ({ name: 'done'; job: number } & Reviewed)
  | ({ name: 'failed'; job: number | null; failure: Failure } & Reviewed)

type Api = Pick<ApiClient, 'reviewPreset' | 'importPreset' | 'cancelJob'>

/** Size of `text` in UTF-8 bytes, as the service counts it. */
export function byteLength(text: string): number {
  return new TextEncoder().encode(text).length
}

export class PresetImport {
  phase = $state<PresetPhase>({ name: 'editing' })
  /** The preset's text; untrusted. */
  #content = $state('')
  /** Project name; empty = the preset's own. */
  #name = $state('')
  /** Set up Python and install Odoo's packages at the end. */
  setup = $state(true)
  /** Why the text could not be read or reviewed. */
  problem = $state<Failure | null>(null)
  /** Name of the file the text came from, if any. */
  fileName = $state<string | null>(null)

  private readonly api: Api
  private readonly jobs: JobsStore
  private readonly projects: Pick<ProjectsStore, 'load'>

  constructor(api: Api, jobs: JobsStore, projects: Pick<ProjectsStore, 'load'>) {
    this.api = api
    this.jobs = jobs
    this.projects = projects
  }

  get content(): string {
    return this.#content
  }

  /** New text: any review of the old text no longer counts. */
  set content(text: string) {
    if (text === this.#content) return
    this.#content = text
    this.#stale()
  }

  get name(): string {
    return this.#name
  }

  /** New name: the review was for the old one. */
  set name(name: string) {
    if (name === this.#name) return
    this.#name = name
    this.#stale()
  }

  #stale(): void {
    if (this.phase.name === 'reviewed' || this.phase.name === 'failed') {
      this.phase = { name: 'editing' }
    }
  }

  /** Whether the text and name can be changed now. */
  get editable(): boolean {
    return this.phase.name === 'editing' || this.phase.name === 'reviewed' || this.phase.name === 'failed'
  }

  /** The text is too large to send. */
  get tooLarge(): boolean {
    return byteLength(this.#content) > MAX_PRESET_BYTES
  }

  /** Why Review can't run yet, or `null`. */
  get reviewProblem(): string | null {
    if (this.#content.trim() === '') return 'Paste a preset or choose its file first.'
    if (this.tooLarge) return 'This file is larger than a preset can be (64 KiB).'
    return null
  }

  /** The job of the running or finished import, as the jobs store has it. */
  get job(): Job | undefined {
    const phase = this.phase
    return 'job' in phase && phase.job !== null ? this.jobs.get(phase.job) : undefined
  }

  /** Reads a picked file; a too large one is refused before it is read. */
  async readFile(file: File): Promise<void> {
    if (!this.editable) return
    this.problem = null
    if (file.size > MAX_PRESET_BYTES) {
      this.fileName = null
      this.problem = `${file.name} is larger than a preset can be (64 KiB).`
      return
    }
    try {
      const text = await file.text()
      this.content = text
      this.fileName = file.name
    } catch {
      this.problem = `Couldn't read ${file.name}.`
    }
  }

  /** Starts from text found elsewhere (a repository preset); `source` names where. */
  useText(text: string, source: string): void {
    if (!this.editable) return
    this.problem = null
    this.content = text
    this.fileName = source
  }

  /** Asks the service what importing would do. Runs nothing. */
  async review(): Promise<void> {
    if (!this.editable || this.reviewProblem !== null) return
    const content = this.#content
    const name = this.#name.trim() === '' ? null : this.#name.trim()
    this.problem = null
    this.phase = { name: 'reviewing' }
    try {
      const review = await this.api.reviewPreset({ content, name })
      // Edited while the review was on its way: that review is for old text.
      if (content !== this.#content || (name ?? '') !== this.#name.trim()) {
        this.phase = { name: 'editing' }
        return
      }
      this.phase = { name: 'reviewed', content, projectName: name, review }
    } catch (error) {
      this.phase = { name: 'editing' }
      this.problem = failureOf(error)
    }
  }

  /** Back from the review (or an import that failed) to the text. */
  back(): void {
    if (this.phase.name === 'reviewed' || this.phase.name === 'failed') this.phase = { name: 'editing' }
  }

  /** The developer confirmed the review: import exactly what was reviewed. */
  async confirm(): Promise<void> {
    const phase = this.phase
    if (phase.name !== 'reviewed' || phase.review.blockers.length > 0) return
    await this.#start({ content: phase.content, projectName: phase.projectName, review: phase.review })
  }

  async #start(reviewed: Reviewed): Promise<void> {
    this.phase = { name: 'starting', ...reviewed }
    let job: Job
    try {
      job = await this.api.importPreset({
        content: reviewed.content,
        name: reviewed.projectName,
        fingerprint: reviewed.review.fingerprint,
        setup: this.setup,
      })
    } catch (error) {
      this.phase = { name: 'failed', job: null, failure: failureOf(error), ...reviewed }
      return
    }
    this.jobs.upsert(job)
    this.phase = { name: 'importing', job: job.id, ...reviewed }
    try {
      const done = await this.jobs.finished(job.id)
      if (done.state === 'succeeded') {
        this.phase = { name: 'done', job: job.id, ...reviewed }
      } else {
        const why = done.state === 'cancelled' ? 'The import was cancelled.' : 'The import failed.'
        const failure = done.state === 'failed' && done.error ? done.error : why
        this.phase = { name: 'failed', job: job.id, failure, ...reviewed }
      }
    } catch (error) {
      this.phase = { name: 'failed', job: job.id, failure: failureOf(error), ...reviewed }
    }
    // A failed setup still leaves the project registered.
    void this.projects.load()
  }

  async cancel(): Promise<void> {
    if (this.phase.name !== 'importing') return
    try {
      await this.api.cancelJob(this.phase.job)
    } catch {
      // The job may have just ended; its end arrives as an event.
    }
  }

  /** The project the import made, once it exists. */
  get project(): string | null {
    const job = this.job
    if (job?.result?.kind === 'import_preset') return job.result.imported.project
    for (const step of job?.steps ?? []) {
      if (step.job === 'import_preset' && step.step === 'project_created') return step.name
    }
    return null
  }
}
