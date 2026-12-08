// An AI tool's session on a real Odoo (M22 exit criterion 1, owner decision
// 2026-12-09: proven here by a scripted MCP client instead of a hand check
// with real AI tools). The built `odhive mcp` is run over stdio exactly as a
// client runs it: `initialize`, `tools/list`, then it starts the project,
// reads the last traceback (raised on purpose by a fixture addon) through the
// `read_logs` tool and the `tracebacks` resource, runs the addon's tests,
// follows the job to its results and stops the project. Every call must be
// on the AI activity page (`GET /mcp/activity`) with secrets masked.
// Environment: see harness.ts.
import { spawn } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { binary, configDir, odhiveEnv } from '../env'
import { type Job, MINUTE, odooRpc, processesOf, type Project, requireRealOdoo, startService, until } from './harness'

type McpActivity = components['schemas']['McpActivity']

const PROJECT = 'aimate'
const DB = 'aimate_main'
const MODULE = 'odhive_e2e_mcp'
const BOOM = 'odhive e2e traceback on purpose'
/** A secret an AI tool passes by mistake: it must never be recorded. */
const SECRET = 'sk-odhive-e2e-0123456789abcdef'

requireRealOdoo()

/** The fixture addon: a model whose `boom` raises, and a test of it. */
function writeModule(addons: string): void {
  const dir = join(addons, MODULE)
  mkdirSync(join(dir, 'models'), { recursive: true })
  mkdirSync(join(dir, 'tests'), { recursive: true })
  writeFileSync(join(dir, '__init__.py'), 'from . import models\n')
  writeFileSync(
    join(dir, '__manifest__.py'),
    `{'name': 'OdHive e2e MCP', 'version': '1.0', 'depends': ['base'], 'license': 'LGPL-3'}\n`,
  )
  writeFileSync(join(dir, 'models/__init__.py'), 'from . import boom\n')
  writeFileSync(
    join(dir, 'models/boom.py'),
    `from odoo import api, models


class OdhiveE2eMcp(models.AbstractModel):
    _name = 'odhive.e2e.mcp'
    _description = 'OdHive e2e MCP'

    @api.model
    def boom(self):
        raise ValueError('${BOOM}')
`,
  )
  writeFileSync(join(dir, 'tests/__init__.py'), 'from . import test_boom\n')
  writeFileSync(
    join(dir, 'tests/test_boom.py'),
    `from odoo.tests.common import TransactionCase


class TestBoom(TransactionCase):

    def test_boom_raises(self):
        with self.assertRaises(ValueError):
            self.env['odhive.e2e.mcp'].boom()

    def test_partners_read(self):
        self.assertTrue(self.env['res.partner'].search_count([]) >= 0)
`,
  )
}

