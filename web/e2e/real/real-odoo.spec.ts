// End-to-end on a real Odoo: the `odhive` service (real binary) drives a
// real Odoo Community tree of one series against a real PostgreSQL, through
// the HTTP API only — the path the UI takes: set up, start, Smart Reload,
// the module browser, `-u` asked through `POST …/update`, a snapshot and its
// restore, a duplicate, a backup and its restore, stop. Environment: see
// harness.ts. Run with `pnpm e2e:real` (Linux: the leftover-process check reads `/proc`).
import { existsSync, mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooRpc, type Project, requireRealOdoo, series, startService, until } from './harness'

type DatabaseList = components['schemas']['DatabaseList']
type Backup = components['schemas']['Backup']
type ModuleIndexList = components['schemas']['ModuleIndexList']
type ModuleSummary = components['schemas']['ModuleSummary']
type Snapshot = components['schemas']['Snapshot']

const PROJECT = 'real'
const DB = 'real_main'
const RESTORED = 'real_restored'
const COPY = 'real_copy'
/** An attachment's content, kept in the database's filestore. */
const ATTACHMENT = Buffer.from('odhive e2e filestore\n').toString('base64')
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

test('a real Odoo project: set up, run, Smart Reload, -u, snapshot, duplicate, back up and restore, stop', async () => {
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

  /** Sets the test module's system parameter through Odoo's JSON-RPC. */
  async function setMarker(port: number, db: string, value: string): Promise<void> {
    const rpc = odooRpc(port, db)
    const ids = (await rpc('ir.config_parameter', 'search', [[['key', '=', `${MODULE}.marker`]]])) as number[]
    expect(ids).toHaveLength(1)
    await rpc('ir.config_parameter', 'write', [ids, { value }])
  }

  /**
   * The attachment's content field: `datas` (base64) on Odoo 19; Odoo 20
   * dropped it for `raw` (base64 over RPC, read back as `{ content }`).
   */
  async function contentField(port: number, db: string): Promise<'datas' | 'raw'> {
    const fields = (await odooRpc(port, db)('ir.attachment', 'fields_get', [['datas']], { attributes: ['type'] })) as Record<string, unknown>
    return 'datas' in fields ? 'datas' : 'raw'
  }

  async function createAttachment(port: number, db: string): Promise<void> {
    const field = await contentField(port, db)
    await odooRpc(port, db)('ir.attachment', 'create', [{ name: 'odhive-e2e.txt', [field]: ATTACHMENT }])
  }

  /** The test attachment's content (base64) and filestore path, if it is there. */
  async function attachment(port: number, db: string): Promise<{ content: string; store_fname: string } | undefined> {
    const field = await contentField(port, db)
    const rows = (await odooRpc(port, db)('ir.attachment', 'search_read', [[['name', '=', 'odhive-e2e.txt']]], {
      fields: [field, 'store_fname'],
    })) as Record<string, unknown>[]
    const row = rows[0]
    if (!row) return undefined
    const value = row[field] as string | { content: string } | false
    const content = typeof value === 'string' ? value : value ? value.content : ''
    return { content, store_fname: row.store_fname as string }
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

    const fourth = await test.step('-u asked through POST …/update: a restart that loads the module\'s data again', async () => {
      await setMarker(third.port, DB, 'changed by hand')
      expect(await marker(third.port, DB)).toBe('changed by hand')
      await api('POST', `/projects/${PROJECT}/instances/main/update`, { modules: [MODULE] })
      const run = await running(PROJECT, third.pid)
      // Only `-u` loads `data/marker.xml` again; a plain restart keeps the hand edit.
      await until('the marker loaded again', 5 * MINUTE, async () => ((await marker(run.port, DB)) === 'two' ? true : undefined))
      // Unknown modules are refused before anything restarts.
      await expect(api('POST', `/projects/${PROJECT}/instances/main/update`, { modules: ['odhive_no_such_module'] })).rejects.toThrow(/400/)
      expect((await running(PROJECT)).pid).toBe(run.pid)
      return run
    })

    const fifth = await test.step('snapshot: taken while running, then put back over later changes', async () => {
      await createAttachment(fourth.port, DB)
      const before = await attachment(fourth.port, DB)
      expect(before?.content).toBe(ATTACHMENT)
      expect(before?.store_fname, 'kept in the filestore').toBeTruthy()

      // The instance runs on the database: refused unless asked to stop it.
      await expect(api('POST', `/projects/${PROJECT}/databases/${DB}/snapshot`, {})).rejects.toThrow(/409/)
      const taken = await job(await api<Job>('POST', `/projects/${PROJECT}/databases/${DB}/snapshot`, { stop_instances: true }), 15 * MINUTE)
      if (taken.result?.kind !== 'snapshot_database') throw new Error('snapshot job without a snapshot')
      const snap = taken.result.snapshot
      expect(snap).toMatchObject({ database: DB, broken: false, filestore: true })
      expect(snap.name.startsWith(`${DB}__snap_`)).toBe(true)
      expect(taken.result.stopped).toEqual(['main'])
      expect(taken.result.restarted).toEqual(['main'])
      expect((await api<Snapshot[]>('GET', `/projects/${PROJECT}/snapshots`)).map((s) => s.name)).toEqual([snap.name])
      // Hidden from Odoo and from the database list.
      const listed = await api<DatabaseList>('GET', `/projects/${PROJECT}/databases`)
      expect(listed.databases.map((d) => d.name)).not.toContain(snap.name)

      // Changes after the snapshot: the marker and the attachment.
      const after = await running(PROJECT, fourth.pid)
      await setMarker(after.port, DB, 'after the snapshot')
      const ids = (await odooRpc(after.port, DB)('ir.attachment', 'search', [[['name', '=', 'odhive-e2e.txt']]])) as number[]
      await odooRpc(after.port, DB)('ir.attachment', 'unlink', [ids])
      expect(await attachment(after.port, DB)).toBeUndefined()

      const back = await job(await api<Job>('POST', `/projects/${PROJECT}/snapshots/${snap.name}/restore`, { stop_instances: true }), 15 * MINUTE)
      if (back.result?.kind !== 'restore_snapshot') throw new Error('restore job without a result')
      expect(back.result.database).toMatchObject({ database: DB, snapshot: snap.name, filestore: true })
      expect(back.result.restarted).toEqual(['main'])
      const run = await running(PROJECT, after.pid)
      await until('the database as the snapshot has it', 5 * MINUTE, async () => ((await marker(run.port, DB)) === 'two' ? true : undefined))
      expect((await attachment(run.port, DB))?.content).toBe(ATTACHMENT)
      // The snapshot is kept until deleted.
      expect((await api<Snapshot[]>('GET', `/projects/${PROJECT}/snapshots`)).map((s) => s.name)).toEqual([snap.name])
      await api('DELETE', `/projects/${PROJECT}/snapshots/${snap.name}`)
      expect(await api<Snapshot[]>('GET', `/projects/${PROJECT}/snapshots`)).toEqual([])
      expect(existsSync(join(project.path, 'backups', 'snapshots', snap.name))).toBe(false)
      return { run, pids: [after.pid, run.pid] }
    })

    const sixth = await test.step('duplicate: a copy with its filestore, the running instance stopped and started again', async () => {
      const { run } = fifth
      const stored = (await attachment(run.port, DB))?.store_fname ?? ''
      await expect(api('POST', `/projects/${PROJECT}/databases/${DB}/duplicate`, { name: COPY })).rejects.toThrow(/409/)
      const done = await job(await api<Job>('POST', `/projects/${PROJECT}/databases/${DB}/duplicate`, { name: COPY, stop_instances: true }), 15 * MINUTE)
      if (done.result?.kind !== 'duplicate_database') throw new Error('duplicate job without a result')
      expect(done.result.database).toMatchObject({ name: COPY, source: DB, filestore_copied: true, neutralized: false })
      expect(done.result.stopped).toEqual(['main'])
      expect(done.result.restarted).toEqual(['main'])
      const copy = (await api<DatabaseList>('GET', `/projects/${PROJECT}/databases`)).databases.find((d) => d.name === COPY)
      expect(copy, `${COPY} listed`).toMatchObject({ odoo: true, odoo_series: series })
      const filestore = join(project.path, 'data', 'filestore')
      expect(existsSync(join(filestore, COPY, stored)), 'the attachment copied into the copy\'s filestore').toBe(true)
      expect(existsSync(join(filestore, DB, stored)), 'the source keeps its own').toBe(true)
      // The source is unchanged and still served.
      const again = await running(PROJECT, run.pid)
      expect(await marker(again.port, DB)).toBe('two')
      // A second copy of the same name is refused.
      await expect(api('POST', `/projects/${PROJECT}/databases/${DB}/duplicate`, { name: COPY, stop_instances: true })).rejects.toThrow(/409/)
      return again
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
      await service.stop(project, [first.pid, second.pid, third.pid, fourth.pid, ...fifth.pids, sixth.pid])
    })
  } finally {
    await service.close()
  }
})
