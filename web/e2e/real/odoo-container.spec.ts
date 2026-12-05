// End-to-end on a real Odoo run in a container (M18): the `odhive` service
// turns containers on, creates a project with **Odoo in a container** on an
// OdHive PostgreSQL container, and drives it through the HTTP API only: setup
// (image build, venv volume), database, start, Smart Reload, auto-fix of a new
// Python dependency, stop and removal. Neither Python for Odoo nor a
// PostgreSQL server is needed on this machine: only Docker or Podman.
// Environment: see harness.ts, plus
//
//   ODHIVE_REAL_ENGINE         `podman` or `docker` (required, else skipped)
//   ODHIVE_REAL_ENGINE_SOCKET  the engine's API socket; unset = the usual places
//
// Run with `pnpm e2e:real odoo-container.spec.ts`.
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooRpc, type Project, requireRealOdoo, series, startService, until } from './harness'

type Containers = components['schemas']['Containers']
type OdooContainers = components['schemas']['OdooContainers']
type OdooProjectView = components['schemas']['OdooProjectView']

const engine = process.env.ODHIVE_REAL_ENGINE ?? ''
const socket = process.env.ODHIVE_REAL_ENGINE_SOCKET || undefined
const PROJECT = 'shipped'
const PG = 'e2e-odoo'
const DB = 'shipped_main'
const MODULE = 'odhive_e2e'
const TOOLS = 'odhive_e2e_tools'
/** The PostgreSQL major of the container: one both series support. */
const MAJOR = 16

requireRealOdoo()
test.skip(!['podman', 'docker'].includes(engine), 'set ODHIVE_REAL_ENGINE to podman or docker')

