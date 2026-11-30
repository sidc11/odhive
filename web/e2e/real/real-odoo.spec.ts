// End-to-end on a real Odoo: the `odhive` service (real binary) drives a
// real Odoo Community tree of one series against a real PostgreSQL, through
// the HTTP API only — the path the UI takes.
//
//   ODHIVE_REAL_SERIES  `19.0` or `20.0` (required)
//   ODHIVE_REAL_SOURCE  an existing Community tree to register; unset =
//                       shallow clone through the API (`POST /sources/clone`)
//   ODHIVE_REAL_PYTHON  interpreter for the project's venv; unset = OdHive picks
//   ODHIVE_REAL_HOME    HOME for the service, kept afterwards (CI uploads it on
//                       failure); unset = a temporary one, removed afterwards
//
// PostgreSQL is whatever libpq finds by default (`PGHOST`, the local socket),
// with a role that may create databases. Run with `pnpm e2e:real` (Linux: the
// leftover-process check reads `/proc`).
import { appendFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { dataDir, freePort, serve } from '../env'

type Job = components['schemas']['Job']
type InstanceInfo = components['schemas']['InstanceInfo']
type Project = components['schemas']['Project']
type DatabaseList = components['schemas']['DatabaseList']
type Backup = components['schemas']['Backup']
type LogPage = components['schemas']['LogPage']

const series = process.env.ODHIVE_REAL_SERIES ?? ''
const PROJECT = 'real'
const DB = 'real_main'
const RESTORED = 'real_restored'
const MODULE = 'odhive_e2e'
const MINUTE = 60_000

test.skip(!/^(19|20)\.0$/.test(series), 'set ODHIVE_REAL_SERIES to 19.0 or 20.0')
test.skip(process.platform !== 'linux', 'reads /proc for leftover processes')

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

/** Processes whose command line mentions `needle`, or in one of `groups`. */
function processesOf(needle: string, groups: Set<number>): string[] {
  const found: string[] = []
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry) || Number(entry) === process.pid) continue
    try {
      const cmdline = readFileSync(`/proc/${entry}/cmdline`, 'utf8').replaceAll('\0', ' ').trim()
      // Field 5 of stat is the process group; the name (field 2) may hold spaces.
      const stat = readFileSync(`/proc/${entry}/stat`, 'utf8')
      const group = Number(stat.slice(stat.lastIndexOf(')') + 2).split(' ')[2])
      if (cmdline.includes(needle) || groups.has(group)) found.push(`${entry}: ${cmdline}`)
    } catch {
      // Ended while being read.
    }
  }
  return found
}

async function sleep(ms: number): Promise<void> {
  await new Promise((done) => setTimeout(done, ms))
}

