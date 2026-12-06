import { describe, expect, it, vi } from 'vitest'
import type { TestResults } from '../api'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { routedFetch, runRecord, testJob, testResult } from '../../test-fixtures'
import {
  buildTree,
  countsText,
  hasFailures,
  MAX_RUN_MODULES,
  MAX_SPEC_CHARS,
  onlyProblems,
  pickScope,
  primaryLocation,
  rerunFailedFrom,
  runDuration,
  runningTestJob,
  scopeText,
  shortPath,
  testKey,
  testProgress,
  TestRunner,
  UNKNOWN_MODULE,
  worstStatus,
} from './tests.svelte'

const FAILURE = {
  kind: 'fail' as const,
  message: 'AssertionError: 1 != 2',
  traceback: 'Traceback (most recent call last):\n  …',
  locations: [
    { path: '/home/dev/odoo/odoo/tests/common.py', line: 10, function: 'run' },
    { path: '/home/dev/work/addons/shop_sale/tests/test_sale.py', line: 12, function: 'test_fail' },
    { path: '/usr/lib/python3.12/unittest/case.py', line: 99, function: 'assertEqual' },
  ],
}

describe('pickScope', () => {
  it('builds each scope and refuses what the server would', () => {
    expect(pickScope('module', ['shop_sale'], '')).toEqual({ kind: 'module', module: 'shop_sale' })
    expect(pickScope('module', [''], '')).toEqual({ error: '“” is not a module name.' })
    expect(pickScope('module', [], '')).toEqual({ error: 'Choose a module.' })
    expect(pickScope('modules', ['b', 'a', 'b'], '')).toEqual({ kind: 'modules', modules: ['a', 'b'] })
    expect(pickScope('modules', [], '')).toEqual({ error: 'Choose at least one module.' })
    const many = Array.from({ length: MAX_RUN_MODULES + 1 }, (_, i) => `m${i}`)
    expect(pickScope('modules', many, '')).toHaveProperty('error')
    expect(pickScope('tags', [], ' /shop_sale:TestSale ')).toEqual({ kind: 'tags', spec: '/shop_sale:TestSale' })
    expect(pickScope('tags', [], '  ')).toHaveProperty('error')
    expect(pickScope('tags', [], 'x'.repeat(MAX_SPEC_CHARS + 1))).toHaveProperty('error')
    // The server finds the feature and its changed modules; nothing is sent from the picker.
    expect(pickScope('changed', ['shop_sale'], '/x')).toEqual({ kind: 'changed' })
  })

  it('refuses names and specs that try to smuggle arguments (principle 12)', () => {
    expect(pickScope('module', ['sale --dev=all'], '')).toEqual({ error: '“sale --dev=all” is not a module name.' })
    expect(pickScope('modules', ['../etc'], '')).toHaveProperty('error')
    expect(pickScope('tags', [], '/sale --addons-path=/tmp')).toEqual({
      error: 'A tag spec has no spaces: separate filters with commas.',
    })
  })
})

