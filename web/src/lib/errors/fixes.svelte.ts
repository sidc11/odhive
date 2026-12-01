// Runs the fix a friendly error offers: go to a page, or set up a
// project's Python and say how it went.
import type { ApiClient } from '../api/client'
import type { JobsStore } from '../jobs.svelte'
import type { ToastAction, ToastStore } from '../toasts.svelte'
import { explain, summary, type Failure, type Fix, type Friendly } from './friendly'

export type FixApi = Pick<ApiClient, 'setupProject'>

export class FixRunner {
  /** Projects whose Python is being set up from a fix. */
  settingUp = $state<Record<string, true>>({})
  private readonly api: FixApi
  private readonly jobs: JobsStore
  private readonly toasts: ToastStore
  private readonly navigate: (href: string) => void
  private readonly openPort: (project: string, instance: string) => void

  constructor(
    api: FixApi,
    jobs: JobsStore,
    toasts: ToastStore,
    navigate: (href: string) => void,
    /** Opens an Odoo server's settings at its port. */
    openPort: (project: string, instance: string) => void = () => {},
  ) {
    this.api = api
    this.jobs = jobs
    this.toasts = toasts
    this.navigate = navigate
    this.openPort = openPort
  }

  /** Runs `fix`; `rename` is the caller's (it knows the form). */
  async run(fix: Fix, rename?: () => void): Promise<void> {
    switch (fix.kind) {
      case 'link':
        this.navigate(fix.href)
        break
      case 'rename':
        rename?.()
        break
      case 'port':
        this.openPort(fix.project, fix.instance)
        break
      case 'setup':
        await this.setup(fix.project, fix.recreate)
        break
    }
  }

  /** The fix as a toast button (none for `rename`: a toast has no form). */
  toastActions(friendly: Friendly): ToastAction[] {
    const fix = friendly.fix
    if (!fix || fix.kind === 'rename') return []
    return [{ label: fix.label, run: () => this.run(fix) }]
  }

  /** Pushes `failure` as an error toast: plain words, fix button, raw message folded. */
  toastError(title: string, failure: Failure, options: { key?: string; project?: string; instance?: string } = {}): void {
    const friendly = explain(failure, { project: options.project, instance: options.instance })
    this.toasts.push({
      kind: 'error',
      key: options.key,
      title,
      body: summary(friendly),
      details: friendly.details ?? undefined,
      actions: this.toastActions(friendly),
    })
  }

  private async setup(project: string, recreate: boolean): Promise<void> {
    if (this.settingUp[project]) return
    this.settingUp = { ...this.settingUp, [project]: true }
    const key = `setup:${project}`
    try {
      const job = await this.api.setupProject(project, { recreate })
      this.jobs.upsert(job)
      this.toasts.push({
        kind: 'info',
        key,
        title: `Setting up Python for ${project}…`,
        body: 'Installing the packages Odoo needs. This can take a few minutes.',
        timeout: null,
      })
      const done = await this.jobs.finished(job.id)
      if (done.state === 'succeeded') {
        this.toasts.push({ kind: 'success', key, title: `Python for ${project} is set up`, body: 'Start the Odoo server again.' })
      } else if (done.state === 'cancelled') {
        this.toasts.push({ kind: 'info', key, title: `Setting up Python for ${project} was cancelled` })
      } else {
        this.toastError(`Couldn't set up Python for ${project}`, done.error ?? 'The setup failed.', { key, project })
      }
    } catch (error) {
      this.toastError(`Couldn't set up Python for ${project}`, error instanceof Error ? error : String(error), {
        key,
        project,
      })
    } finally {
      this.settingUp = Object.fromEntries(Object.entries(this.settingUp).filter(([name]) => name !== project))
    }
  }
}
