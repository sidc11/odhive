import { describe, expect, it } from 'vitest'
import { containersState, pgContainer, routedFetch } from '../../test-fixtures'
import type { Job } from '../api'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { containerNameProblem, containerSummary, ContainersStore } from './containers.svelte'

function createJob(extra: Partial<Job> = {}): Job {
  return { id: 7, kind: 'create_container', name: 'fresh', state: 'running', started_at: 1, steps: [], output: [], output_dropped: 0, ...extra } as Job
}

function setup(routes: Parameters<typeof routedFetch>[0] = {}) {
  const { fetcher, calls } = routedFetch(routes)
  const jobs = new JobsStore()
  return { store: new ContainersStore(new ApiClient(fetcher), jobs), jobs, calls }
}

describe('containerNameProblem', () => {
  it('follows the project name rule', () => {
    expect(containerNameProblem('pg17')).toBeNull()
    expect(containerNameProblem('')).toMatch(/Enter/)
    for (const bad of ['PG', '-x', 'a b', '../x']) expect(containerNameProblem(bad)).not.toBeNull()
    expect(containerNameProblem('pg17', ['pg17'])).toMatch(/exists/)
  })

  it('summarises version and port', () => {
    expect(containerSummary(pgContainer())).toBe('PostgreSQL 17 · port 15432')
    expect(containerSummary(pgContainer({ major: null, port: null }))).toBe('PostgreSQL')
  })
})

describe('ContainersStore', () => {
  it('loads the state; off lists nothing', async () => {
    const { store } = setup({ 'GET /containers': [200, containersState()] })
    await store.load()
    expect(store.enabled).toBe(false)
    expect(store.list).toEqual([])
  })

  it('turns the feature on and keeps the answer', async () => {
    const { store, calls } = setup({ 'PUT /containers/settings': [200, containersState(true, [pgContainer()])] })
    expect(await store.setEnabled(true)).toBe(true)
    expect(calls[0]?.body).toEqual({ enabled: true })
    expect(store.enabled).toBe(true)
    expect(store.list.map((c) => c.name)).toEqual(['pg17'])
  })

  it('creates through a job and reloads', async () => {
    const fresh = pgContainer({ name: 'fresh', state: 'created' })
    const { store, jobs, calls } = setup({
      'POST /containers': [202, createJob()],
      'GET /containers': [200, containersState(true, [fresh])],
    })
    const done = store.create('fresh', 16)
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(store.creating).toBe(7)
    jobs.upsert(createJob({ state: 'succeeded', result: { kind: 'create_container', container: fresh } }))
    expect(await done).toEqual(fresh)
    expect(store.creating).toBeNull()
    expect(calls[0]?.body).toEqual({ name: 'fresh', major: 16 })
    expect(store.list.map((c) => c.name)).toEqual(['fresh'])
  })

  it('keeps the failure of a create job', async () => {
    const { store, jobs } = setup({ 'POST /containers': [202, createJob()] })
    const done = store.create('fresh', null)
    await new Promise((resolve) => setTimeout(resolve, 0))
    jobs.upsert(createJob({ state: 'failed', error: { error: 'engine_error', message: 'pull failed' } }))
    expect(await done).toBeNull()
    expect(store.failure).toEqual({ error: 'engine_error', message: 'pull failed' })
  })

  it('starts, stops and removes with the typed name', async () => {
    const { store, calls } = setup({
      'PUT /containers/settings': [200, containersState(true, [pgContainer()])],
      'POST /containers/pg17/start': [200, pgContainer({ state: 'running', running: true })],
      'POST /containers/pg17/stop': [409, { error: 'container_in_use', message: 'stop shop/main first' }],
      'DELETE /containers/pg17': [200, { name: 'pg17', data_kept: false }],
    })
    await store.setEnabled(true)
    expect(await store.start('pg17')).toBe(true)
    expect(store.list[0]?.running).toBe(true)
    expect(await store.stop('pg17')).toBe(false)
    expect(store.failure).toMatchObject({ code: 'container_in_use' })
    expect(store.list[0]?.running).toBe(true)
    expect(await store.remove('pg17', false, 'pg17')).toBe(true)
    expect(calls.at(-1)?.body).toEqual({ keep_data: false, confirm: 'pg17' })
    expect(store.list).toEqual([])
  })
})
