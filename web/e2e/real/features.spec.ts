// Feature branches on a real Odoo (M20 exit criterion 1): a project whose
// addons folder is a git repository with three modules, two features that
// each change a different one, and switches between them through
// `POST /projects/{p}/features/switch`. Each feature runs on its own copy of
// the instance's database and keeps its own data; a switch starts Odoo with
// `-u` of only the modules that differ between the two branches, so the
// module neither feature touches is never updated.
// Environment: see harness.ts. PostgreSQL is read with `psql` and git run
// for the test's own commits (argument vectors, no shell); commits go
// through a worktree outside the addons folder, so the checkout OdHive
// switches is never edited by hand.
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, type Project, requireRealOdoo, startService, until } from './harness'

type FeatureList = components['schemas']['FeatureList']
type SwitchOutcome = components['schemas']['SwitchOutcome']
type SwitchPreview = components['schemas']['SwitchPreview']

const PROJECT = 'feats'
const BASE_DB = 'feats_main'
const MOD_A = 'odhive_feat_a'
const MOD_B = 'odhive_feat_b'
/** Changed on neither feature: never updated. */
const MOD_C = 'odhive_feat_c'
const ALPHA = 'alpha'
const BETA = 'beta'
const ALPHA_DB = `${BASE_DB}_${ALPHA}`
const BETA_DB = `${BASE_DB}_${BETA}`
/** A row written by hand into one feature's database only. */
const OWN_ROW = 'odhive_feat.own_row'

requireRealOdoo()

/** git in `dir` with an identity of its own, so the runner needs none. */
function git(dir: string, ...args: string[]): string {
  return execFileSync('git', ['-C', dir, '-c', 'user.name=OdHive e2e', '-c', 'user.email=e2e@odhive.invalid', ...args], {
    encoding: 'utf8',
  })
}

/** A module holding one system parameter, `<module>.marker` = `value`. */
function writeModule(addons: string, module: string, value: string): void {
  const dir = join(addons, module)
  mkdirSync(join(dir, 'data'), { recursive: true })
  writeFileSync(join(dir, '__init__.py'), '')
  writeFileSync(
    join(dir, '__manifest__.py'),
    `{'name': '${module}', 'version': '1.0', 'depends': ['base'], 'data': ['data/marker.xml'], 'license': 'LGPL-3'}\n`,
  )
  writeFileSync(
    join(dir, 'data/marker.xml'),
    `<?xml version="1.0" encoding="utf-8"?>
<odoo>
  <record id="marker" model="ir.config_parameter">
    <field name="key">${module}.marker</field>
    <field name="value">${value}</field>
  </record>
</odoo>
`,
  )
}

/** Commits `module`'s marker = `value` on `branch`, through a worktree outside `addons`. */
function commitOn(addons: string, branch: string, module: string, value: string): void {
  const tree = join(mkdtempSync(join(tmpdir(), 'odhive-feat-')), 'tree')
  git(addons, 'worktree', 'add', '--quiet', tree, branch)
  try {
    writeModule(tree, module, value)
    git(tree, 'commit', '--quiet', '-am', `change ${module} on ${branch}`)
  } finally {
    git(addons, 'worktree', 'remove', '--force', tree)
    rmSync(join(tree, '..'), { recursive: true, force: true })
  }
}

function psql(db: string, sql: string): string {
  return execFileSync('psql', ['-X', '-A', '-t', '-v', 'ON_ERROR_STOP=1', '-d', db, '-c', sql], { encoding: 'utf8' }).trim()
}

/** The markers of the three modules in `db`, and whether it holds the hand-written row. */
function state(db: string): { a: string; b: string; c: string; own: string } {
  const value = (key: string) => psql(db, `SELECT value FROM ir_config_parameter WHERE key = '${key}'`)
  return { a: value(`${MOD_A}.marker`), b: value(`${MOD_B}.marker`), c: value(`${MOD_C}.marker`), own: value(OWN_ROW) }
}

/** The `-u` argument Odoo `pid` was started with (`''` without one). */
function updateArg(pid: number): string {
  const args = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0')
  const at = args.indexOf('-u')
  return at < 0 ? '' : (args[at + 1] ?? '')
}

