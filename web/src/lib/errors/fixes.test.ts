import { describe, expect, it, vi } from 'vitest'
import type { Job } from '../api'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { ToastStore } from '../toasts.svelte'
import { routedFetch } from '../../test-fixtures'
import { FixRunner } from './fixes.svelte'
import { explain } from './friendly'

function setupJob(extra: Partial<Job> = {}): Job {
  return { id: 7, kind: 'setup', project: 'shop', state: 'running', started_at: 1, steps: [], output: [], output_dropped: 0, ...extra } as Job
}

function runner(routes: Parameters<typeof routedFetch>[0]) {
  const { fetcher, calls } = routedFetch(routes)
  const jobs = new JobsStore()
  const toasts = new ToastStore()
  const navigate = vi.fn()
  const openPort = vi.fn()
  return { fixes: new FixRunner(new ApiClient(fetcher), jobs, toasts, navigate, openPort), jobs, toasts, navigate, openPort, calls }
}

describe('FixRunner', () => {
  it('follows links and leaves renaming to the form', async () => {
    const { fixes, navigate } = runner({})
    await fixes.run({ kind: 'link', label: 'Check this machine', href: '/environment' })
    expect(navigate).toHaveBeenCalledWith('/environment')
    const rename = vi.fn()
    await fixes.run({ kind: 'rename', label: 'Choose another name' }, rename)
    expect(rename).toHaveBeenCalledOnce()
  })

  it('opens the Odoo server settings at its port, also from a toast', async () => {
    const { fixes, openPort, toasts } = runner({})
    await fixes.run({ kind: 'port', label: 'Use another port', project: 'shop', instance: 'test' })
    expect(openPort).toHaveBeenCalledWith('shop', 'test')
    fixes.toastError(
      'Could not start shop / test',
      { error: 'ports_unavailable', message: 'no free port in range 8070..=8070' },
      { project: 'shop', instance: 'test' },
    )
    const action = toasts.items.at(-1)?.actions?.[0]
    expect(action?.label).toBe('Use another port')
    await action?.run()
    expect(openPort).toHaveBeenCalledTimes(2)
  })

  it('sets up Python and says when it is done', async () => {
    const { fixes, jobs, toasts, calls } = runner({ 'POST /projects/shop/setup': [202, setupJob()] })
    const running = fixes.run({ kind: 'setup', label: 'Set up Python again', project: 'shop', recreate: true })
    await vi.waitFor(() => expect(toasts.items[0]?.title).toBe('Setting up Python for shop…'))
    expect(fixes.settingUp.shop).toBe(true)
    expect(calls.at(-1)).toMatchObject({ method: 'POST', body: { recreate: true } })
    jobs.upsert(setupJob({ state: 'succeeded' }))
    await running
    expect(toasts.items).toHaveLength(1)
    expect(toasts.items[0]).toMatchObject({ kind: 'success', title: 'Python for shop is set up' })
    expect(fixes.settingUp.shop).toBeUndefined()
  })

  it('explains a failed setup', async () => {
    const { fixes, jobs, toasts } = runner({ 'POST /projects/shop/setup': [202, setupJob()] })
    const running = fixes.run({ kind: 'setup', label: 'Set up Python', project: 'shop', recreate: false })
    await vi.waitFor(() => expect(toasts.items).toHaveLength(1))
    const message = 'pip failed\nhint: the LDAP library; install with: sudo apt install libldap2-dev'
    jobs.upsert(setupJob({ state: 'failed', error: { error: 'requirements_failed', message } }))
    await running
    expect(toasts.items[0]).toMatchObject({
      kind: 'error',
      title: "Couldn't set up Python for shop",
      body: 'A system library is missing: the LDAP library.\nInstall it, then try again:\nsudo apt install libldap2-dev',
      details: message,
    })
    expect(toasts.items[0]?.actions?.map((a) => a.label)).toEqual(['Check this machine'])
  })

  it('a refused setup becomes an error toast', async () => {
    const { fixes, toasts } = runner({ 'POST /projects/shop/setup': [409, { error: 'busy', message: 'a setup runs' }] })
    await fixes.run({ kind: 'setup', label: 'Set up Python', project: 'shop', recreate: false })
    expect(toasts.items[0]).toMatchObject({ kind: 'error', body: 'a setup runs' })
    expect(toasts.items[0]?.details).toBeUndefined()
  })

  it('toast buttons: links and setup, never rename', () => {
    const { fixes } = runner({})
    expect(fixes.toastActions(explain({ error: 'no_venv', message: 'x' }, { project: 'shop' })).map((a) => a.label)).toEqual([
      'Set up Python',
    ])
    expect(fixes.toastActions(explain({ error: 'database_exists', message: 'x' }))).toEqual([])
  })
})
