// End-to-end on a real Odoo with PostgreSQL in an OdHive container (M16):
// the `odhive` service turns the feature on, creates a container on a real
// Docker or Podman engine and runs a project of one series against it,
// through the HTTP API only. No PostgreSQL on this machine is needed.
// Environment: see harness.ts, plus
//
//   ODHIVE_REAL_ENGINE         `podman` or `docker` (required, else skipped)
//   ODHIVE_REAL_ENGINE_SOCKET  the engine's API socket; unset = the usual places
//
// Run with `pnpm e2e:real container.spec.ts`.
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooRpc, type Project, requireRealOdoo, series, startService, until } from './harness'

type Containers = components['schemas']['Containers']
type ContainerView = components['schemas']['ContainerView']
type DatabaseList = components['schemas']['DatabaseList']
type PostgresLog = components['schemas']['PostgresLog']
type RemovedContainer = components['schemas']['RemovedContainer']

const engine = process.env.ODHIVE_REAL_ENGINE ?? ''
const socket = process.env.ODHIVE_REAL_ENGINE_SOCKET || undefined
const PROJECT = 'boxed'
const CONTAINER = 'e2e'
// Newer than the client tools a runner or distribution usually ships, so
// backups and restores run their tools inside the container.
const MAJOR = 18
const DB = 'boxed_main'
const RESTORED = 'boxed_restored'

requireRealOdoo()
test.skip(!['podman', 'docker'].includes(engine), 'set ODHIVE_REAL_ENGINE to podman or docker')

/**
 * Names the engine (and its socket) in `config.toml` under `[containers]`,
 * which the API's switch has just written: `PUT /containers/settings` only
 * turns the feature on and keeps these as the user set them.
 */
