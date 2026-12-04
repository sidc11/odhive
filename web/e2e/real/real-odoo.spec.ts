// End-to-end on a real Odoo: the `odhive` service (real binary) drives a
// real Odoo Community tree of one series against a real PostgreSQL, through
// the HTTP API only — the path the UI takes. Environment: see harness.ts.
// Run with `pnpm e2e:real` (Linux: the leftover-process check reads `/proc`).
import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooRpc, type Project, requireRealOdoo, series, startService, until } from './harness'

type DatabaseList = components['schemas']['DatabaseList']
type Backup = components['schemas']['Backup']
type ModuleIndexList = components['schemas']['ModuleIndexList']
type ModuleSummary = components['schemas']['ModuleSummary']

const PROJECT = 'real'
const DB = 'real_main'
const RESTORED = 'real_restored'
const MODULE = 'odhive_e2e'
/** A second test addon, installed later from the module browser (`-i`). */
const EXTRA = 'odhive_e2e_extra'

requireRealOdoo()

/** The test module: one system parameter whose value Smart Reload must update. */
function writeModule(addons: string, value: string): void {
  const dir = join(addons, MODULE)
  mkdirSync(join(dir, 'data'), { recursive: true })
  writeFileSync(join(dir, '__init__.py'), '')
  writeFileSync(
    join(dir, '__manifest__.py'),
    `{'name': 'OdHive e2e', 'version': '1.0', 'depends': ['base'], 'data': ['data/marker.xml'], 'license': 'LGPL-3'}\n`,
  )
  writeMarker(addons, value)
}

function writeExtra(addons: string): void {
  const dir = join(addons, EXTRA)
  mkdirSync(dir, { recursive: true })
  writeFileSync(join(dir, '__init__.py'), '')
  writeFileSync(
    join(dir, '__manifest__.py'),
    `{'name': 'OdHive e2e extra', 'version': '1.0', 'depends': ['${MODULE}'], 'category': 'Hidden', 'license': 'LGPL-3'}\n`,
  )
}

function writeMarker(addons: string, value: string): void {
  writeFileSync(
    join(addons, MODULE, 'data/marker.xml'),
    `<?xml version="1.0" encoding="utf-8"?>
<odoo>
  <record id="marker" model="ir.config_parameter">
    <field name="key">${MODULE}.marker</field>
    <field name="value">${value}</field>
  </record>
</odoo>
`,
  )
}