/** `config.toml` with `[mcp]` at `level` (any `[mcp]` table before replaced). */
function setMcpLevel(home: string, level: string | undefined): void {
  const file = join(configDir(home), 'config.toml')
  let text = ''
  try {
    text = readFileSync(file, 'utf8')
  } catch {
    // Not written yet.
  }
  text = text.replace(/\n?\[mcp\]\n(?:[^[\n].*\n?|\n)*/g, '\n')
  if (level) text = `${text.trimEnd()}\n\n[mcp]\nlevel = "${level}"\n`
  mkdirSync(configDir(home), { recursive: true })
  writeFileSync(file, text)
}

interface RpcAnswer {
  id?: number
  result?: Record<string, unknown>
  error?: { code: number; message: string }
}

/** `odhive mcp` over stdio, one JSON-RPC message per line, as a client runs it. */
function mcpClient(home: string) {
  const child = spawn(binary(), ['mcp'], { env: odhiveEnv(home), stdio: ['pipe', 'pipe', 'pipe'] })
  let stderr = ''
  child.stderr?.on('data', (chunk: Buffer) => (stderr += chunk.toString()))
  const waiting = new Map<number, (answer: RpcAnswer) => void>()
  const lines = createInterface({ input: child.stdout })
  lines.on('line', (line) => {
    const answer = JSON.parse(line) as RpcAnswer
    if (typeof answer.id === 'number') waiting.get(answer.id)?.(answer)
  })
  let next = 0

  async function request(method: string, params: unknown = {}): Promise<RpcAnswer> {
    const id = next++
    const answer = new Promise<RpcAnswer>((done, fail) => {
      const timer = setTimeout(() => fail(new Error(`${method}: no answer\n${stderr}`)), 2 * MINUTE)
      waiting.set(id, (a) => (clearTimeout(timer), waiting.delete(id), done(a)))
    })
    child.stdin?.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`)
    return answer
  }

  function notify(method: string): void {
    child.stdin?.write(`${JSON.stringify({ jsonrpc: '2.0', method })}\n`)
  }

  /** A successful tool answer, its data between OdHive's markers parsed. */
  async function call<T>(tool: string, args: Record<string, unknown>): Promise<T> {
    const answer = await request('tools/call', { name: tool, arguments: args })
    const result = answer.result as { isError?: boolean; content?: { text?: string }[] } | undefined
    const text = result?.content?.[0]?.text ?? ''
    expect(result?.isError, `${tool}: ${JSON.stringify(answer)}`).toBe(false)
    const data = /\n<odhive-data-([0-9a-f]+)>\n([\s\S]*)\n<\/odhive-data-\1>$/.exec(text)?.[2]
    if (data === undefined) throw new Error(`${tool}: not marked as data: ${text}`)
    return JSON.parse(data) as T
  }

  async function close(): Promise<number | null> {
    if (child.exitCode !== null) return child.exitCode
    const exited = new Promise<number | null>((done) => child.once('exit', (code) => done(code)))
    child.stdin?.end()
    const timer = setTimeout(() => child.kill('SIGKILL'), 30_000)
    const code = await exited
    clearTimeout(timer)
    return code
  }

  return { request, notify, call, close, pid: child.pid }
}

test('an MCP session on a real Odoo: start, last traceback, tests, stop, all on the activity page', async () => {
  test.setTimeout(90 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job } = service
  const mcp = mcpClient(service.home)
  const instance = { project: PROJECT, instance: 'main' }

  try {
    const source = await test.step('register the Community source', () => service.source())

    const project = await test.step('create the project with the fixture addon, set it up, create its database', async () => {
      const created = await api<Project>('POST', '/projects', { name: PROJECT, community: source.id, python })
      writeModule(join(created.path, 'addons'))
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, { python }), 30 * MINUTE)
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: DB, password: 'admin', modules: [MODULE] }), 20 * MINUTE)
      // The AI tool may run, not change or delete.
      setMcpLevel(service.home, 'run')
      await api('DELETE', '/mcp/activity')
      return created
    })

    await test.step('initialize and list the tools, as a client does', async () => {
      const init = await mcp.request('initialize', {
        protocolVersion: '2025-06-18',
        capabilities: {},
        clientInfo: { name: 'e2e-real', version: '1' },
      })
      expect((init.result?.serverInfo as { name?: string } | undefined)?.name, JSON.stringify(init)).toBe('odhive')
      mcp.notify('notifications/initialized')
      const listed = await mcp.request('tools/list')
      const names = ((listed.result?.tools ?? []) as { name: string }[]).map((t) => t.name)
      for (const name of ['start_instance', 'read_logs', 'run_tests', 'job_status', 'test_results', 'stop_instance']) {
        expect(names).toContain(name)
      }
      // Above the level: not offered.
      for (const name of ['restore_snapshot', 'delete_database']) expect(names).not.toContain(name)
    })

    const pid = await test.step('start the project through the tool', async () => {
      await mcp.call('start_instance', instance)
      const run = await service.running(PROJECT)
      expect((await service.instance(PROJECT))?.db).toBe(DB)
      await until('/web/login', 10 * MINUTE, async () => {
        const res = await fetch(`http://127.0.0.1:${run.port}/web/login`, { redirect: 'manual' })
        return res.status === 200 ? true : undefined
      })
      // The fixture addon's model raises: Odoo logs the traceback.
      await expect(odooRpc(run.port, DB)('odhive.e2e.mcp', 'boom', [])).rejects.toThrow(BOOM)
      return run.pid
    })

    await test.step('read the last traceback through read_logs and the tracebacks resource', async () => {
      const logs = await until('the traceback in read_logs', 2 * MINUTE, async () => {
        const page = JSON.stringify(await mcp.call('read_logs', instance))
        return page.includes('Traceback (most recent call last)') && page.includes(BOOM) ? page : undefined
      })
      expect(logs).toContain('ValueError')
      const uri = `odhive://projects/${PROJECT}/instances/main/tracebacks`
      const read = await mcp.request('resources/read', { uri })
      const contents = (read.result?.contents ?? []) as { uri: string; text?: string; _meta?: Record<string, unknown> }[]
      expect(contents[0]?.uri, JSON.stringify(read)).toBe(uri)
      expect(contents[0]?._meta?.['odhive/data']).toBeTruthy()
      const text = contents[0]?.text ?? ''
      expect(text).toContain(BOOM)
      expect(text).toContain('ValueError')
      // The frame in the addon's own file.
      expect(text).toContain(`${MODULE}/models/boom.py`)
    })

    await test.step('run the fixture module\'s tests and read their results', async () => {
      const started = await mcp.call<{ id: number }>('run_tests', { project: PROJECT, scope: { kind: 'module', module: MODULE } })
      expect(typeof started.id).toBe('number')
      const done = await until('the test run', 40 * MINUTE, async () => {
        const now = await mcp.call<Job>('job_status', { job: started.id })
        return now.state === 'running' ? undefined : now
      })
      expect(done.state, JSON.stringify(done)).toBe('succeeded')
      if (done.result?.kind !== 'test_run') throw new Error(`no test run: ${JSON.stringify(done.result)}`)
      const results = await mcp.call<components['schemas']['TestResults']>('test_results', {
        project: PROJECT,
        run: done.result.run.id,
      })
      expect(results.counts, JSON.stringify(results)).toMatchObject({ passed: 2, failed: 0, errors: 0 })
      expect(results.tests.map((t) => `${t.class}.${t.method} ${t.status}`).sort()).toEqual([
        'TestBoom.test_boom_raises passed',
        'TestBoom.test_partners_read passed',
      ])
    })

    await test.step('a secret passed by mistake is refused and never recorded', async () => {
      const answer = await mcp.request('tools/call', { name: 'project_status', arguments: { project: PROJECT, password: SECRET } })
      expect((answer.result as { isError?: boolean } | undefined)?.isError).toBe(true)
      expect(JSON.stringify(answer)).not.toContain(SECRET)
    })

    await test.step('stop the project through the tool: no process left', async () => {
      await mcp.call('stop_instance', instance)
      await until('the instance to stop', 2 * MINUTE, async () => {
        const state = (await service.instance(PROJECT))?.status.state
        return state === undefined || state === 'stopped' ? true : undefined
      })
      const status = await mcp.call<{ instances: { id: string; live?: unknown }[] }>('project_status', { project: PROJECT })
      expect(status.instances[0]?.id).toBe('main')
      expect(status.instances[0]?.live ?? null).toBeNull()
      await until('no leftover processes', MINUTE, async () => {
        const left = processesOf(project.path, new Set([pid]))
        return left.length === 0 ? true : undefined
      })
      expect(await mcp.close()).toBe(0)
    })

    await test.step('every call is on the AI activity page, secrets masked', async () => {
      const activity = await api<McpActivity[]>('GET', '/mcp/activity?limit=500')
      const raw = JSON.stringify(activity)
      expect(raw).not.toContain(SECRET)
      const seen = [...activity].reverse().map((e) => `${e.kind} ${e.name} ${e.outcome}`)
      // read_logs and job_status are polled: each poll is one entry.
      const squeezed = seen.filter((s, i) => s !== seen[i - 1])
      expect(squeezed).toEqual([
        'tool start_instance done',
        'tool read_logs done',
        'resource tracebacks done',
        'tool run_tests done',
        'tool job_status done',
        'tool test_results done',
        'tool project_status invalid',
        'tool stop_instance done',
        'tool project_status done',
      ])
      for (const e of activity) {
        expect(e.client).toBe('e2e-real')
        expect(e.asked).toBe(false)
      }
      const masked = activity.find((e) => e.outcome === 'invalid')
      expect(masked?.arguments).toContainEqual({ name: 'password', value: '********' })
      expect(masked?.arguments).toContainEqual({ name: 'project', value: PROJECT })
      const started = activity.find((e) => e.name === 'start_instance')
      expect(started?.arguments).toEqual(expect.arrayContaining([{ name: 'project', value: PROJECT }, { name: 'instance', value: 'main' }]))
    })
  } finally {
    await mcp.close()
    setMcpLevel(service.home, undefined)
    await service.close()
  }
})
