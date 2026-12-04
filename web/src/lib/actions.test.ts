import { describe, expect, it } from 'vitest'
import { instanceView, live, project, routedFetch } from '../test-fixtures'
import { InstanceActions } from './actions.svelte'
import { ApiClient } from './api/client'
import type { FixRunner } from './errors/fixes.svelte'
import { ProjectsStore } from './projects.svelte'
import { ToastStore } from './toasts.svelte'

const SHOP = project('shop', [instanceView('main')])
const BASE = '/projects/shop/instances/main'

function setup(routes: Parameters<typeof routedFetch>[0]) {
  // The same object, so a test can change a route later.
  routes['GET /projects'] ??= [200, [SHOP]]
  const { fetcher, calls } = routedFetch(routes)
  const api = new ApiClient(fetcher)
  const projects = new ProjectsStore(api)
  const toasts = new ToastStore()
  return { actions: new InstanceActions(api, projects, toasts), projects, toasts, calls }
}

function liveOf(projects: ProjectsStore) {
  return projects.find('shop')?.instances[0]?.live
}

describe('InstanceActions', () => {
  it('records what start returns and is busy meanwhile', async () => {
    const started = live('shop', 'main', { state: 'starting', pid: 4 })
    const { actions, projects, calls } = setup({ [`POST ${BASE}/start`]: [200, started] })
    await projects.load()
    const running = actions.run('start', 'shop', 'main')
    expect(actions.busy('shop', 'main')).toBe('start')
    // A second click while busy sends nothing.
    await actions.run('start', 'shop', 'main')
    await running
    expect(actions.busy('shop', 'main')).toBeUndefined()
    expect(liveOf(projects)).toEqual(started)
    expect(calls.filter((c) => c.method === 'POST')).toHaveLength(1)
  })

  it('restarts through the restart route', async () => {
    const info = live('shop', 'main', { state: 'starting', pid: 5 })
    const { actions, projects } = setup({ [`POST ${BASE}/restart`]: [200, info] })
    await projects.load()
    await actions.run('restart', 'shop', 'main')
    expect(liveOf(projects)?.status).toEqual({ state: 'starting', pid: 5 })
  })

  it('updates modules through the update route and says whether it worked', async () => {
    const info = live('shop', 'main', { state: 'starting', pid: 6 })
    const { actions, projects, calls, toasts } = setup({ [`POST ${BASE}/update`]: [200, info] })
    await projects.load()
    expect(await actions.run('update', 'shop', 'main', ['sale', 'my_module'])).toBe(true)
    expect(calls.at(-1)).toMatchObject({ method: 'POST', path: `${BASE}/update`, body: { modules: ['sale', 'my_module'] } })
    expect(liveOf(projects)?.status).toEqual({ state: 'starting', pid: 6 })

    const failing = setup({ [`POST ${BASE}/update`]: [400, { error: 'unknown_modules', message: 'no module named x' }] })
    expect(await failing.actions.run('update', 'shop', 'main', ['x'])).toBe(false)
    expect(failing.toasts.items[0]).toMatchObject({ title: 'Could not update the modules of shop/main', body: 'no module named x' })
    expect(toasts.items).toHaveLength(0)
  })

  it('holds a start on a live database for the production check, then starts anyway', async () => {
    const live409 = [409, { error: 'production_database', message: 'shop_main is not neutralized and still live: x' }] as const
    const started = live('shop', 'main', { state: 'starting', pid: 7 })
    const routes: Parameters<typeof routedFetch>[0] = {
      [`POST ${BASE}/start`]: [live409[0], live409[1]],
      [`GET ${BASE}/production-check`]: [
        200,
        { database: 'shop_main', exists: true, neutralized: false, mail_servers: [], crons: 0, payment_providers: [], base_url: 'https://erp.client.example', warn: true },
      ],
    }
    const { actions, projects, toasts, calls } = setup(routes)
    await projects.load()
    expect(await actions.run('start', 'shop', 'main')).toBe(false)
    expect(toasts.items).toHaveLength(0)
    expect(actions.productionWarning).toMatchObject({ project: 'shop', instance: 'main', action: 'start', check: { base_url: 'https://erp.client.example' } })

    // Cancel: nothing more is sent.
    const sent = calls.length
    actions.cancelProductionWarning()
    expect(actions.productionWarning).toBeNull()
    expect(await actions.startAnyway()).toBe(false)
    expect(calls).toHaveLength(sent)

    // Start anyway: the same start with `anyway=true`.
    await actions.run('start', 'shop', 'main')
    routes[`POST ${BASE}/start?anyway=true`] = [200, started]
    expect(await actions.startAnyway()).toBe(true)
    expect(actions.productionWarning).toBeNull()
    expect(calls.at(-1)).toMatchObject({ method: 'POST', path: `${BASE}/start?anyway=true` })
    expect(liveOf(projects)).toEqual(started)
  })

  it('makes the database safe and leaves the start to the job', async () => {
    const check = { database: 'shop_main', exists: true, neutralized: false, mail_servers: [], crons: 0, payment_providers: [], base_url: 'https://erp.client.example', warn: true }
    const routes: Parameters<typeof routedFetch>[0] = {
      [`POST ${BASE}/start`]: [409, { error: 'production_database', message: 'live' }],
      [`GET ${BASE}/production-check`]: [200, check],
      ['POST /projects/shop/databases/shop_main/make-safe']: [202, { id: 9, kind: 'make_database_safe', project: 'shop', database: 'shop_main', state: 'running', started_at: 1, finished_at: null, steps: [], output: [], output_dropped: 0, result: null, error: null }],
    }
    const { actions, toasts, calls } = setup(routes)
    await actions.run('start', 'shop', 'main')
    expect(await actions.makeSafeNow()).toBe(true)
    expect(actions.productionWarning).toBeNull()
    expect(calls.at(-1)).toMatchObject({
      method: 'POST',
      path: '/projects/shop/databases/shop_main/make-safe',
      body: { start_instance: 'main' },
    })
    expect(calls.some((c) => c.path.includes('anyway'))).toBe(false)
    expect(toasts.items[0]).toMatchObject({ kind: 'info', title: 'Making shop_main safe' })
    // Nothing held: nothing sent.
    const sent = calls.length
    expect(await actions.makeSafeNow()).toBe(false)
    expect(calls).toHaveLength(sent)

    // A refused job is an error toast; the check unread offers nothing.
    routes['POST /projects/shop/databases/shop_main/make-safe'] = [409, { error: 'database_in_use', message: 'in use' }]
    await actions.run('start', 'shop', 'main')
    expect(await actions.makeSafeNow()).toBe(false)
    expect(toasts.items.at(-1)).toMatchObject({ kind: 'error', title: 'Could not make shop_main safe' })
    routes[`GET ${BASE}/production-check`] = [503, { error: 'postgres_unavailable', message: 'down' }]
    await actions.run('start', 'shop', 'main')
    const before = calls.length
    expect(await actions.makeSafeNow()).toBe(false)
    expect(calls).toHaveLength(before)
  })

  it('holds a restart too and keeps the warning when the check cannot be read', async () => {
    const { actions, toasts } = setup({
      [`POST ${BASE}/restart`]: [409, { error: 'production_database', message: 'live: smtp.client.example' }],
      [`GET ${BASE}/production-check`]: [503, { error: 'postgres_unavailable', message: 'down' }],
    })
    expect(await actions.run('restart', 'shop', 'main')).toBe(false)
    expect(actions.productionWarning).toMatchObject({ action: 'restart', check: null, message: 'live: smtp.client.example' })
    expect(toasts.items).toHaveLength(0)
  })

  it('turns failures into one error toast and reloads after a conflict', async () => {
    const { actions, toasts, calls } = setup({
      [`POST ${BASE}/start`]: [409, { error: 'running_elsewhere', message: 'shop/main runs in another OdHive' }],
    })
    await actions.run('start', 'shop', 'main')
    await actions.run('start', 'shop', 'main')
    expect(toasts.items).toHaveLength(1)
    expect(toasts.items[0]).toMatchObject({
      kind: 'error',
      title: 'Could not start shop/main',
      body: 'shop/main runs in another OdHive',
    })
    expect(calls.filter((c) => c.path === '/projects')).toHaveLength(2)
  })

  it('explains a known problem and offers its fix', async () => {
    const { fetcher } = routedFetch({
      'GET /projects': [200, [SHOP]],
      [`POST ${BASE}/start`]: [409, { error: 'no_venv', message: 'shop has no Python environment' }],
    })
    const api = new ApiClient(fetcher)
    const toasts = new ToastStore()
    const fixes = { toastActions: () => [{ label: 'Set up Python', run: () => {} }] } as unknown as FixRunner
    await new InstanceActions(api, new ProjectsStore(api), toasts, fixes).run('start', 'shop', 'main')
    expect(toasts.items[0]).toMatchObject({
      title: 'Could not start shop/main',
      body: "This project's Python isn't set up yet.",
      details: 'shop has no Python environment',
    })
    expect(toasts.items[0]?.actions?.map((a) => a.label)).toEqual(['Set up Python'])
  })

  it('warns when a stop had to kill, and reloads after stopping an external instance', async () => {
    const { actions, toasts, calls } = setup({ [`POST ${BASE}/stop`]: [200, { was_running: true, killed: true, status: null }] })
    await actions.run('stop', 'shop', 'main')
    expect(toasts.items[0]).toMatchObject({ kind: 'warning', title: 'shop/main was killed' })
    expect(calls.some((c) => c.path === '/projects')).toBe(true)
  })

  it('clears the previous failure when an action succeeds', async () => {
    const routes: Parameters<typeof routedFetch>[0] = { [`POST ${BASE}/stop`]: [500, { error: 'internal', message: 'x' }] }
    const { actions, toasts } = setup(routes)
    await actions.run('stop', 'shop', 'main')
    expect(toasts.items).toHaveLength(1)
    routes[`POST ${BASE}/stop`] = [200, { was_running: true, killed: false, status: { state: 'stopped', exit: { port_in_use: false, tail: '' } } }]
    await actions.run('stop', 'shop', 'main')
    expect(toasts.items).toHaveLength(0)
  })
})
