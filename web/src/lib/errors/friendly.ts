// Known problems in plain words. Every refusal or failure the UI shows goes
// through `explain`: a sentence a person would say, what to do about it (a
// fix button, or exact steps), and the raw message for "Details".
import { ApiRequestError, UNREACHABLE } from '../api/client'

/** Something the UI can do to fix the problem. */
export type Fix =
  /** Go to a page (e.g. This machine). */
  | { kind: 'link'; label: string; href: string }
  /** Set up (or rebuild) the project's Python. */
  | { kind: 'setup'; label: string; project: string; recreate: boolean }
  /** Pick another name in the form that was refused. */
  | { kind: 'rename'; label: string }
  /** Open the Odoo server's settings at its port. */
  | { kind: 'port'; label: string; project: string; instance: string }

/** A problem explained. */
export interface Friendly {
  /** Which known problem this is; `null` = not recognised. */
  problem: Problem | null
  /** What went wrong, as a sentence. */
  sentence: string
  /** What to do, in order; commands stay exact (shown in monospace). */
  steps: Step[]
  fix: Fix | null
  /** The raw message, shown behind "Details"; `null` when it adds nothing. */
  details: string | null
}

export interface Step {
  text: string
  /** A command to copy (OdHive never runs it). */
  command?: string
}

export type Problem =
  | 'unreachable'
  | 'postgres_down'
  | 'postgres_tools_missing'
  | 'port_taken'
  | 'python_missing'
  | 'python_broken'
  | 'python_package_missing'
  | 'system_library_missing'
  | 'name_taken'
  | 'database_in_use'
  | 'database_busy'
  | 'source_missing'
  | 'git_missing'
  | 'engine_unavailable'

/** What the refused request was about, for fixes that need it. */
export interface Context {
  project?: string
  /** The Odoo server it was about (with `project`). */
  instance?: string
}

/** Something that failed: an API refusal, a job's `{error, message}`, or any error. */
export type Failure = ApiRequestError | { error: string; message: string } | Error | string

export const MACHINE_HREF = '/environment'
/** The Troubleshooting help page; `#<problem>` lands on that problem's entry. */
export const TROUBLESHOOTING_HREF = '/help/troubleshooting'

/** Where the help for `problem` is. */
export function helpHref(problem: Problem): string {
  return `${TROUBLESHOOTING_HREF}#${problem}`
}

/** Whatever was thrown, as something `explain` reads (API refusals keep their code). */
export function failureOf(error: unknown): Failure {
  return error instanceof Error ? error : String(error)
}
const checkMachine: Fix = { kind: 'link', label: 'Check this machine', href: MACHINE_HREF }

function parts(failure: Failure): { code: string | null; message: string } {
  if (failure instanceof ApiRequestError) return { code: failure.code, message: failure.message }
  if (failure instanceof Error) return { code: null, message: failure.message }
  if (typeof failure === 'string') return { code: null, message: failure }
  return { code: failure.error, message: failure.message }
}

/** `hint: <library>; install with: <command>` from a failed package install. */
const HINT = /^hint: (.+?)(?:; install with: (.+))?$/m
/** Python's own words for a missing package. */
const NO_MODULE = /No module named '([\w.]+)'/
/** `no free port in range 8069..=8169`. */
const PORT_RANGE = /port in range (\d+)\.\.=(\d+)/

/** A refusal that needs no Troubleshooting entry: a sentence, steps and maybe a fix. */
function plain(sentence: string, message: string, steps: Step[] = [], fix: Fix | null = null): Friendly {
  return { problem: null, sentence, steps, fix, details: message.trim() === '' ? null : message }
}

function known(problem: Problem, sentence: string, message: string, steps: Step[] = [], fix: Fix | null = null): Friendly {
  return { problem, sentence, steps, fix, details: message.trim() === '' ? null : message }
}

