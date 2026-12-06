import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { routedFetch } from '../test-fixtures'
import type { Job, ManagerEvent } from './api'
import { ApiClient } from './api/client'
import { MAX_BODY, Notifier, hintText, jobName, jobToast } from './notices'
import { ToastStore } from './toasts.svelte'

type Body = ManagerEvent extends infer E ? (E extends ManagerEvent ? Omit<E, 'project' | 'instance'> : never) : never

function setup(routes: Parameters<typeof routedFetch>[0] = {}) {
  const { fetcher, calls } = routedFetch(routes)
  const toasts = new ToastStore()
  const navigate = vi.fn<(href: string) => void>()
  const notifier = new Notifier(toasts, new ApiClient(fetcher), navigate)
  const send = (...events: Body[]): void =>
    notifier.handle({
      type: 'events',
      events: events.map((e) => ({ project: 'shop', instance: 'main', ...e }) as ManagerEvent),
    })
  return { toasts, send, calls, navigate }
}

const exit = { code: 1, port_in_use: false, tail: 'Traceback…\nKeyError: x' }

describe('Notifier', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('reports a crash and clears it when the instance runs again', () => {
    const { toasts, send } = setup()
    send({ event: 'status', status: { state: 'crashed', exit } })
    expect(toasts.items).toMatchObject([
      { kind: 'error', title: 'shop/main crashed', body: 'Exit code 1. KeyError: x', timeout: null },
    ])
    send({ event: 'status', status: { state: 'starting', pid: 2 } })
    expect(toasts.items).toHaveLength(1)
    send({ event: 'status', status: { state: 'running', pid: 2 } })
    expect(toasts.items).toHaveLength(0)
  })

  it('reports a failed start and a kill by signal', () => {
    const { toasts, send } = setup()
    send({ event: 'status', status: { state: 'failed_to_start', error: 'odoo-bin not found' } })
    expect(toasts.items[0]).toMatchObject({ title: 'shop/main failed to start', body: 'odoo-bin not found' })
    send({ event: 'status', status: { state: 'crashed', exit: { signal: 9, port_in_use: false, tail: '' } } })
    expect(toasts.items).toMatchObject([{ body: 'Killed by signal 9.' }])
  })

  it('stays quiet for routine events', () => {
    const { toasts, send } = setup()
    send(
      { event: 'spawned', pid: 1, http_port: 8069, gevent_port: 8072, changes: [] },
      { event: 'status', status: { state: 'running', pid: 1 } },
      { event: 'output', line: 'x', stream: 'stderr' },
      { event: 'reload', action: { kind: 'restart' }, file_count: 1, files: ['a.py'] },
      { event: 'reload_watching', roots: ['/a'], modules: 3 },
      { event: 'attached', pid: 1, http_port: 8069, gevent_port: 8072 },
      { event: 'dependency_missing', module: 'requests', package: 'requests', trust: { source: 'table' }, action: { kind: 'install' } },
    )
    expect(toasts.items).toHaveLength(0)
  })

  it('tells about a switched port', () => {
    const { toasts, send } = setup()
    send({
      event: 'spawned',
      pid: 1,
      http_port: 8070,
      gevent_port: 8072,
      changes: [{ kind: 'http', requested: 8069, assigned: 8070, reason: { reason: 'in_use' } }],
    })
    expect(toasts.items).toMatchObject([{ kind: 'info', title: 'shop/main: port 8069 busy', body: 'Using HTTP port 8070 instead.' }])
  })

  it('follows an automatic fix in one toast', () => {
    const { toasts, send } = setup()
    send({ event: 'dependency_installing', module: 'yaml', package: 'PyYAML', requirements: ['PyYAML'], attempt: 1, max: 3 })
    expect(toasts.items).toMatchObject([{ kind: 'info', title: 'shop/main: installing PyYAML' }])
    send({ event: 'dependency_installed', package: 'PyYAML' })
    expect(toasts.items).toMatchObject([{ kind: 'success', title: 'shop/main: installed PyYAML' }])
    send({
      event: 'dependency_failed',
      package: 'PyYAML',
      error: 'uv failed',
      hint: { library: 'compiler', command: 'sudo apt install build-essential', commands: [], manager: 'apt' },
    })
    expect(toasts.items).toMatchObject([
      {
        kind: 'error',
        body: 'It needs a system library first (compiler). Install it, then start again:\nsudo apt install build-essential',
      },
    ])
  })

  it('links log-derived problems to their Troubleshooting entry', async () => {
    const { toasts, send, navigate } = setup()
    send({ event: 'system_library_missing', hint: { library: 'libpq', command: 'sudo apt install libpq-dev', commands: [] } })
    send({ event: 'dependency_missing', module: 'x', package: 'x', action: { kind: 'report' } })
    const [syslib, report] = toasts.items
    expect(syslib?.actions?.map((a) => a.label)).toEqual(['How to fix'])
    await syslib?.actions?.[0]?.run()
    expect(navigate).toHaveBeenLastCalledWith('/help/troubleshooting#system_library_missing')
    await report?.actions?.[0]?.run()
    expect(navigate).toHaveBeenLastCalledWith('/help/troubleshooting#python_package_missing')
    // Same Odoo server and topic: replaces the report.
    send({ event: 'dependency_failed', package: 'zz', error: 'not on PyPI' })
    const failed = toasts.items.at(-1)
    expect(failed?.body).toBe('not on PyPI')
    await failed?.actions?.[0]?.run()
    expect(navigate).toHaveBeenLastCalledWith('/help/troubleshooting#python_package_missing')
  })

  it('has no help button without a way to navigate', () => {
    const toasts = new ToastStore()
    new Notifier(toasts, new ApiClient(routedFetch({}).fetcher)).handle({
      type: 'events',
      events: [{ project: 'shop', instance: 'main', event: 'system_library_missing', hint: { library: 'ffi', commands: [] } }],
    })
    expect(toasts.items[0]?.actions).toEqual([])
  })

  it('asks before installing an untrusted package and confirms over the API', async () => {
    const { toasts, send, calls } = setup({
      'POST /projects/shop/instances/main/fix/confirm': [200, { module: 'zz', package: 'zz', requirements: ['zz'] }],
    })
    send({ event: 'dependency_missing', module: 'zz', package: 'zz', action: { kind: 'confirm' } })
    const [ask] = toasts.items
    expect(ask).toMatchObject({ kind: 'warning', title: 'shop/main: install zz (module “zz”)?', timeout: null })
    expect(ask?.actions?.map((a) => a.label)).toEqual(['Install', 'Not now'])
    await ask?.actions?.[0]?.run()
    expect(calls).toMatchObject([{ method: 'POST', path: '/projects/shop/instances/main/fix/confirm', headers: { 'X-OdHive': '1' } }])
    expect(toasts.items).toHaveLength(0)
  })

  it('offers to install a new module: Install restarts with it, Not now drops it', async () => {
    const { toasts, send, calls } = setup({
      'POST /projects/shop/instances/main/install': [200, {}],
    })
    send({ event: 'module_added', module: 'my_mod' }, { event: 'module_added', module: 'other' })
    const [ask, other] = toasts.items
    expect(ask).toMatchObject({ kind: 'info', title: 'shop/main: new module “my_mod”', timeout: null })
    expect(ask?.body).toContain('Odoo restarts')
    expect(ask?.actions?.map((a) => a.label)).toEqual(['Install', 'Not now'])
    // Nothing runs before a click.
    expect(calls).toHaveLength(0)
    await ask?.actions?.[0]?.run()
    expect(calls).toMatchObject([
      { method: 'POST', path: '/projects/shop/instances/main/install', body: { modules: ['my_mod'] } },
    ])
    expect(toasts.items.map((t) => t.title)).toEqual(['shop/main: new module “other”'])
    await other?.actions?.[1]?.run()
    expect(toasts.items).toHaveLength(0)
    expect(calls).toHaveLength(1)
  })

  it('shows a refused module install', async () => {
    const { toasts, send } = setup({
      'POST /projects/shop/instances/main/install': [409, { error: 'running_elsewhere', message: 'runs in another service' }],
    })
    send({ event: 'module_added', module: 'my_mod' })
    await toasts.items[0]?.actions?.[0]?.run()
    expect(toasts.items).toMatchObject([
      { kind: 'error', title: 'shop/main: installing “my_mod” failed', body: 'runs in another service' },
    ])
  })

  it('declines, and shows a failed answer', async () => {
    const { toasts, send, calls } = setup({
      'POST /projects/shop/instances/main/fix/decline': [409, { error: 'no_pending_fix', message: 'nothing awaits confirmation' }],
    })
    send({ event: 'dependency_missing', module: 'zz', package: 'zz', action: { kind: 'confirm' } })
    await toasts.items[0]?.actions?.[1]?.run()
    expect(calls.map((c) => c.path)).toEqual(['/projects/shop/instances/main/fix/decline'])
    expect(toasts.items).toMatchObject([{ kind: 'error', body: 'nothing awaits confirmation' }])
  })

  it('explains why the fix gives up, and reports with auto-fix off', () => {
    const { toasts, send } = setup()
    send({ event: 'dependency_missing', module: 'x', package: 'x', action: { kind: 'report' } })
    expect(toasts.items.at(-1)?.body).toContain('Installing missing packages is off')
    const reasons = [
      [{ reason: 'limit', max: 3 }, 'Already installed 3'],
      [{ reason: 'still_missing', package: 'PyYAML' }, 'still missing'],
      [{ reason: 'refused', refusal: 'part_of_odoo' }, 'part of Odoo'],
      [{ reason: 'refused', refusal: 'invalid_name' }, 'not a valid package name'],
    ] as const
    for (const [reason, text] of reasons) {
      send({ event: 'dependency_missing', module: 'x', action: { kind: 'give_up', reason } })
      expect(toasts.items.at(-1)).toMatchObject({ kind: 'error', title: 'shop/main: missing Python module “x”' })
      expect(toasts.items.at(-1)?.body).toContain(text)
    }
  })

  it('warns when the database sends past the mail catcher', () => {
    const { toasts, send } = setup()
    send({
      event: 'mail_servers_active',
      database: 'shop_main',
      servers: [
        { name: 'Gmail', host: 'smtp.gmail.com' },
        { name: 'Local', host: null },
      ],
    })
    const toast = toasts.items.at(-1)
    expect([toast?.kind, toast?.title]).toEqual(['warning', 'shop/main: mail goes past the mail catcher'])
    expect(toast?.body).toContain('“shop_main”')
    expect(toast?.body).toContain('Gmail (smtp.gmail.com), Local.')
    expect(toast?.timeout).toBeNull()
  })

  it('reports system libraries, Smart Reload, new modules, log files and port retries', () => {
    const { toasts, send } = setup()
    send(
      {
        event: 'system_library_missing',
        hint: { library: 'wkhtmltopdf', commands: [{ manager: 'apt', command: 'apt install wkhtmltopdf' }], note: 'Or download it.' },
      },
      { event: 'reload_failed', error: 'inotify limit' },
      { event: 'module_added', module: 'my_mod' },
      { event: 'log_file', error: 'disk full' },
      { event: 'port_retry', http_port: 8069, gevent_port: 8072, exit },
    )
    expect(toasts.items.map((t) => [t.kind, t.title])).toEqual([
      ['warning', 'shop/main: a system library is missing (wkhtmltopdf)'],
      ['warning', 'shop/main: Smart Reload stopped'],
      ['info', 'shop/main: new module “my_mod”'],
      ['warning', 'shop/main: log file not written'],
      ['warning', 'shop/main: ports taken during start'],
    ])
    expect(toasts.items[0]?.body).toBe('Odoo needs it. Install it, then start again:\napt: apt install wkhtmltopdf\nOr download it.')
    expect(toasts.items[0]?.timeout).toBeNull()
  })

  it('clips long texts', () => {
    const { toasts, send } = setup()
    send({ event: 'reload_failed', error: 'x'.repeat(MAX_BODY * 2) })
    expect(toasts.items[0]?.body).toHaveLength(MAX_BODY)
    expect(hintText({ library: 'ffi', commands: [] })).toBe('')
  })

  it('reports finished jobs', () => {
    const base = { id: 4, started_at: 0, steps: [], output: [], output_dropped: 0 }
    const clone = { ...base, kind: 'clone', version: '19.0' } as const
    expect(jobToast({ ...clone, state: 'running' } as Job)).toBeNull()
    expect(jobToast({ ...clone, state: 'succeeded' } as Job)).toMatchObject({ kind: 'success', title: 'Clone of Odoo 19.0 finished' })
    expect(
      jobToast({ ...base, kind: 'setup', project: 'shop', state: 'failed', error: { error: 'x', message: 'no Python' } } as Job),
    ).toMatchObject({ kind: 'error', title: 'Setup of shop failed', body: 'no Python' })
    expect(jobToast({ ...clone, state: 'cancelled' } as Job)?.kind).toBe('info')

    const { toasts } = setup()
    const notifier = new Notifier(toasts, new ApiClient(routedFetch({}).fetcher))
    notifier.handle({ type: 'job_events', events: [{ event: 'started', job: { ...clone, state: 'running' } as Job }] })
    notifier.handle({ type: 'job_events', events: [{ event: 'finished', job: { ...clone, state: 'succeeded' } as Job }] })
    expect(toasts.items.map((t) => t.title)).toEqual(['Clone of Odoo 19.0 finished'])
  })

  it('names database jobs by what they do, not as a setup', () => {
    const job = (kind: string, extra: object = {}) =>
      ({ id: 1, kind, project: 'shop', database: 'shop_main', state: 'succeeded', started_at: 1, steps: [], output: [], output_dropped: 0, ...extra }) as Job
    expect(jobName(job('create_database'))).toBe('Creation of database shop_main')
    expect(jobName(job('restore_database'))).toBe('Restore of database shop_main')
    expect(jobName(job('delete_database'))).toBe('Deletion of database shop_main')
    expect(jobName(job('duplicate_database', { database: 'shop_copy', source: 'shop_main' }))).toBe('Copy of shop_main to shop_copy')
    expect(jobName(job('backup_database'))).toBe('Backup of shop_main')
    expect(jobName(job('snapshot_database'))).toBe('Snapshot of shop_main')
    expect(jobName(job('restore_snapshot', { snapshot: 'shop_main__snap_20261126090500' }))).toBe('Snapshot restore of shop_main')
    expect(jobName(job('make_database_safe'))).toBe('Making database shop_main safe')
    expect(jobName(job('create_container', { name: 'pg17' }))).toBe('Creation of PostgreSQL container pg17')
    expect(jobName(job('test_run'))).toBe('Test run of shop')
    expect(jobName(job('switch_feature'))).toBe('Feature switch of shop')
    expect(jobName(job('create_feature', { feature: 'invoice-qr', source: null }))).toBe('Creation of feature invoice-qr')
    expect(jobName(job('finish_feature', { feature: 'invoice-qr', database: null }))).toBe('Finish of feature invoice-qr')
    expect(jobName(job('import_preset', { project: 'teamshop' }))).toBe('Import of project teamshop')
    expect(jobToast(job('backup_database'))?.title).toBe('Backup of shop_main finished')
  })
})