describe('texts', () => {
  it('describes scopes, counts and durations', () => {
    expect(scopeText({ kind: 'module', module: 'a' })).toBe('a')
    expect(scopeText({ kind: 'modules', modules: ['a', 'b'] })).toBe('a, b')
    expect(scopeText({ kind: 'modules', modules: ['a', 'b', 'c', 'd'] })).toBe('4 modules')
    expect(scopeText({ kind: 'tags', spec: '/a:T' })).toBe('/a:T')
    expect(scopeText({ kind: 'failed', run: 'x' })).toBe('Failed tests again')
    expect(scopeText({ kind: 'changed', feature: 'invoice-qr' })).toBe('Changed on invoice-qr')
    expect(scopeText({ kind: 'changed' })).toBe('Changed on this feature')
    expect(countsText(null)).toBe('')
    expect(countsText({ passed: 3, failed: 1, errors: 1, skipped: 2, total: 5, unfinished: 1 })).toBe(
      '3 passed · 1 failed · 1 error · 2 skipped · 1 unfinished',
    )
    expect(countsText({ passed: 0, failed: 0, errors: 2, skipped: 0, total: 2, unfinished: 0 })).toBe('0 passed · 2 errors')
    expect(runDuration({ started_at: 1_000, finished_at: 5_000 })).toBe('4.0 s')
    expect(runDuration({ started_at: 1_000, finished_at: null })).toBeNull()
    expect(shortPath('/home/dev/work/addons/shop_sale/tests/test_sale.py')).toBe('…/shop_sale/tests/test_sale.py')
    expect(shortPath('a/b')).toBe('a/b')
    expect(testKey(testResult('TestSale', 'test_ok', { module: null }))).toBe(`${UNKNOWN_MODULE}/TestSale.test_ok`)
  })

  it('knows when there is something to re-run', () => {
    expect(hasFailures(runRecord('a'))).toBe(false)
    expect(hasFailures(runRecord('a', { counts: null }))).toBe(false)
    const counts = { passed: 1, failed: 0, errors: 0, skipped: 0, total: 2, unfinished: 1 }
    expect(hasFailures(runRecord('a', { counts }))).toBe(true)
  })
})

describe('buildTree', () => {
  it('groups by module and class in run order, with the worst status shown', () => {
    const tree = buildTree([
      testResult('TestSale', 'test_ok'),
      testResult('TestStock', 'test_ok', { module: 'shop_stock', status: 'skipped' }),
      testResult('TestSale', 'test_fail', { status: 'failed', failures: [FAILURE] }),
      testResult('TestTour', 'test_tour', { status: 'unfinished' }),
      testResult('test_x', 'setUpModule', { module: null, status: 'error', fixture: true }),
    ])
    expect(tree.map((node) => [node.name, node.status])).toEqual([
      ['shop_sale', 'failed'],
      ['shop_stock', 'skipped'],
      [UNKNOWN_MODULE, 'error'],
    ])
    const sale = tree[0]
    expect(sale?.classes.map((cls) => [cls.key, cls.status, cls.tests.map((t) => t.method)])).toEqual([
      ['shop_sale/TestSale', 'failed', ['test_ok', 'test_fail']],
      ['shop_sale/TestTour', 'unfinished', ['test_tour']],
    ])
    expect(sale?.counts).toEqual({ passed: 1, skipped: 0, failed: 1, error: 0, unfinished: 1 })
    expect(buildTree([])).toEqual([])
  })

  it('ranks statuses and filters the problems', () => {
    expect(worstStatus([])).toBe('skipped')
    expect(worstStatus(['passed', 'skipped'])).toBe('passed')
    expect(worstStatus(['passed', 'unfinished', 'failed'])).toBe('failed')
    expect(worstStatus(['failed', 'error'])).toBe('error')
    const tests = [testResult('T', 'a'), testResult('T', 'b', { status: 'skipped' }), testResult('T', 'c', { status: 'error' })]
    expect(onlyProblems(tests).map((test) => test.method)).toEqual(['c'])
  })
})

describe('primaryLocation', () => {
  it("opens the test's own frame, not Odoo's or Python's", () => {
    expect(primaryLocation(FAILURE)?.path).toBe('/home/dev/work/addons/shop_sale/tests/test_sale.py')
    const libraryOnly = { locations: [FAILURE.locations[0], FAILURE.locations[2]].flatMap((frame) => (frame ? [frame] : [])) }
    expect(primaryLocation(libraryOnly)?.path).toBe('/usr/lib/python3.12/unittest/case.py')
    expect(primaryLocation({ locations: [] })).toBeNull()
  })
})