/** Polls `probe` until it returns a value (not `undefined`), or fails after `timeout`. */
async function until<T>(what: string, timeout: number, probe: () => Promise<T | undefined>): Promise<T> {
  const end = Date.now() + timeout
  let last: unknown
  for (;;) {
    try {
      const value = await probe()
      if (value !== undefined) return value
    } catch (error) {
      last = error
    }
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}${last ? `: ${String(last)}` : ''}`)
    await sleep(2000)
  }
}

test('a real Odoo project: set up, run, Smart Reload, back up and restore, stop', async () => {
  test.setTimeout(90 * MINUTE)

  const keep = process.env.ODHIVE_REAL_HOME
  const home = keep ? (mkdirSync(keep, { recursive: true }), realpathSync(keep)) : realpathSync(mkdtempSync(join(tmpdir(), 'odhive-real-')))
  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const { child, baseURL } = await serve(home, await freePort())
  const serviceLog = join(home, 'service.log')
  for (const stream of [child.stdout, child.stderr]) stream?.on('data', (chunk: Buffer) => appendFileSync(serviceLog, chunk))
  const token = readFileSync(join(dataDir(home), 'token'), 'utf8').trim()
  const headers = { Authorization: `Bearer ${token}`, 'X-OdHive': '1' }

  async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
    const binary = body instanceof Blob
    const res = await fetch(`${baseURL}/api/v1${path}`, {
      method,
      headers: {
        ...headers,
        ...(body === undefined ? {} : { 'Content-Type': binary ? 'application/octet-stream' : 'application/json' }),
      },
      body: body === undefined ? undefined : binary ? body : JSON.stringify(body),
    })
    if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${await res.text()}`)
    const type = res.headers.get('content-type') ?? ''
    return (type.includes('json') ? await res.json() : await res.blob()) as T
  }

  async function job(started: Job, timeout: number): Promise<Job> {
    const done = await until(`job ${started.id} (${started.kind})`, timeout, async () => {
      const now = await api<Job>('GET', `/jobs/${started.id}`)
      return now.state === 'running' ? undefined : now
    })
    expect(done.state, `${done.kind}: ${JSON.stringify(done.error)}\n${done.output.join('\n')}`).toBe('succeeded')
    return done
  }

  async function instance(): Promise<InstanceInfo | undefined> {
    const all = await api<InstanceInfo[]>('GET', '/instances')
    return all.find((i) => i.project === PROJECT && i.instance === 'main')
  }

  async function running(notPid?: number): Promise<{ port: number; pid: number }> {
    return until('the instance to run', 5 * MINUTE, async () => {
      const info = await instance()
      const status = info?.status
      if (status && ['crashed', 'failed_to_start'].includes(status.state)) {
        throw new Error(`instance ended: ${JSON.stringify(status)}`)
      }
      if (status?.state !== 'running' || status.pid === notPid || !info?.http_port) return undefined
      return { port: info.http_port, pid: status.pid }
    })
  }

  /** Reads a system parameter through Odoo's JSON-RPC as the admin. */
  async function marker(port: number, db: string): Promise<string> {
    const rpc = async (service: string, method: string, args: unknown[]) => {
      const res = await fetch(`http://127.0.0.1:${port}/jsonrpc`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ jsonrpc: '2.0', method: 'call', id: 1, params: { service, method, args } }),
      })
      const reply = (await res.json()) as { result?: unknown; error?: { data?: { message?: string } } }
      if (reply.error) throw new Error(reply.error.data?.message ?? JSON.stringify(reply.error))
      return reply.result
    }
    const uid = await rpc('common', 'login', [db, 'admin', 'admin'])
    if (typeof uid !== 'number') throw new Error(`login to ${db} refused`)
    const rows = await rpc('object', 'execute_kw', [
      db,
      uid,
      'admin',
      'ir.config_parameter',
      'search_read',
      [[['key', '=', `${MODULE}.marker`]]],
      { fields: ['value'] },
    ])
    return (rows as { value: string }[])[0]?.value ?? ''
  }

  try {
    const source = await test.step('register the Community source', async () => {
      const path = process.env.ODHIVE_REAL_SOURCE
      const entry = path
        ? await api<components['schemas']['SourceEntry']>('POST', '/sources', { path })
        : await (async () => {
            const done = await job(await api<Job>('POST', '/sources/clone', { version: series }), 30 * MINUTE)
            if (done.result?.kind !== 'clone') throw new Error('clone job without a source')
            return done.result.source
          })()
      expect(entry.odoo_version).toBe(series)
      return entry
    })

    const project = await test.step('create the project', async () => {
      const created = await api<Project>('POST', '/projects', { name: PROJECT, community: source.id, python })
      writeModule(join(created.path, 'addons'), 'one')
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
      const run = await running()
      const login = await until('/web/login', 5 * MINUTE, async () => {
        const res = await fetch(`http://127.0.0.1:${run.port}/web/login`, { redirect: 'manual' })
        return res.status === 200 ? res : undefined
      })
      expect(await login.text()).toContain('name="login"')
      expect(await marker(run.port, DB)).toBe('one')
      return run
    })

    await test.step('Smart Reload: a changed data file restarts with -u of its module', async () => {
      const before = await api<LogPage>('GET', `/projects/${PROJECT}/instances/main/logs?limit=1`)
      writeMarker(addons, 'two')
      const reload = await until('the reload notice', 2 * MINUTE, async () => {
        const page = await api<LogPage>('GET', `/projects/${PROJECT}/instances/main/logs?from=${before.next}&limit=5000`)
        return page.records.map((r) => r.mark).find((m) => m?.kind === 'reload')
      })
      expect(reload.kind === 'reload' && reload.update).toEqual([MODULE])
      const run = await running(first.pid)
      // The port opens before the update is done: requests wait for it.
      await until('the updated marker', 5 * MINUTE, async () => ((await marker(run.port, DB)) === 'two' ? true : undefined))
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
      const { pid, port } = await running()
      await api('POST', `/projects/${PROJECT}/instances/main/stop`)
      await until('the instance to stop', 2 * MINUTE, async () => {
        const state = (await instance())?.status.state
        return state === undefined || state === 'stopped' ? true : undefined
      })
      await until('no leftover processes', MINUTE, async () => {
        const left = processesOf(project.path, new Set([first.pid, pid]))
        return left.length === 0 ? true : (console.log(left.join('\n')), undefined)
      })
      await expect(fetch(`http://127.0.0.1:${port}/web/login`)).rejects.toThrow()
    })
  } finally {
    if (child.exitCode === null) {
      const exited = new Promise((done) => child.once('exit', done))
      await api('POST', '/service/quit').catch(() => child.kill('SIGINT'))
      await Promise.race([exited, sleep(30_000)])
      if (child.exitCode === null) child.kill('SIGKILL')
    }
    if (!keep) rmSync(home, { recursive: true, force: true })
  }
})