function chooseEngine(home: string): void {
  const file = join(home, '.config/odhive/config.toml')
  const text = readFileSync(file, 'utf8')
  const section = ['[containers]', 'enabled = true', `engine = ${JSON.stringify(engine)}`]
  if (socket) section.push(`socket = ${JSON.stringify(socket)}`)
  const changed = text.replace(/^\[containers\]\n(?:[^[\n].*\n)*/m, `${section.join('\n')}\n`)
  if (changed === text && !text.includes(section.join('\n'))) throw new Error(`no [containers] section in ${file}:\n${text}`)
  writeFileSync(file, changed)
}

test(`a real Odoo project on an OdHive PostgreSQL container (${engine})`, async () => {
  test.setTimeout(90 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job, running } = service

  try {
    await test.step('off by default: no engine is contacted', async () => {
      // A HOME kept from an earlier run has it on already: switch it off first.
      const config = join(service.home, '.config/odhive/config.toml')
      if (existsSync(config) && readFileSync(config, 'utf8').includes('[containers]')) {
        await api('PUT', '/containers/settings', { enabled: false })
      }
      const off = await api<Containers>('GET', '/containers')
      expect(off).toMatchObject({ enabled: false, containers: [] })
      expect(off.engine ?? null).toBeNull()
      await expect(api('POST', '/containers', { name: CONTAINER })).rejects.toThrow(/409.*containers_off/)
    })

    const source = await test.step('register the Community source', async () => {
      const entry = await service.source()
      expect(entry.odoo_version).toBe(series)
      return entry
    })

    await test.step(`turn it on: ${engine} is found`, async () => {
      await api('PUT', '/containers/settings', { enabled: true })
      chooseEngine(service.home)
      const on = await api<Containers>('GET', '/containers')
      expect(on.problem ?? null, JSON.stringify(on.problem)).toBeNull()
      expect(on.engine?.kind).toBe(engine)
      expect(on.versions.map((v) => v.major)).toContain(MAJOR)
    })

    const container = await test.step(`create the container (PostgreSQL ${MAJOR}, first pull)`, async () => {
      const done = await job(await api<Job>('POST', '/containers', { name: CONTAINER, major: MAJOR }), 15 * MINUTE)
      if (done.result?.kind !== 'create_container') throw new Error('create job without a container')
      const made = done.result.container
      expect(made).toMatchObject({ name: CONTAINER, major: MAJOR, loopback_only: true, running: false })
      expect(made.port).toBeGreaterThan(0)
      return made
    })

    const project = await test.step('create the project on the container', async () => {
      const created = await api<Project>('POST', '/projects', {
        name: PROJECT,
        community: source.id,
        python,
        postgres_container: CONTAINER,
      })
      expect(created.postgres_container).toBe(CONTAINER)
      return created
    })

    await test.step('set up the venv and install requirements', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, { python }), 30 * MINUTE)
    })

    await test.step('create the database: the container is started and waited for', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: DB, password: 'admin' }), 20 * MINUTE)
      const now = (await api<Containers>('GET', '/containers')).containers.find((c) => c.name === CONTAINER)
      expect(now).toMatchObject({ running: true, loopback_only: true, port: container.port, projects: [PROJECT] })
    })

    const run = await test.step('start: /web/login answers 200, Odoo reads the container', async () => {
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      const started = await running(PROJECT)
      const login = await until('/web/login', 5 * MINUTE, async () => {
        const res = await fetch(`http://127.0.0.1:${started.port}/web/login`, { redirect: 'manual' })
        return res.status === 200 ? res : undefined
      })
      expect(await login.text()).toContain('name="login"')
      const conf = readFileSync(join(project.path, 'odoo.conf'), 'utf8')
      expect(conf).toMatch(/^db_host = 127\.0\.0\.1$/m)
      expect(conf).toMatch(new RegExp(`^db_port = ${container.port}$`, 'm'))
      const base = (await odooRpc(started.port, DB)('ir.module.module', 'search_read', [[['name', '=', 'base']]], {
        fields: ['state'],
      })) as { state: string }[]
      expect(base[0]?.state).toBe('installed')
      return started
    })

    await test.step('in use: the container cannot be stopped under a running instance', async () => {
      await expect(api('POST', `/containers/${CONTAINER}/stop`)).rejects.toThrow(/409.*container_in_use/)
    })

    await test.step('the PostgreSQL log comes from the container', async () => {
      const log = await until('container log entries', 2 * MINUTE, async () => {
        const page = await api<PostgresLog>('GET', `/projects/${PROJECT}/postgres/log`)
        return page.records.length > 0 ? page : undefined
      })
      expect(log).toMatchObject({ source: 'container', container: CONTAINER, status: 'ok' })
    })

    await test.step('back up (dump format), then restore it as a new database', async () => {
      const done = await job(await api<Job>('POST', `/projects/${PROJECT}/databases/${DB}/backup`, { format: 'dump' }), 15 * MINUTE)
      if (done.result?.kind !== 'backup_database') throw new Error('backup job without a file')
      const dump = await api<Blob>('GET', `/projects/${PROJECT}/backups/${encodeURIComponent(done.result.backup.file)}`)
      expect(dump.size).toBeGreaterThan(0)
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases/restore?name=${RESTORED}`, dump), 15 * MINUTE)
      const restored = (await api<DatabaseList>('GET', `/projects/${PROJECT}/databases`)).databases.find((d) => d.name === RESTORED)
      expect(restored, `${RESTORED} listed`).toMatchObject({ odoo: true, odoo_series: series })
    })

    await test.step('stop: no process left behind', async () => {
      await service.stop(project, [run.pid])
    })

    await test.step('remove the container with its data: the name must be typed', async () => {
      await expect(api('DELETE', `/containers/${CONTAINER}`, { keep_data: false })).rejects.toThrow(/400.*not_confirmed/)
      await api('POST', `/containers/${CONTAINER}/stop`)
      const removed = await api<RemovedContainer>('DELETE', `/containers/${CONTAINER}`, { keep_data: false, confirm: CONTAINER })
      expect(removed.data_kept).toBe(false)
      const left: ContainerView[] = (await api<Containers>('GET', '/containers')).containers
      expect(left.map((c) => c.name)).not.toContain(CONTAINER)
    })
  } finally {
    // A failed run leaves nothing on the engine either (CI checks for leftovers).
    await api('POST', `/projects/${PROJECT}/instances/main/stop`).catch(() => undefined)
    await until('the instance to stop', 2 * MINUTE, async () => {
      const state = (await service.instance(PROJECT).catch(() => undefined))?.status.state
      return state === undefined || state === 'stopped' ? true : undefined
    }).catch(() => undefined)
    await api('DELETE', `/containers/${CONTAINER}`, { keep_data: false, confirm: CONTAINER }).catch(() => undefined)
    await service.close()
  }
})