describe('testProgress', () => {
  it("counts tests from Odoo's output while the job runs", () => {
    const line = (text: string) => ({ job: 'test_run' as const, event: 'output' as const, line: text })
    const job = testJob(1, {
      steps: [
        { job: 'test_run', event: 'step', step: 'build_base' },
        { job: 'test_run', event: 'step', step: 'copy_base' },
        { job: 'test_run', event: 'step', step: 'run_tests' },
        line('2026-12-05 10:00:02,100 1 INFO db odoo.modules.loading: Loading module shop_sale (10/10) '),
        line('2026-12-05 10:00:03,100 1 INFO db odoo.addons.shop_sale.tests.test_sale: Starting TestSale.test_ok ... '),
        line('2026-12-05 10:00:03,200 1 INFO db odoo.addons.shop_sale.tests.test_sale: Starting TestSale.test_fail ... '),
        line('2026-12-05 10:00:03,300 1 ERROR db odoo.addons.shop_sale.tests.test_sale: FAIL: TestSale.test_fail'),
        line('2026-12-05 10:00:03,400 1 ERROR db odoo.addons.shop_sale.tests.test_sale: ERROR: TestSale.test_error'),
        line('Starting nothing'),
      ],
    })
    expect(testProgress(job)).toEqual({ step: 'run_tests', started: 2, failed: 1, errors: 1, module: 'shop_sale' })
    expect(testProgress(testJob(2))).toEqual({ step: null, started: 0, failed: 0, errors: 0, module: null })
  })

  it("finds only the project's running test job", () => {
    const jobs = [testJob(1, { state: 'succeeded' }), testJob(2, { project: 'crm' }), testJob(3)]
    expect(runningTestJob(jobs, 'shop')?.id).toBe(3)
    expect(runningTestJob(jobs.slice(0, 2), 'shop')).toBeUndefined()
  })
})

const RESULTS: TestResults = {
  counts: { passed: 1, failed: 1, errors: 0, skipped: 0, total: 2, unfinished: 0 },
  tests: [testResult('TestSale', 'test_ok'), testResult('TestSale', 'test_fail', { status: 'failed', failures: [FAILURE] })],
}

function runner(routes: Record<string, [number, unknown?]> = {}) {
  const { fetcher, calls } = routedFetch({
    'GET /projects/shop/test-runs': [
      200,
      [runRecord('r3', { status: 'running', finished_at: null, counts: null }), runRecord('r2'), runRecord('r1')],
    ],
    'GET /projects/shop/test-runs/r2/results': [200, RESULTS],
    'GET /projects/shop/test-watch': [200, { enabled: false, databases: [] }],
    'GET /projects/shop/modules': [
      200,
      { modules: [{ name: 'sale', custom: false }, { name: 'shop_sale', custom: true }, { name: 'shop_a', custom: true }] },
    ],
    ...routes,
  })
  const jobs = new JobsStore()
  return { runner: new TestRunner(new ApiClient(fetcher), jobs, 'shop'), jobs, calls }
}

