// Turns WebSocket events into toasts: crashes, port switches, auto-fix
// progress (with Install / Not now for packages that need a yes), Smart
// Reload problems, new modules (Install / Not now → restart with `-i`) and
// finished jobs. Problems read from the log (a missing system library or
// Python package) say what to do and link their Troubleshooting entry.
// Routine events (running, reloads, output) stay quiet.
import type { ExitInfo, Hint, Job, ManagerEvent, ServerMessage } from './api'
import { ApiRequestError, type ApiClient } from './api/client'
import { helpHref, type Problem } from './errors/friendly'
import type { ToastAction, ToastInput, ToastStore } from './toasts.svelte'

/** Longest body text shown in a toast. */
export const MAX_BODY = 400

function clip(text: string): string {
  const trimmed = text.trim()
  return trimmed.length > MAX_BODY ? `${trimmed.slice(0, MAX_BODY - 1)}…` : trimmed
}

function exitText(exit: ExitInfo): string {
  const how =
    exit.signal !== null && exit.signal !== undefined
      ? `Killed by signal ${exit.signal}.`
      : `Exit code ${exit.code ?? 'unknown'}.`
  const last = exit.tail.trim().split('\n').at(-1)
  return clip(last ? `${how} ${last}` : how)
}

export function hintText(hint: Hint): string {
  const commands = hint.command ? [hint.command] : hint.commands.map((c) => `${c.manager}: ${c.command}`)
  return clip([...commands, hint.note ?? ''].filter((line) => line !== '').join('\n'))
}

export function jobName(job: Job): string {
  switch (job.kind) {
    case 'clone':
      return `Clone of Odoo ${job.version}`
    case 'setup':
      return `Setup of ${job.project}`
    case 'create_database':
      return `Creation of database ${job.database}`
    case 'restore_database':
      return `Restore of database ${job.database}`
    case 'delete_database':
      return `Deletion of database ${job.database}`
    case 'duplicate_database':
      return `Copy of ${job.source} to ${job.database}`
    case 'backup_database':
      return `Backup of ${job.database}`
    case 'snapshot_database':
      return `Snapshot of ${job.database}`
    case 'restore_snapshot':
      return `Snapshot restore of ${job.database}`
    case 'make_database_safe':
      return `Making database ${job.database} safe`
    case 'create_container':
      return `Creation of PostgreSQL container ${job.name}`
    case 'test_run':
      return `Test run of ${job.project}`
    case 'switch_feature':
      return `Feature switch of ${job.project}`
    case 'create_feature':
      return `Creation of feature ${job.feature}`
    case 'finish_feature':
      return `Finish of feature ${job.feature}`
    case 'import_preset':
      return `Import of project ${job.project}`
  }
}

export function jobToast(job: Job): ToastInput | null {
  const key = `job:${job.id}`
  switch (job.state) {
    case 'succeeded':
      return { kind: 'success', key, title: `${jobName(job)} finished` }
    case 'failed':
      return { kind: 'error', key, title: `${jobName(job)} failed`, body: clip(job.error?.message ?? '') || undefined }
    case 'cancelled':
      return { kind: 'info', key, title: `${jobName(job)} cancelled` }
    case 'running':
      return null
  }
}

export class Notifier {
  private readonly toasts: ToastStore
  private readonly api: ApiClient
  private readonly navigate: ((href: string) => void) | null

  constructor(toasts: ToastStore, api: ApiClient, navigate: ((href: string) => void) | null = null) {
    this.toasts = toasts
    this.api = api
    this.navigate = navigate
  }

  /** A "How to fix" button opening the Troubleshooting entry of `problem`. */
  private help(problem: Problem): ToastAction[] {
    const navigate = this.navigate
    return navigate ? [{ label: 'How to fix', run: () => navigate(helpHref(problem)) }] : []
  }

  handle(message: ServerMessage): void {
    if (message.type === 'events') {
      for (const event of message.events) this.event(event)
    } else if (message.type === 'job_events') {
      for (const event of message.events) {
        if (event.event !== 'finished') continue
        const toast = jobToast(event.job)
        if (toast) this.toasts.push(toast)
      }
    }
  }