/** Explains `failure` in plain words. */
export function explain(failure: Failure, context: Context = {}): Friendly {
  const { code, message } = parts(failure)
  const project = context.project
  switch (code) {
    case UNREACHABLE:
      return known('unreachable', "OdHive isn't answering. It may have stopped.", message, [
        { text: 'Start it again in a terminal, then reload this page:', command: 'odhive' },
      ])
    case 'postgres_unavailable':
      return known(
        'postgres_down',
        "PostgreSQL isn't running, or OdHive can't sign in to it.",
        message,
        [{ text: 'Start PostgreSQL, then try again. This machine shows how.' }],
        checkMachine,
      )
    case 'pg_tools_missing':
      return known(
        'postgres_tools_missing',
        "PostgreSQL's command-line tools aren't installed.",
        message,
        [{ text: 'Install the PostgreSQL client package, then try again.' }],
        checkMachine,
      )
    case 'zip_needs_local_client':
      return known(
        'postgres_tools_missing',
        "A zip backup needs PostgreSQL's tools on this machine, as new as the container's PostgreSQL.",
        message,
        [{ text: 'Choose the dump format, or install that version of the PostgreSQL client package and try again.' }],
        checkMachine,
      )
    case 'zip_needs_host_odoo':
      return known(
        'postgres_tools_missing',
        "This project's Odoo runs in a container without PostgreSQL's tools, so it can't make a zip backup.",
        message,
        [{ text: 'Choose the dump format: OdHive makes it with the PostgreSQL tools it already uses.' }],
      )
    case 'ports_unavailable': {
      const range = PORT_RANGE.exec(message)
      const single = range !== null && range[1] === range[2]
      const ports = single ? `Port ${range[1]} is` : range ? `Ports ${range[1]}–${range[2]} are` : 'All the ports OdHive tries are'
      const instance = context.instance
      const fix: Fix | null =
        project && instance ? { kind: 'port', label: 'Use another port', project, instance } : null
      return known(
        'port_taken',
        `${ports} in use, so Odoo has nowhere to listen.`,
        message,
        [
          single
            ? { text: 'Close the program using that port, or give this Odoo server another port in its Settings.' }
            : { text: 'Stop an Odoo server you don’t need, or close the program using those ports, then start again.' },
        ],
        fix,
      )
    }
    case 'port_pinned':
      return known('port_taken', 'Another Odoo server is already set to use that port.', message, [
        { text: 'Choose another port, or leave it empty so OdHive picks a free one.' },
      ])
    case 'no_venv':
      return known(
        'python_missing',
        "This project's Python isn't set up yet.",
        message,
        [],
        project ? { kind: 'setup', label: 'Set up Python', project, recreate: false } : null,
      )
    case 'broken_venv':
      return known(
        'python_broken',
        "This project's Python is broken.",
        message,
        [],
        project ? { kind: 'setup', label: 'Set up Python again', project, recreate: true } : null,
      )
    case 'database_exists':
    case 'filestore_exists':
    case 'snapshot_exists':
    case 'backup_exists':
    case 'instance_exists':
    case 'exists': {
      const what =
        code === 'snapshot_exists'
          ? 'A restore point'
          : code === 'backup_exists'
            ? 'A backup'
            : code === 'filestore_exists'
              ? 'Attachments of an old database'
              : code === 'database_exists'
                ? 'A database'
                : code === 'instance_exists'
                  ? 'An Odoo server'
                  : 'Something'
      return known(
        'name_taken',
        `${what} with that name already exists.`,
        message,
        [{ text: 'Choose another name.' }],
        { kind: 'rename', label: 'Choose another name' },
      )
    }
    case 'database_in_use':
      return known('database_in_use', 'An Odoo server is using this database right now.', message, [
        { text: 'Stop the Odoo servers that use it, then try again.' },
      ])
    case 'database_job_running':
      return known('database_busy', 'OdHive is still working on this database.', message, [
        { text: 'Wait until the backup, copy, restore or restore point is done (see the Databases page), then try again.' },
      ])
    case 'source_missing':
      return known('source_missing', "The Odoo source folder of this project can't be found.", message, [
        { text: 'Put the folder back where it was, or point the project at another Odoo source.' },
      ])
    case 'git_missing':
      return known('git_missing', "Git isn't installed. OdHive needs it to download Odoo.", message, [], checkMachine)
    case 'containers_off':
      return plain(
        'Containers are turned off.',
        message,
        [{ text: 'Turn them on under This machine, or run PostgreSQL and Odoo on this machine.' }],
        checkMachine,
      )
    case 'odoo_container_in_use':
      return plain('An Odoo server of this project is running.', message, [
        { text: 'Stop the project’s Odoo servers, then try again.' },
      ])
    case 'not_in_container':
      return plain('This project runs Odoo on this machine, not in a container.', message, [
        { text: 'Switch it under the project’s “Run Odoo” first.' },
      ])
    case 'setup_running':
      return plain('OdHive is still setting up this project.', message, [
        { text: 'Wait until the setup is done, then try again.' },
      ])
    case 'no_odoo_image':
      return plain('OdHive has no Odoo container for this Odoo version.', message, [
        { text: 'Run this project’s Odoo on this machine.' },
      ])
    case 'engine_unavailable':
      return known(
        'engine_unavailable',
        "OdHive can't reach Docker or Podman.",
        message,
        [{ text: 'The Docker / Podman check on This machine says what is wrong and how to fix it.' }],
        checkMachine,
      )
    case 'engine_error':
      return plain('Docker or Podman refused the request.', message)
    case 'container_in_use':
      return plain('Odoo servers are using this PostgreSQL container.', message, [
        { text: 'Stop the Odoo servers of the projects that use it, then try again.' },
      ])
    case 'unknown_container':
      return plain("This PostgreSQL container doesn't exist (any more).", message, [
        { text: 'Create it again under This machine, or choose another one.' },
      ])
    case 'not_ours':
      return plain('That container was not made by OdHive, so OdHive leaves it alone.', message)
    default:
      break
  }
  // No code (a job's output, a crash): recognise the message itself.
  const hint = HINT.exec(message)
  if (hint?.[1]) {
    return known(
      'system_library_missing',
      `A system library is missing: ${hint[1]}.`,
      message,
      hint[2]
        ? [{ text: 'Install it, then try again:', command: hint[2] }]
        : [{ text: 'Install it with your system’s package manager, then try again.' }],
      checkMachine,
    )
  }
  const module = NO_MODULE.exec(message)
  if (module?.[1]) {
    return known('python_package_missing', `The Python package for “${module[1]}” is missing.`, message, [
      {
        text: 'Install it into the project’s Python, or set “When a Python package is missing” in the Odoo server’s Settings.',
      },
    ])
  }
  if (/^PostgreSQL: /.test(message) || /could not connect to server|Connection refused.*5432/.test(message)) {
    return explain({ error: 'postgres_unavailable', message }, context)
  }
  return { problem: null, sentence: message, steps: [], fix: null, details: null }
}

/** The sentence and steps as plain text (toast bodies, copy). */
export function summary(friendly: Friendly): string {
  const steps = friendly.steps.map((step) => (step.command ? `${step.text}\n${step.command}` : step.text))
  return [friendly.sentence, ...steps].join('\n')
}