test('a real Odoo project: set up, run, Smart Reload, back up and restore, stop', async () => {
  test.setTimeout(90 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job, running, mark, logEnd } = service

  /** Reads the test module's system parameter through Odoo's JSON-RPC. */
  async function marker(port: number, db: string): Promise<string> {
    const rows = await odooRpc(port, db)('ir.config_parameter', 'search_read', [[['key', '=', `${MODULE}.marker`]]], {
      fields: ['value'],
    })
    return (rows as { value: string }[])[0]?.value ?? ''
  }

  try {
    const source = await test.step('register the Community source', async () => {
      const entry = await service.source()
      expect(entry.odoo_version).toBe(series)
      return entry
    })

    const project = await test.step('create the project', async () => {
      const created = await api<Project>('POST', '/projects', { name: PROJECT, community: source.id, python })
      writeModule(join(created.path, 'addons'), 'one')
      writeExtra(join(created.path, 'addons'))
      return created
    })
    const addons = join(project.path, 'addons')

    await test.step('set up the venv and install requirements', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, { python }), 30 * MINUTE)
      expect((await api<Project>('GET', `/projects/${PROJECT}`)).has_venv).toBe(true)
    })

    await test.step('create the database with the test module', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: DB, password: 'admin', modules: [MODULE] }), 20 * MINUTE)
    })

    const first = await test.step('start: /web/login answers 200', async () => {
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      const run = await running(PROJECT)
      const login = await until('/web/login', 5 * MINUTE, async () => {
        const res = await fetch(`http://127.0.0.1:${run.port}/web/login`, { redirect: 'manual' })
        return res.status === 200 ? res : undefined
      })
      expect(await login.text()).toContain('name="login"')
      expect(await marker(run.port, DB)).toBe('one')
      return run
    })

    const second = await test.step('Smart Reload: a changed data file restarts with -u of its module', async () => {
      const from = await logEnd(PROJECT)
      writeMarker(addons, 'two')
      const update = await mark(PROJECT, from, 2 * MINUTE, (m) => (m.kind === 'reload' ? m.update : undefined))
      expect(update).toEqual([MODULE])
      const run = await running(PROJECT, first.pid)
      // The port opens before the update is done: requests wait for it.
      await until('the updated marker', 5 * MINUTE, async () => ((await marker(run.port, DB)) === 'two' ? true : undefined))
      return run
    })

    /** One module of the index, with its state in the project's database. */
    async function indexed(name: string): Promise<ModuleSummary | undefined> {
      const list = await api<ModuleIndexList>('GET', `/projects/${PROJECT}/module-index?q=${encodeURIComponent(name)}`)
      return list.modules.find((m) => m.technical_name === name)
    }

    const third = await test.step('module index: Community and test addons with their states, -i from the browser', async () => {
      const all = await api<ModuleIndexList>('GET', `/projects/${PROJECT}/module-index`)
      // A Community tree has hundreds of modules; the database is read.
      expect(all.total).toBeGreaterThan(300)
      const db = all.databases.find((d) => d.name === DB)
      expect(db?.series).toBe(series)
      expect(db?.error ?? null).toBeNull()
      const byName = new Map(all.modules.map((m) => [m.technical_name, m]))
      expect(byName.get('base')).toMatchObject({ source: 'odoo', installable: true, problems: false })
      expect(byName.get('base')?.states[DB]?.state).toBe('installed')
      // The Sales app is sale_management; sale itself is not an application.
      expect(byName.get('sale_management')).toMatchObject({ source: 'odoo', application: true })
      expect(byName.get('sale')).toMatchObject({ source: 'odoo', application: false })
      expect(byName.get('sale')?.states[DB]?.state).toBe('uninstalled')
      expect(byName.get(MODULE)).toMatchObject({ source: 'custom', name: 'OdHive e2e', problems: false })
      expect(byName.get(MODULE)?.states[DB]?.state).toBe('installed')
      expect(byName.get(EXTRA)).toMatchObject({ source: 'custom', problems: false })
      expect(byName.get(EXTRA)?.states[DB]?.state).toBe('uninstalled')

      // Install from the module browser: a restart with -i of it.
      await api('POST', `/projects/${PROJECT}/instances/main/modules`, { install: [EXTRA] })
      const run = await running(PROJECT, second.pid)
      await until(`${EXTRA} installed`, 5 * MINUTE, async () => ((await indexed(EXTRA))?.states[DB]?.state === 'installed' ? true : undefined))
      const installed = await api<ModuleIndexList>('GET', `/projects/${PROJECT}/module-index?state=installed&source=custom`)
      expect(installed.modules.map((m) => m.technical_name).sort()).toEqual([MODULE, EXTRA])
      return run
    })

    await test.step('back up, then restore the backup as a new database', async () => {
      const done = await job(await api<Job>('POST', `/projects/${PROJECT}/databases/${DB}/backup`, { format: 'zip' }), 15 * MINUTE)
      if (done.result?.kind !== 'backup_database') throw new Error('backup job without a file')
      const file = done.result.backup.file
      expect((await api<Backup[]>('GET', `/projects/${PROJECT}/backups`)).map((b) => b.file)).toContain(file)

      const zip = await api<Blob>('GET', `/projects/${PROJECT}/backups/${encodeURIComponent(file)}`)
      expect(zip.size).toBeGreaterThan(0)
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases/restore?name=${RESTORED}`, zip), 15 * MINUTE)
      const restored = (await api<DatabaseList>('GET', `/projects/${PROJECT}/databases`)).databases.find((d) => d.name === RESTORED)
      expect(restored, `${RESTORED} listed`).toMatchObject({ odoo: true, odoo_series: series })
    })

    await test.step('stop: no process left behind', async () => {
      await service.stop(project, [first.pid, second.pid, third.pid])
    })
  } finally {
    await service.close()
  }
})
