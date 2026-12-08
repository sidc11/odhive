// What the real-Odoo specs share: the `odhive` service on a HOME of its own,
// its API, jobs, the instance's state, Odoo's JSON-RPC and the leftover-process
// check.
//
//   ODHIVE_REAL_SERIES  `19.0` or `20.0` (required)
//   ODHIVE_REAL_SOURCE  an existing Community tree to register; unset = the
//                       source of that series already registered in HOME, or
//                       a shallow clone through the API (`POST /sources/clone`)
//   ODHIVE_REAL_PYTHON  interpreter for the project's venv; unset = OdHive picks
//   ODHIVE_REAL_HOME    HOME for the service, kept afterwards (CI uploads it on
//                       failure; the specs then share one clone); unset = a
//                       temporary one, removed afterwards
//
// PostgreSQL is whatever libpq finds by default (`PGHOST`, the local socket),
// with a role that may create databases.
import { appendFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { dataDir, freePort, serve } from '../env'

export type Job = components['schemas']['Job']
export type InstanceInfo = components['schemas']['InstanceInfo']
export type Project = components['schemas']['Project']
export type SourceEntry = components['schemas']['SourceEntry']
export type LogPage = components['schemas']['LogPage']
export type Mark = components['schemas']['Mark']

export const series = process.env.ODHIVE_REAL_SERIES ?? ''
export const MINUTE = 60_000

/** Skips the calling spec file unless a series is set and `/proc` is there. */
export function requireRealOdoo(): void {
  test.skip(!/^(19|20)\.0$/.test(series), 'set ODHIVE_REAL_SERIES to 19.0 or 20.0')
  test.skip(process.platform !== 'linux', 'reads /proc for leftover processes')
}

export async function sleep(ms: number): Promise<void> {
  await new Promise((done) => setTimeout(done, ms))
}

/** Polls `probe` until it returns a value (not `undefined`), or fails after `timeout`. */
export async function until<T>(what: string, timeout: number, probe: () => Promise<T | undefined>): Promise<T> {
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

/** Processes whose command line mentions `needle`, or in one of `groups`. */
export function processesOf(needle: string, groups: Set<number>): string[] {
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

/** One call to Odoo's JSON-RPC service on `port`. */
async function jsonRpc(port: number, service: string, method: string, args: unknown[]): Promise<unknown> {
  const res = await fetch(`http://127.0.0.1:${port}/jsonrpc`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', method: 'call', id: 1, params: { service, method, args } }),
  })
  const reply = (await res.json()) as { result?: unknown; error?: { data?: { message?: string } } }
  if (reply.error) throw new Error(reply.error.data?.message ?? JSON.stringify(reply.error))
  return reply.result
}

/** Odoo's answer to a login on `db`: the user id, or `false` when refused. */
export async function odooLogin(port: number, db: string, login: string, password: string): Promise<number | false> {
  return (await jsonRpc(port, 'common', 'login', [db, login, password])) as number | false
}

/** Odoo's JSON-RPC on `port`, as the admin of `db` (password `admin` unless given). */
export function odooRpc(port: number, db: string, password = 'admin') {
  return async (model: string, method: string, args: unknown[], kwargs: Record<string, unknown> = {}): Promise<unknown> => {
    const uid = await odooLogin(port, db, 'admin', password)
    if (typeof uid !== 'number') throw new Error(`login to ${db} refused`)
    return jsonRpc(port, 'object', 'execute_kw', [db, uid, password, model, method, args, kwargs])
  }
}

export interface Service {
  home: string
  api: <T>(method: string, path: string, body?: unknown) => Promise<T>
  /** Waits for a job to end and expects it to have succeeded. */
  job: (started: Job, timeout: number) => Promise<Job>
  /** The source of the series: registered, found in HOME, or cloned. */
  source: () => Promise<SourceEntry>
  instance: (project: string) => Promise<InstanceInfo | undefined>
  /** Waits for `main` of `project` to run (with a pid other than `notPid`). */
  running: (project: string, notPid?: number) => Promise<{ port: number; pid: number }>
  /** Waits for a mark written after log position `from` that `pick` accepts. */
  mark: <T>(project: string, from: number, timeout: number, pick: (mark: Mark) => T | undefined) => Promise<T>
  /** The log position after the last record so far. */
  logEnd: (project: string) => Promise<number>
  /** Stops `main`, then expects no process with the project's path or in `groups`. */
  stop: (project: Project, groups: number[]) => Promise<void>
  /** Quits the service and removes a temporary HOME. */
  close: () => Promise<void>
}

/** Starts the `odhive` service on its own HOME (see the top of this file). */
export async function startService(): Promise<Service> {
  const keep = process.env.ODHIVE_REAL_HOME
  const home = keep ? (mkdirSync(keep, { recursive: true }), realpathSync(keep)) : realpathSync(mkdtempSync(join(tmpdir(), 'odhive-real-')))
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

  async function source(): Promise<SourceEntry> {
    const path = process.env.ODHIVE_REAL_SOURCE
    const known = (await api<SourceEntry[]>('GET', '/sources')).find((s) =>
      path ? s.path === realpathSync(path) : s.odoo_version === series && s.edition === 'community',
    )
    if (known) return known
    if (path) return api<SourceEntry>('POST', '/sources', { path })
    const done = await job(await api<Job>('POST', '/sources/clone', { version: series }), 30 * MINUTE)
    if (done.result?.kind !== 'clone') throw new Error('clone job without a source')
    return done.result.source
  }

  async function instance(project: string): Promise<InstanceInfo | undefined> {
    const all = await api<InstanceInfo[]>('GET', '/instances')
    return all.find((i) => i.project === project && i.instance === 'main')
  }

  async function running(project: string, notPid?: number): Promise<{ port: number; pid: number }> {
    return until('the instance to run', 5 * MINUTE, async () => {
      const info = await instance(project)
      const status = info?.status
      if (status && ['crashed', 'failed_to_start'].includes(status.state)) {
        throw new Error(`instance ended: ${JSON.stringify(status)}`)
      }
      if (status?.state !== 'running' || status.pid === notPid || !info?.http_port) return undefined
      return { port: info.http_port, pid: status.pid }
    })
  }

  async function logEnd(project: string): Promise<number> {
    return (await api<LogPage>('GET', `/projects/${project}/instances/main/logs?limit=1`)).next
  }

  async function mark<T>(project: string, from: number, timeout: number, pick: (mark: Mark) => T | undefined): Promise<T> {
    return until('a mark in the instance log', timeout, async () => {
      const page = await api<LogPage>('GET', `/projects/${project}/instances/main/logs?from=${from}&limit=5000`)
      for (const record of page.records) {
        const found = record.mark ? pick(record.mark) : undefined
        if (found !== undefined) return found
      }
      return undefined
    })
  }

  async function stop(project: Project, groups: number[]): Promise<void> {
    const { port } = await running(project.name)
    await api('POST', `/projects/${project.name}/instances/main/stop`)
    await until('the instance to stop', 2 * MINUTE, async () => {
      const state = (await instance(project.name))?.status.state
      return state === undefined || state === 'stopped' ? true : undefined
    })
    await until('no leftover processes', MINUTE, async () => {
      const left = processesOf(project.path, new Set(groups))
      return left.length === 0 ? true : (console.log(left.join('\n')), undefined)
    })
    await expect(fetch(`http://127.0.0.1:${port}/web/login`)).rejects.toThrow()
  }

  async function close(): Promise<void> {
    if (child.exitCode === null) {
      const exited = new Promise((done) => child.once('exit', done))
      await api('POST', '/service/quit').catch(() => child.kill('SIGINT'))
      await Promise.race([exited, sleep(30_000)])
      if (child.exitCode === null) child.kill('SIGKILL')
    }
    if (!keep) rmSync(home, { recursive: true, force: true })
  }

  return { home, api, job, source, instance, running, mark, logEnd, stop, close }
}