  private event(event: ManagerEvent): void {
    const name = `${event.project}/${event.instance}`
    // One toast per topic and instance; a newer one replaces it.
    const stateKey = `${name}:state`
    const fixKey = `${name}:fix`
    const push = (toast: ToastInput): void => {
      this.toasts.push(toast)
    }

    switch (event.event) {
      case 'status':
        switch (event.status.state) {
          case 'crashed':
            push({ kind: 'error', key: stateKey, title: `${name} crashed`, body: exitText(event.status.exit) })
            break
          case 'failed_to_start':
            push({ kind: 'error', key: stateKey, title: `${name} failed to start`, body: clip(event.status.error) })
            break
          case 'running':
          case 'stopped':
            // Back up (or stopped on purpose): an old crash toast is moot.
            this.toasts.dismissKey(stateKey)
            break
          default:
            break
        }
        break
      case 'spawned':
        for (const change of event.changes) {
          push({
            kind: 'info',
            key: `${name}:port:${change.kind}`,
            title: `${name}: port ${change.requested} busy`,
            body: `Using ${change.kind === 'http' ? 'HTTP' : 'gevent'} port ${change.assigned} instead.`,
          })
        }
        break
      case 'port_retry':
        push({
          kind: 'warning',
          key: stateKey,
          title: `${name}: ports taken during start`,
          body: `Ports ${event.http_port}/${event.gevent_port} were grabbed by another program; retrying on new ports.`,
        })
        break
      case 'dependency_missing':
        this.missing(event, name, fixKey)
        break
      case 'dependency_installing':
        push({
          kind: 'info',
          key: fixKey,
          title: `${name}: installing ${event.package}`,
          body: `For missing module “${event.module}” (attempt ${event.attempt} of ${event.max}).`,
        })
        break
      case 'dependency_installed':
        push({ kind: 'success', key: fixKey, title: `${name}: installed ${event.package}`, body: 'Restarting.' })
        break
      case 'dependency_failed':
        push({
          kind: 'error',
          key: fixKey,
          title: `${name}: installing ${event.package} failed`,
          body: event.hint
            ? clip(`It needs a system library first (${event.hint.library}). Install it, then start again:\n${hintText(event.hint)}`)
            : clip(event.error),
          actions: this.help(event.hint ? 'system_library_missing' : 'python_package_missing'),
        })
        break
      case 'system_library_missing':
        push({
          kind: 'warning',
          key: `${name}:syslib:${event.hint.library}`,
          title: `${name}: a system library is missing (${event.hint.library})`,
          body: clip(`Odoo needs it. Install it, then start again:\n${hintText(event.hint)}`),
          timeout: null,
          actions: this.help('system_library_missing'),
        })
        break
      case 'reload_failed':
        push({ kind: 'warning', key: `${name}:reload`, title: `${name}: Smart Reload stopped`, body: clip(event.error) })
        break
      case 'module_added': {
        const key = `${name}:module:${event.module}`
        push({
          kind: 'info',
          key,
          title: `${name}: new module “${event.module}”`,
          body: 'Install it now? Odoo restarts and installs it into the database.',
          timeout: null,
          actions: [
            { label: 'Install', run: () => this.install(event.project, event.instance, event.module, key) },
            { label: 'Not now', run: () => this.toasts.dismissKey(key) },
          ],
        })
        break
      }
      case 'log_file':
        push({ kind: 'warning', key: `${name}:log`, title: `${name}: log file not written`, body: clip(event.error) })
        break
      case 'mail_servers_active': {
        const servers = event.servers.map((server) => (server.host ? `${server.name} (${server.host})` : server.name))
        push({
          kind: 'warning',
          key: `${name}:mail-servers`,
          title: `${name}: mail goes past the mail catcher`,
          body: clip(
            `Database “${event.database}” has outgoing mail servers of its own switched on: ${servers.join(', ')}. ` +
              'Odoo sends through them instead of the catcher. Switch them off in Odoo under Settings → Technical → Outgoing Mail Servers.',
          ),
          timeout: null,
        })
        break
      }
      default:
        break
    }
  }

  private missing(event: Extract<ManagerEvent, { event: 'dependency_missing' }>, name: string, key: string): void {
    const what = event.package ? `${event.package} (module “${event.module}”)` : `module “${event.module}”`
    switch (event.action.kind) {
      case 'install':
        // `dependency_installing` follows at once.
        break
      case 'confirm':
        this.toasts.push({
          kind: 'warning',
          key,
          title: `${name}: install ${what}?`,
          body: 'It is not in Odoo’s requirements or a module manifest. Install it into the project’s Python?',
          actions: [
            { label: 'Install', run: () => this.fix(event.project, event.instance, key, true) },
            { label: 'Not now', run: () => this.fix(event.project, event.instance, key, false) },
          ],
        })
        break
      case 'report':
        this.toasts.push({
          kind: 'warning',
          key,
          title: `${name}: missing Python ${what}`,
          body:
            'Installing missing packages is off for this Odoo server. Install it into the project’s Python, or change “When a Python package is missing” in its Settings.',
          actions: this.help('python_package_missing'),
        })
        break
      case 'give_up': {
        const reason = event.action.reason
        const why =
          reason.reason === 'limit'
            ? `Already installed ${reason.max} packages for this start.`
            : reason.reason === 'still_missing'
              ? `${reason.package} was installed but the module is still missing.`
              : reason.refusal === 'part_of_odoo'
                ? 'The module is part of Odoo itself; check the project’s module folders.'
                : 'The name is not a valid package name.'
        this.toasts.push({
          kind: 'error',
          key,
          title: `${name}: missing Python ${what}`,
          body: why,
          actions: this.help('python_package_missing'),
        })
        break
      }
    }
  }

  private async install(project: string, instance: string, module: string, key: string): Promise<void> {
    this.toasts.dismissKey(key)
    try {
      await this.api.installModules(project, instance, { modules: [module] })
    } catch (error) {
      this.toasts.push({
        kind: 'error',
        key,
        title: `${project}/${instance}: installing “${module}” failed`,
        body: error instanceof ApiRequestError ? error.message : undefined,
      })
    }
  }

  private async fix(project: string, instance: string, key: string, install: boolean): Promise<void> {
    this.toasts.dismissKey(key)
    try {
      if (install) await this.api.confirmFix(project, instance)
      else await this.api.declineFix(project, instance)
    } catch (error) {
      this.toasts.push({
        kind: 'error',
        key,
        title: `${project}/${instance}: ${install ? 'install' : 'decline'} failed`,
        body: error instanceof ApiRequestError ? error.message : undefined,
      })
    }
  }
}