describe('TestRunner', () => {
  it('loads the runs, opens the newest finished one, and lists only custom modules', async () => {
    const { runner: page } = runner()
    await page.load()
    expect(page.list.map((run) => run.id)).toEqual(['r3', 'r2', 'r1'])
    expect(page.selected).toBe('r2')
    expect(page.results).toEqual({ status: 'ready', value: RESULTS })
    expect(page.modules).toEqual(['shop_a', 'shop_sale'])
    expect(page.watch).toEqual({ enabled: false, databases: [] })
    await page.select('r1')
    expect(page.results?.status).toBe('error')
  })

  it('starts a run, follows its job and opens the new run when it ends', async () => {
    const { runner: page, jobs, calls } = runner({ 'POST /projects/shop/test-runs': [202, testJob(9)] })
    await page.load()
    expect(await page.start({ kind: 'module', module: 'shop_sale' }, true)).toBe(true)
    expect(calls.find((call) => call.method === 'POST')?.body).toEqual({
      scope: { kind: 'module', module: 'shop_sale' },
      fresh_base: true,
    })
    expect(page.active?.id).toBe(9)
    // One run at a time.
    expect(await page.start({ kind: 'module', module: 'shop_sale' })).toBe(false)
    const before = calls.filter((call) => call.path === '/projects/shop/test-runs').length
    jobs.upsert(testJob(9, { state: 'succeeded' }))
    await vi.waitFor(() => expect(calls.filter((call) => call.path === '/projects/shop/test-runs').length).toBe(before + 1))
    await vi.waitFor(() => expect(page.selected).toBe('r2'))
    expect(page.active).toBeUndefined()
  })

  it('shows why a run was refused or failed', async () => {
    const { runner: page, jobs } = runner({
      'POST /projects/shop/test-runs': [409, { error: 'nothing_failed', message: 'nothing failed in run r2' }],
    })
    await page.load()
    expect(await page.rerunFailed('r2')).toBe(false)
    expect(page.error).toBe('nothing failed in run r2')

    const failing = runner({ 'POST /projects/shop/test-runs': [202, testJob(4)] })
    await failing.runner.load()
    await failing.runner.start({ kind: 'failed' })
    failing.jobs.upsert(testJob(4, { state: 'failed', error: { error: 'test_run', message: 'PostgreSQL is down' } }))
    await vi.waitFor(() => expect(failing.runner.error).toBe('PostgreSQL is down'))
    expect(jobs.jobs).toEqual([])
  })

  it('cancels the running job, opens frames in the editor and switches watch mode', async () => {
    const { runner: page, jobs, calls } = runner({
      'POST /jobs/5/cancel': [200, testJob(5, { state: 'cancelled' })],
      'POST /projects/shop/open-file': [204],
      'PUT /projects/shop/test-watch': [200, { enabled: true, databases: [] }],
    })
    await page.load()
    await page.cancel()
    expect(calls.some((call) => call.path === '/jobs/5/cancel')).toBe(false)
    jobs.upsert(testJob(5))
    await page.cancel()
    expect(jobs.get(5)?.state).toBe('cancelled')

    await page.open({ path: '/home/dev/work/addons/shop_sale/tests/test_sale.py', line: 12 })
    expect(calls.find((call) => call.path === '/projects/shop/open-file')?.body).toEqual({
      path: '/home/dev/work/addons/shop_sale/tests/test_sale.py',
      line: 12,
    })
    expect(page.error).toBeNull()

    await page.setWatch(true)
    expect(calls.find((call) => call.method === 'PUT')?.body).toEqual({ enabled: true })
    expect(page.watch?.enabled).toBe(true)
  })

  it('reports an editor that could not open', async () => {
    const { runner: page } = runner({
      'POST /projects/shop/open-file': [403, { error: 'outside_project', message: 'not a file of the project' }],
    })
    await page.open({ path: '/etc/passwd', line: 1 })
    expect(page.error).toBe('not a file of the project')
  })
})

describe('rerunFailedFrom', () => {
  it('starts the run and opens the Tests page, or says why not', async () => {
    const ok = routedFetch({ 'POST /projects/shop/test-runs': [202, testJob(3)] })
    const jobs = new JobsStore()
    const toasts = { push: vi.fn() }
    const navigate = vi.fn()
    await rerunFailedFrom({ api: new ApiClient(ok.fetcher), jobs, toasts, navigate }, 'shop')
    expect(ok.calls[0]?.body).toEqual({ scope: { kind: 'failed' } })
    expect(jobs.get(3)).toBeDefined()
    expect(navigate).toHaveBeenCalledWith('/projects/shop/tests')
    expect(toasts.push).not.toHaveBeenCalled()

    const refused = routedFetch({ 'POST /projects/shop/test-runs': [409, { error: 'no_test_run', message: 'no run yet' }] })
    navigate.mockClear()
    await rerunFailedFrom({ api: new ApiClient(refused.fetcher), jobs, toasts, navigate }, 'shop')
    expect(navigate).not.toHaveBeenCalled()
    expect(toasts.push).toHaveBeenCalledWith(expect.objectContaining({ kind: 'error', body: 'no run yet' }))
  })
})