test('two features on a real Odoo: own databases, switch updates only the changed modules', async () => {
  test.setTimeout(90 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job, running, instance } = service
  const pids: number[] = []

  /**
   * Switches to `to` (`null`: the base branch), waits until Odoo answers,
   * and checks what the job reports, the instance's database and the `-u`
   * Odoo was started with.
   */
  async function switchTo(to: string | null, database: string, update: string[]): Promise<SwitchOutcome> {
    const preview = await api<SwitchPreview>('GET', `/projects/${PROJECT}/features/preview${to ? `?to=${to}` : ''}`)
    expect(preview.database).toBe(database)
    expect(preview.update).toEqual(update)
    const done = await job(await api<Job>('POST', `/projects/${PROJECT}/features/switch`, { to }), 30 * MINUTE)
    if (done.result?.kind !== 'switch_feature') throw new Error(`switch job without an outcome: ${JSON.stringify(done.result)}`)
    const outcome = done.result.outcome
    expect(outcome.to ?? null).toBe(to)
    expect(outcome.updated).toEqual(update)
    expect(outcome.started).toEqual(['main'])
    const run = await running(PROJECT, pids.at(-1))
    pids.push(run.pid)
    expect((await instance(PROJECT))?.db).toBe(database)
    // Odoo's own command line: `-u` of exactly the changed modules.
    expect(updateArg(run.pid)).toBe(update.join(','))
    // The port opens before the update is done: requests wait for it.
    await until('/web/login', 10 * MINUTE, async () => {
      const res = await fetch(`http://127.0.0.1:${run.port}/web/login`, { redirect: 'manual' })
      return res.status === 200 ? true : undefined
    })
    expect((await api<FeatureList>('GET', `/projects/${PROJECT}/features`)).current ?? null).toBe(to)
    return outcome
  }

  try {
    const source = await test.step('register the Community source', () => service.source())

    const project = await test.step('create the project: addons in a git repository, three modules on main', async () => {
      const created = await api<Project>('POST', '/projects', { name: PROJECT, community: source.id, python })
      const addons = join(created.path, 'addons')
      for (const m of [MOD_A, MOD_B, MOD_C]) writeModule(addons, m, 'base')
      // Odoo writes Python's byte code next to the modules; a real addons
      // repository ignores it, or every switch would find uncommitted files.
      writeFileSync(join(addons, '.gitignore'), '__pycache__/\n*.pyc\n')
      git(addons, 'init', '--quiet', '--initial-branch=main')
      git(addons, 'add', '--all')
      git(addons, 'commit', '--quiet', '-m', 'three modules')
      return created
    })
    const addons = join(project.path, 'addons')

    await test.step('set up the venv and install requirements', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, { python }), 30 * MINUTE)
    })

    await test.step('create the instance database with the three modules', async () => {
      await job(
        await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: BASE_DB, password: 'admin', modules: [MOD_A, MOD_B, MOD_C] }),
        20 * MINUTE,
      )
      expect(state(BASE_DB)).toEqual({ a: 'base', b: 'base', c: 'base', own: '' })
    })

    await test.step('create two features, each with a copy of the database, and change one module on each', async () => {
      for (const name of [ALPHA, BETA]) {
        const done = await job(await api<Job>('POST', `/projects/${PROJECT}/features`, { name, base: 'main' }), 20 * MINUTE)
        if (done.result?.kind !== 'create_feature') throw new Error(`create job without a feature: ${JSON.stringify(done.result)}`)
        expect(done.result.created.feature).toMatchObject({ name, branch: `feature/${name}`, database: `${BASE_DB}_${name}` })
      }
      commitOn(addons, `feature/${ALPHA}`, MOD_A, ALPHA)
      commitOn(addons, `feature/${BETA}`, MOD_B, BETA)
      expect(git(addons, 'branch', '--show-current').trim()).toBe('main')
      expect(git(addons, 'status', '--porcelain')).toBe('')
      const list = await api<FeatureList>('GET', `/projects/${PROJECT}/features`)
      expect(list.current ?? null).toBeNull()
      expect(list.features.map((f) => f.name).sort()).toEqual([ALPHA, BETA])
    })

    await test.step('start on the base branch', async () => {
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      pids.push((await running(PROJECT)).pid)
      expect((await instance(PROJECT))?.db).toBe(BASE_DB)
    })

    await test.step(`switch to ${ALPHA}: -u ${MOD_A} only, on its own database`, async () => {
      await switchTo(ALPHA, ALPHA_DB, [MOD_A])
      expect(git(addons, 'branch', '--show-current').trim()).toBe(`feature/${ALPHA}`)
      expect(state(ALPHA_DB)).toEqual({ a: ALPHA, b: 'base', c: 'base', own: '' })
      psql(ALPHA_DB, `INSERT INTO ir_config_parameter (key, value) VALUES ('${OWN_ROW}', '${ALPHA}')`)
    })

    await test.step(`switch to ${BETA}: -u of the two modules that differ, ${MOD_C} untouched`, async () => {
      await switchTo(BETA, BETA_DB, [MOD_A, MOD_B])
      expect(git(addons, 'branch', '--show-current').trim()).toBe(`feature/${BETA}`)
      expect(state(BETA_DB)).toEqual({ a: 'base', b: BETA, c: 'base', own: '' })
      // The database left keeps its own data.
      expect(state(ALPHA_DB)).toEqual({ a: ALPHA, b: 'base', c: 'base', own: ALPHA })
      psql(BETA_DB, `INSERT INTO ir_config_parameter (key, value) VALUES ('${OWN_ROW}', '${BETA}')`)
    })

    await test.step(`back to ${ALPHA}: its database as it was left`, async () => {
      await switchTo(ALPHA, ALPHA_DB, [MOD_A, MOD_B])
      expect(state(ALPHA_DB)).toEqual({ a: ALPHA, b: 'base', c: 'base', own: ALPHA })
      expect(state(BETA_DB)).toEqual({ a: 'base', b: BETA, c: 'base', own: BETA })
    })

    await test.step('back to the base branch: the instance database never saw either feature', async () => {
      await switchTo(null, BASE_DB, [MOD_A])
      expect(git(addons, 'branch', '--show-current').trim()).toBe('main')
      expect(state(BASE_DB)).toEqual({ a: 'base', b: 'base', c: 'base', own: '' })
    })

    await test.step('stop: no process left behind', async () => {
      await service.stop(project, pids)
    })
  } finally {
    await service.close()
  }
})
