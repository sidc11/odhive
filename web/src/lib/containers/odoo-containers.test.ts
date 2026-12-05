import { describe, expect, it } from 'vitest'
import { odooContainersState, odooProject, routedFetch } from '../../test-fixtures'
import type { Job } from '../api'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { hasSomething, odooContainerRole, odooProjectSummary, OdooContainersStore } from './odoo-containers.svelte'

function setupJob(extra: Partial<Job> = {}): Job {
  return {
    id: 9,
    kind: 'setup',
    name: 'shop',
    state: 'running',
    started_at: 1,
    steps: [],
    output: [],
    output_dropped: 0,
    ...extra,
  } as Job
}

function setup(routes: Parameters<typeof routedFetch>[0] = {}) {
  const { fetcher, calls } = routedFetch(routes)
  const jobs = new JobsStore()
  return {
    store: new OdooContainersStore(new ApiClient(fetcher), jobs),
    jobs,
    calls,
  }
}

const tick = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0))

describe('odoo container helpers', () => {
  it('names the role, summarises and says whether anything is there', () => {
    const p = odooProject()
    const [main] = p.containers
    if (!main) throw new Error('no container')
    expect(odooContainerRole(main)).toBe('main')
    expect(odooContainerRole({ ...main, instance: null })).toBe('tool')
    expect(odooProjectSummary(p)).toBe('Odoo 19 · Python 3.12')
    expect(odooProjectSummary(odooProject({ odoo_major: null, python: null }))).toBe('Odoo')
    expect(hasSomething(p)).toBe(true)
    expect(hasSomething(odooProject({ containers: [], venv: null }))).toBe(false)
    expect(hasSomething(odooProject({ containers: [] }))).toBe(true)
  })
})

describe('OdooContainersStore', () => {
  it('loads; off lists nothing', async () => {
    const { store, calls } = setup({
      'GET /odoo-containers': [200, odooContainersState()],
    })
    await store.load()
    expect(store.enabled).toBe(false)
    expect(store.list).toEqual([])
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(['GET /odoo-containers'])
  })

  it('removes, then reads the list again', async () => {
    const { store, calls } = setup({
      'GET /odoo-containers': [200, odooContainersState(true, [])],
      'DELETE /odoo-containers/shop': [
        200,
        {
          project: 'shop',
          containers: ['odhive-odoo-shop-main'],
          venv_removed: true,
        },
      ],
    })
    expect(await store.remove('shop')).toBe(true)
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(['DELETE /odoo-containers/shop', 'GET /odoo-containers'])
    expect(store.busy).toBeNull()
    expect(store.list).toEqual([])
  })

  it('keeps a refused remove for that project', async () => {
    const { store } = setup({
      'DELETE /odoo-containers/shop': [409, { error: 'odoo_container_in_use', message: 'stop shop/main first' }],
    })
    expect(await store.remove('shop')).toBe(false)
    expect(store.failure?.project).toBe('shop')
    expect(store.failure?.failure).toMatchObject({
      code: 'odoo_container_in_use',
    })
  })

  it('rebuilds through a setup job and reads the list again', async () => {
    const { store, jobs, calls } = setup({
      'POST /odoo-containers/shop/rebuild': [202, setupJob()],
      'GET /odoo-containers': [200, odooContainersState(true, [odooProject()])],
    })
    const done = store.rebuild('shop')
    await tick()
    expect(store.busy).toBe('shop')
    jobs.upsert(setupJob({ state: 'succeeded' }))
    expect(await done).toBe(true)
    expect(store.busy).toBeNull()
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(['POST /odoo-containers/shop/rebuild', 'GET /odoo-containers'])
    expect(store.list.map((p) => p.project)).toEqual(['shop'])
  })

  it('keeps the failure of a rebuild job', async () => {
    const { store, jobs } = setup({
      'POST /odoo-containers/shop/rebuild': [202, setupJob()],
      'GET /odoo-containers': [200, odooContainersState(true, [])],
    })
    const done = store.rebuild('shop')
    await tick()
    jobs.upsert(
      setupJob({
        state: 'failed',
        error: { error: 'engine_error', message: 'build failed' },
      }),
    )
    expect(await done).toBe(false)
    expect(store.failure).toEqual({
      project: 'shop',
      failure: { error: 'engine_error', message: 'build failed' },
    })
  })

  it('a refused rebuild starts no job', async () => {
    const { store, calls } = setup({
      'POST /odoo-containers/shop/rebuild': [409, { error: 'not_in_container', message: 'shop runs on this machine' }],
    })
    expect(await store.rebuild('shop')).toBe(false)
    expect(store.failure?.failure).toMatchObject({ code: 'not_in_container' })
    expect(calls).toHaveLength(1)
  })
})