/** Names the engine (and its socket) under `[containers]`, as container.spec.ts does. */
function chooseEngine(home: string): void {
  const file = join(home, '.config/odhive/config.toml')
  const text = readFileSync(file, 'utf8')
  const section = ['[containers]', 'enabled = true', `engine = ${JSON.stringify(engine)}`]
  if (socket) section.push(`socket = ${JSON.stringify(socket)}`)
  const changed = text.replace(/^\[containers\]\n(?:[^[\n].*\n)*/m, `${section.join('\n')}\n`)
  if (changed === text && !text.includes(section.join('\n'))) throw new Error(`no [containers] section in ${file}:\n${text}`)
  writeFileSync(file, changed)
}

/** Writes the files whose text differs, as an editor saves only what changed. */
function write(root: string, files: Record<string, string>): void {
  for (const [path, text] of Object.entries(files)) {
    const file = join(root, path)
    if (existsSync(file) && readFileSync(file, 'utf8') === text) continue
    mkdirSync(dirname(file), { recursive: true })
    writeFileSync(file, text)
  }
}

/** The test module: one system parameter whose value Smart Reload must update. */
function writeModule(addons: string, value: string): void {
  write(join(addons, MODULE), {
    '__init__.py': '',
    '__manifest__.py': `{'name': 'OdHive e2e', 'version': '1.0', 'depends': ['base'], 'data': ['data/marker.xml'], 'license': 'LGPL-3'}\n`,
    'data/marker.xml': `<?xml version="1.0" encoding="utf-8"?>
<odoo>
  <record id="marker" model="ir.config_parameter">
    <field name="key">${MODULE}.marker</field>
    <field name="value">${value}</field>
  </record>
</odoo>
`,
  })
}

/** A model whose method later needs `unidecode`, which the image doesn't bring. */
function writeTools(addons: string, withUnidecode: boolean): void {
  write(join(addons, TOOLS), {
    '__init__.py': 'from . import models\n',
    '__manifest__.py': `{'name': 'OdHive e2e tools', 'version': '1.0', 'depends': ['base'], 'license': 'LGPL-3',${
      withUnidecode ? " 'external_dependencies': {'python': ['unidecode']}," : ''
    }}\n`,
    'models/__init__.py': 'from . import tools\n',
    'models/tools.py': `${withUnidecode ? 'from unidecode import unidecode\n' : ''}from odoo import api, models


class OdhiveTools(models.AbstractModel):
    _name = 'odhive.e2e.tools'
    _description = 'OdHive e2e tools'

    @api.model
    def ascii(self, text):
        return ${withUnidecode ? 'unidecode(text)' : 'text'}
`,
  })
}

/** What the engine says about a container (through its own CLI, test side only). */
function inspect(name: string): {
  Config: { User?: string }
  HostConfig: { Privileged?: boolean; ReadonlyRootfs?: boolean; NetworkMode?: string; Binds?: string[] | null }
  Mounts?: { Source?: string }[]
} {
  const out = execFileSync(engine, ['inspect', '--type', 'container', name], { encoding: 'utf8' })
  return (JSON.parse(out) as ReturnType<typeof inspect>[])[0]
}

test(`a real Odoo project with Odoo in a ${engine} container`, async () => {
  test.setTimeout(90 * MINUTE)

  const service = await startService()
  const { api, job, running, mark, logEnd } = service

  /** This project's line of `GET /odoo-containers`. */
  async function view(): Promise<OdooProjectView | undefined> {
    return (await api<OdooContainers>('GET', '/odoo-containers')).projects.find((p) => p.project === PROJECT)
  }

  /** Reads the test module's system parameter through Odoo's JSON-RPC. */
  async function marker(port: number): Promise<string> {
    const rows = await odooRpc(port, DB)('ir.config_parameter', 'search_read', [[['key', '=', `${MODULE}.marker`]]], {
      fields: ['value'],
    })
    return (rows as { value: string }[])[0]?.value ?? ''
  }

  /** Waits for `main` to answer `/web/login` again after a restart in a new container. */
  async function answering(): Promise<number> {
    const { port } = await running(PROJECT)
    await until('/web/login', 5 * MINUTE, async () => {
      const res = await fetch(`http://127.0.0.1:${port}/web/login`, { redirect: 'manual' })
      return res.status === 200 ? true : undefined
    })
    return port
  }

  try {
    await test.step('off by default: a project cannot be created in a container', async () => {
      const config = join(service.home, '.config/odhive/config.toml')
      if (existsSync(config) && readFileSync(config, 'utf8').includes('[containers]')) {
        await api('PUT', '/containers/settings', { enabled: false })
      }
      const off = await api<OdooContainers>('GET', '/odoo-containers')
      expect(off).toMatchObject({ enabled: false, projects: [] })
    })

    const source = await test.step('register the Community source', async () => {
      const entry = await service.source()
      expect(entry.odoo_version).toBe(series)
      return entry
    })

    await test.step(`turn containers on: ${engine} is found, with an Odoo ${series} image`, async () => {
      await api('PUT', '/containers/settings', { enabled: true })
      chooseEngine(service.home)
      const on = await api<Containers>('GET', '/containers')
      expect(on.problem ?? null, JSON.stringify(on.problem)).toBeNull()
      expect(on.engine?.kind).toBe(engine)
      expect(on.odoo_images.map((i) => i.odoo_major)).toContain(Number.parseInt(series, 10))
    })

    await test.step(`create the PostgreSQL ${MAJOR} container`, async () => {
      await job(await api<Job>('POST', '/containers', { name: PG, major: MAJOR }), 15 * MINUTE)
    })

    const project = await test.step('create the project with Odoo in a container', async () => {
      const created = await api<Project>('POST', '/projects', {
        name: PROJECT,
        community: source.id,
        postgres_container: PG,
        odoo_container: true,
      })
      expect(created).toMatchObject({ odoo_container: true, postgres_container: PG })
      writeModule(join(created.path, 'addons'), 'one')
      writeTools(join(created.path, 'addons'), false)
      return created
    })
    const addons = join(project.path, 'addons')

    await test.step('set up: the image is built, the venv volume made and requirements installed', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, {}), 45 * MINUTE)
      expect(existsSync(join(project.path, '.venv')), 'no host venv').toBe(false)
      const mine = await view()
      expect(mine).toMatchObject({ registered: true, in_container: true, odoo_major: Number.parseInt(series, 10) })
      expect(mine?.venv, 'venv volume').toBeTruthy()
      expect(mine?.containers.filter((c) => c.running), 'no tool container left running').toEqual([])
    })

    await test.step('create the database with the test modules (through the tool container)', async () => {
      await job(
        await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: DB, password: 'admin', modules: [MODULE, TOOLS] }),
        20 * MINUTE,
      )
      // The filestore is written by the container as the host user.
      const filestore = join(project.path, 'data/filestore', DB)
      expect(statSync(filestore).uid).toBe(process.getuid?.())
    })

    const first = await test.step('start: /web/login answers 200 from the instance container', async () => {
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      const port = await answering()
      expect(await marker(port)).toBe('one')
      const main = (await view())?.containers.find((c) => c.instance === 'main')
      expect(main).toMatchObject({ running: true, loopback_only: true, http_port: port })
      return { port, name: main?.name ?? '' }
    })

    await test.step('hardening: host user, read-only root, no privileged mode, host network or engine socket', async () => {
      const seen = inspect(first.name)
      expect(seen.HostConfig.Privileged ?? false).toBe(false)
      expect(seen.HostConfig.ReadonlyRootfs).toBe(true)
      expect(seen.HostConfig.NetworkMode ?? '').not.toBe('host')
      const sources = [...(seen.HostConfig.Binds ?? []).map((b) => b.split(':')[0]), ...(seen.Mounts ?? []).map((m) => m.Source ?? '')]
      for (const source of sources) expect(source).not.toMatch(/\.sock$|docker\.sock|podman\.sock/)
      // Docker runs it as `uid:gid`; rootless Podman maps the host user with keep-id.
      if (engine === 'docker') expect(seen.Config.User).toBe(`${process.getuid?.()}:${process.getgid?.()}`)
    })

    await test.step('Smart Reload: a changed data file restarts the container with -u of its module', async () => {
      const from = await logEnd(PROJECT)
      writeModule(addons, 'two')
      const update = await mark(PROJECT, from, 2 * MINUTE, (m) => (m.kind === 'reload' && m.update.length ? m.update : undefined))
      expect(update).toEqual([MODULE])
      // A container restart keeps pid 0: wait for the new answer instead.
      await until('the updated marker', 8 * MINUTE, async () => ((await marker(await answering())) === 'two' ? true : undefined))
    })

    await test.step('a new Python dependency: auto-fix installs it in the container and restarts', async () => {
      const from = await logEnd(PROJECT)
      writeTools(addons, true)
      const outcome = await mark(PROJECT, from, 10 * MINUTE, (m) =>
        m.kind === 'installed' || m.kind === 'install_failed' || m.kind === 'install_cancelled' ? m : undefined,
      )
      expect(outcome.kind, JSON.stringify(outcome)).toBe('installed')
      expect('package' in outcome && outcome.package.toLowerCase()).toBe('unidecode')
      await until('the new dependency in use', 8 * MINUTE, async () =>
        (await odooRpc(await answering(), DB)('odhive.e2e.tools', 'ascii', ['Café Zürich'])) === 'Cafe Zurich' ? true : undefined,
      )
    })

    await test.step('stop: the instance container is gone, the venv volume stays', async () => {
      await service.stop(project, [])
      const mine = await view()
      expect(mine?.containers.filter((c) => c.instance)).toEqual([])
      expect(mine?.venv).toBeTruthy()
    })

    await test.step("remove the project's Odoo containers and venv volume", async () => {
      await api('DELETE', `/odoo-containers/${PROJECT}`)
      const mine = await view()
      expect(mine?.containers ?? []).toEqual([])
      expect(mine?.venv ?? null).toBeNull()
    })
  } finally {
    // A failed run leaves nothing on the engine either (CI checks for leftovers).
    await api('POST', `/projects/${PROJECT}/instances/main/stop`).catch(() => undefined)
    await until('the instance to stop', 2 * MINUTE, async () => {
      const state = (await service.instance(PROJECT).catch(() => undefined))?.status.state
      return state === undefined || state === 'stopped' ? true : undefined
    }).catch(() => undefined)
    await api('DELETE', `/odoo-containers/${PROJECT}`).catch(() => undefined)
    await api('POST', `/containers/${PG}/stop`).catch(() => undefined)
    await api('DELETE', `/containers/${PG}`, { keep_data: false, confirm: PG }).catch(() => undefined)
    await service.close()
  }
})
