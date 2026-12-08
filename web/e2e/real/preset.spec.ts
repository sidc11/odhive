// A teammate's preset on a real Odoo (M21 exit criterion 2): a lead's
// project is made from a team preset, exported through
// `GET /projects/{p}/preset`, and the exported file is reviewed and imported
// under another name (`POST /presets/review`, `POST /presets/import`), as a
// teammate does. The teammate's project gets the same sources, repository
// (a real `https` clone, OdHive's own public repository, on its branch),
// options and development settings; its export is the lead's file again;
// set up, it creates a database with a module of its own folder, starts on
// the series' Odoo and stops leaving nothing behind.
// Environment: see harness.ts. The import's hardened `git clone` allows only
// `https` / `ssh` (no local path, no loopback host), so the repository is a
// public one: it holds no Odoo module at its root, so OdHive leaves it out of
// Odoo's `addons_path`, and the module the database installs lives in the
// project's own `addons/` folder.
import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooRpc, type Project, requireRealOdoo, series, startService, until } from './harness'

type ImportReview = components['schemas']['ImportReview']
type Imported = components['schemas']['Imported']
type PresetExport = components['schemas']['PresetExport']
type ProjectOptions = components['schemas']['ProjectOptions']
type ConfText = components['schemas']['ConfText']

const LEAD = 'lead'
const MATE = 'mate'
const DB = 'mate_main'
const MODULE = 'odhive_preset_e2e'
const REPO = 'team-tools'
const REPO_URL = 'https://github.com/sidc11/odhive'
const REPO_BRANCH = 'main'

requireRealOdoo()

/** The team's preset, as a lead would write it by hand. */
function teamPreset(): string {
  return `format = 1
name = "${LEAD}"
description = "The team's Odoo ${series} setup."

[odoo]
version = "${series}"
edition = "community"

[dev]
reload = "off"
mail_catcher = true

[[repos]]
name = "${REPO}"
url = "${REPO_URL}"
branch = "${REPO_BRANCH}"

[options]
limit_time_cpu = "120"
limit_time_real = "240"
`
}

/** A module holding one system parameter, `<module>.marker` = `preset`. */
function writeModule(addons: string): void {
  const dir = join(addons, MODULE)
  mkdirSync(join(dir, 'data'), { recursive: true })
  writeFileSync(join(dir, '__init__.py'), '')
  writeFileSync(
    join(dir, '__manifest__.py'),
    `{'name': '${MODULE}', 'version': '1.0', 'depends': ['base'], 'data': ['data/marker.xml'], 'license': 'LGPL-3'}\n`,
  )
  writeFileSync(
    join(dir, 'data/marker.xml'),
    `<?xml version="1.0" encoding="utf-8"?>
<odoo>
  <record id="marker" model="ir.config_parameter">
    <field name="key">${MODULE}.marker</field>
    <field name="value">preset</field>
  </record>
</odoo>
`,
  )
}

test('a teammate imports the lead\'s exported preset and the project starts on a real Odoo', async () => {
  test.setTimeout(60 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job, running } = service

  /** Reviews `content` as project `name`, expects nothing to block it, imports it without setup. */
  async function importAs(content: string, name: string): Promise<{ review: ImportReview; imported: Imported }> {
    const review = await api<ImportReview>('POST', '/presets/review', { content, name })
    expect(review.blockers).toEqual([])
    expect(review.name).toBe(name)
    expect(review.odoo_version).toBe(series)
    const done = await job(
      await api<Job>('POST', '/presets/import', { content, name, fingerprint: review.fingerprint, setup: false }),
      20 * MINUTE,
    )
    if (done.result?.kind !== 'import_preset') throw new Error(`import job without a result: ${JSON.stringify(done.result)}`)
    return { review, imported: done.result.imported }
  }

  /** What two projects made from the same preset share. */
  async function shape(name: string) {
    const project = await api<Project>('GET', `/projects/${name}`)
    const options = await api<ProjectOptions>('GET', `/projects/${name}/options`)
    const own = (p: string) => (p.startsWith(project.path) ? p.slice(project.path.length + 1) : p)
    return {
      community: project.community,
      odoo_version: project.odoo_version,
      odoo_container: project.odoo_container,
      postgres_container: project.postgres_container ?? null,
      addons_paths: project.addons_paths.map(own),
      git: project.git.map((g) => ({ repo: own(g.repo), branch: g.branch ?? null })),
      limits: [options.options.limit_time_cpu, options.options.limit_time_real],
      mail_caught: (options.mail_keys ?? []).length > 0,
      reload: project.instances.map((i) => i.reload_mode),
    }
  }

  try {
    const source = await test.step('register the Community source', () => service.source())

    const shared = await test.step('the lead: a project from the team preset, exported', async () => {
      const { review, imported } = await importAs(teamPreset(), LEAD)
      const kinds = review.steps.map((s) => s.kind)
      expect(kinds[0]).toBe('create_project')
      expect(review.steps).toContainEqual(expect.objectContaining({ kind: 'clone_repo', name: REPO, url: REPO_URL, branch: REPO_BRANCH }))
      expect(review.steps).toContainEqual({ kind: 'dev_settings', mail_catcher: true, reload: 'off' })
      expect(review.steps).toContainEqual(expect.objectContaining({ kind: 'write_options', options: 2 }))
      expect(imported.repos).toEqual([REPO])
      const exported = await api<PresetExport>('GET', `/projects/${LEAD}/preset`)
      // No path of this machine and no secret in the file.
      expect(exported.content).not.toContain(service.home)
      expect(exported.content).not.toContain(imported.folder)
      expect(exported.content).not.toMatch(/password|admin_passwd|token/i)
      expect(exported.content).toContain(REPO_URL)
      expect(exported.left_out.map((l) => l.item)).toEqual(['addons path addons'])
      return exported.content
    })

    const mate = await test.step('the teammate: reviews and imports the lead\'s file under another name', async () => {
      const { review, imported } = await importAs(shared, MATE)
      const create = review.steps[0]
      expect(create).toMatchObject({ kind: 'create_project', name: MATE, community: source.id })
      expect(imported.project).toBe(MATE)
      expect(imported.repos).toEqual([REPO])
      expect(imported.setup ?? null).toBeNull()
      // The same project as the lead's, and the same preset back.
      const lead = await shape(LEAD)
      expect(await shape(MATE)).toEqual(lead)
      expect(lead).toMatchObject({
        community: source.id,
        odoo_version: series,
        odoo_container: false,
        postgres_container: null,
        addons_paths: ['addons', `repos/${REPO}`],
        git: [{ repo: `repos/${REPO}`, branch: REPO_BRANCH }],
        limits: ['120', '240'],
        mail_caught: true,
        reload: ['off'],
      })
      const again = await api<PresetExport>('GET', `/projects/${MATE}/preset`)
      expect(again.content.replace(`name = "${MATE}"`, `name = "${LEAD}"`)).toBe(shared)
      return api<Project>('GET', `/projects/${MATE}`)
    })

    await test.step('set up the teammate\'s venv and install requirements', async () => {
      await job(await api<Job>('POST', `/projects/${MATE}/setup`, { python }), 30 * MINUTE)
    })

    await test.step('create a database with a module of the project\'s own folder', async () => {
      writeModule(join(mate.path, 'addons'))
      // The cloned repository holds no module at its root: left out of
      // Odoo's addons path; the preset's options are in the file.
      const conf = (await api<ConfText>('GET', `/projects/${MATE}/options/conf`)).text
      const addonsPath = conf.split('\n').find((l) => l.startsWith('addons_path')) ?? ''
      expect(addonsPath).toContain(join(mate.path, 'addons'))
      expect(addonsPath).not.toContain(`repos/${REPO}`)
      expect(conf).toMatch(/^limit_time_cpu = 120$/m)
      await job(await api<Job>('POST', `/projects/${MATE}/databases`, { name: DB, password: 'admin', modules: [MODULE] }), 20 * MINUTE)
    })

    const pid = await test.step('start the teammate\'s project: Odoo answers with the module installed', async () => {
      await api('POST', `/projects/${MATE}/instances/main/start`)
      const run = await running(MATE)
      expect((await service.instance(MATE))?.db).toBe(DB)
      await until('/web/login', 10 * MINUTE, async () => {
        const res = await fetch(`http://127.0.0.1:${run.port}/web/login`, { redirect: 'manual' })
        return res.status === 200 ? true : undefined
      })
      const rpc = odooRpc(run.port, DB)
      const installed = (await rpc('ir.module.module', 'search_read', [[['name', '=', MODULE]]], { fields: ['state'] })) as {
        state: string
      }[]
      expect(installed).toEqual([expect.objectContaining({ state: 'installed' })])
      const marker = (await rpc('ir.config_parameter', 'search_read', [[['key', '=', `${MODULE}.marker`]]], {
        fields: ['value'],
      })) as { value: string }[]
      expect(marker).toEqual([expect.objectContaining({ value: 'preset' })])
      return run.pid
    })

    await test.step('stop: no process left behind', async () => {
      await service.stop(mate, [pid])
    })
  } finally {
    await service.close()
  }
})
