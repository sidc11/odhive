import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { TestResults } from '../lib/api'
import { ApiClient } from '../lib/api/client'
import { JobsStore } from '../lib/jobs.svelte'
import { routedFetch, runRecord, testJob, testResult } from '../test-fixtures'
import TestsPage from './TestsPage.svelte'

const FAILED_RUN = runRecord('r2', {
  status: 'failed',
  chrome: false,
  counts: { passed: 1, failed: 1, errors: 0, skipped: 0, total: 2, unfinished: 0 },
})

const RESULTS: TestResults = {
  counts: { passed: 1, failed: 1, errors: 0, skipped: 0, total: 2, unfinished: 0 },
  tests: [
    testResult('TestSale', 'test_ok', { time_ms: 12 }),
    testResult('TestSale', 'test_fail', {
      status: 'failed',
      failures: [
        {
          kind: 'fail',
          message: 'AssertionError: 1 != 2',
          traceback: 'Traceback (most recent call last):\n  File "…", line 12\nAssertionError: 1 != 2',
          locations: [
            { path: '/home/dev/odoo/odoo/tests/case.py', line: 3, function: 'run' },
            { path: '/home/dev/work/addons/shop_sale/tests/test_sale.py', line: 12, function: 'test_fail' },
          ],
        },
      ],
    }),
    testResult('TestPos', 'test_tour', { module: 'shop_pos', status: 'skipped', reason: 'Chrome executable not found' }),
  ],
}

function renderPage(routes: Record<string, [number, unknown?]> = {}, jobs = new JobsStore()) {
  const { fetcher, calls } = routedFetch({
    'GET /projects/shop/test-runs': [200, [FAILED_RUN, runRecord('r1', { watch: true })]],
    'GET /projects/shop/test-runs/r2/results': [200, RESULTS],
    'GET /projects/shop/test-watch': [200, { enabled: false, databases: [] }],
    'GET /projects/shop/modules': [200, { modules: [{ name: 'shop_sale', custom: true }, { name: 'shop_pos', custom: true }] }],
    'POST /projects/shop/open-file': [204],
    ...routes,
  })
  render(TestsPage, { project: 'shop', api: new ApiClient(fetcher), jobs, logUrl: (run: string) => `/log/${run}` })
  return { calls, jobs }
}

const history = () => screen.getByRole('region', { name: 'Run history' })
const results = () => screen.getByRole('region', { name: 'Results' })

describe('TestsPage', () => {
  it('lists the runs and shows the newest one as a tree with the failures open', async () => {
    renderPage()
    expect(await within(results()).findByText('test_fail')).toBeInTheDocument()
    const runs = within(history()).getAllByRole('button')
    expect(runs).toHaveLength(2)
    expect(runs[0]).toHaveAttribute('aria-current', 'true')
    expect(runs[0]).toHaveTextContent('Failed')
    expect(runs[0]).toHaveTextContent('1 passed · 1 failed')
    expect(runs[1]).toHaveTextContent('watch')
    expect(screen.getByTestId('run-counts')).toHaveTextContent('1 passed · 1 failed')
    expect(within(results()).getByText(/Chrome was not found/)).toBeInTheDocument()
    expect(within(results()).getByText('Skipped: Chrome executable not found')).toBeInTheDocument()
    expect(within(results()).getByText(/AssertionError: 1 != 2/, { selector: 'summary' })).toBeInTheDocument()
    expect(within(results()).getByRole('link', { name: 'Odoo output' })).toHaveAttribute('href', '/log/r2')
  })

  it("opens the test's own line in the editor, and any frame of the traceback", async () => {
    const { calls } = renderPage()
    const row = (await within(results()).findByText('test_fail')).closest('li') as HTMLElement
    await fireEvent.click(within(row).getByRole('button', { name: 'Open in editor' }))
    const opened = () => calls.filter((call) => call.path === '/projects/shop/open-file').map((call) => call.body)
    expect(opened()).toEqual([{ path: '/home/dev/work/addons/shop_sale/tests/test_sale.py', line: 12 }])
    await fireEvent.click(within(row).getByRole('button', { name: /odoo\/tests\/case\.py:3 in run/ }))
    expect(opened()[1]).toEqual({ path: '/home/dev/odoo/odoo/tests/case.py', line: 3 })
  })

  it('shows only failures and errors when asked', async () => {
    renderPage()
    await within(results()).findByText('test_ok')
    await fireEvent.click(screen.getByTestId('problems-only'))
    expect(within(results()).queryByText('test_ok')).not.toBeInTheDocument()
    expect(within(results()).queryByText('shop_pos')).not.toBeInTheDocument()
    expect(within(results()).getByText('test_fail')).toBeInTheDocument()
  })

  it('runs a module, a tag spec, or the failed tests again, and refuses a bad spec', async () => {
    const { calls } = renderPage({ 'POST /projects/shop/test-runs': [202, testJob(7)] })
    await within(results()).findByText('test_fail')
    const posted = () => calls.filter((call) => call.method === 'POST' && call.path === '/projects/shop/test-runs')

    await fireEvent.change(screen.getByTestId('scope-kind'), { target: { value: 'tags' } })
    await fireEvent.input(screen.getByTestId('scope-spec'), { target: { value: '/shop_sale --dev=all' } })
    await fireEvent.click(screen.getByTestId('run-tests'))
    expect(screen.getByRole('alert')).toHaveTextContent('no spaces')
    expect(posted()).toHaveLength(0)

    await fireEvent.change(screen.getByTestId('scope-kind'), { target: { value: 'module' } })
    expect(screen.getByTestId('scope-module')).toHaveValue('shop_pos')
    await fireEvent.click(screen.getByTestId('run-tests'))
    await vi.waitFor(() => expect(posted()).toHaveLength(1))
    expect(posted()[0]?.body).toEqual({ scope: { kind: 'module', module: 'shop_pos' } })
    // A run goes: the buttons wait for it.
    expect(await screen.findByTestId('test-progress')).toHaveTextContent('Preparing…')
    expect(screen.getByTestId('run-tests')).toBeDisabled()
    expect(screen.getByTestId('rerun-failed')).toBeDisabled()
  })

  it('tests the modules changed on this feature, and shows why the server refuses it', async () => {
    const { calls } = renderPage({
      'POST /projects/shop/test-runs': [409, { error: 'feature_not_current', message: 'no feature is checked out: switch to a feature first' }],
    })
    await within(results()).findByText('test_fail')
    const posted = () => calls.filter((call) => call.method === 'POST' && call.path === '/projects/shop/test-runs')

    await fireEvent.change(screen.getByTestId('scope-kind'), { target: { value: 'changed' } })
    expect(screen.getByTestId('scope-changed')).toHaveTextContent('uncommitted work included')
    expect(screen.queryByTestId('scope-module')).not.toBeInTheDocument()
    await fireEvent.click(screen.getByTestId('run-tests'))
    await vi.waitFor(() => expect(posted()).toHaveLength(1))
    expect(posted()[0]?.body).toEqual({ scope: { kind: 'changed' } })
    expect(await screen.findByText(/no feature is checked out/)).toBeInTheDocument()
  })

  it('re-runs the failed tests of the open run', async () => {
    const { calls } = renderPage({ 'POST /projects/shop/test-runs': [202, testJob(8)] })
    await fireEvent.click(await screen.findByTestId('rerun-failed'))
    await vi.waitFor(() =>
      expect(calls.find((call) => call.method === 'POST' && call.path === '/projects/shop/test-runs')?.body).toEqual({
        scope: { kind: 'failed', run: 'r2' },
      }),
    )
  })

  it('shows live progress of a run started elsewhere, and cancels it', async () => {
    const jobs = new JobsStore()
    jobs.upsert(
      testJob(5, {
        steps: [
          { job: 'test_run', event: 'step', step: 'run_tests' },
          { job: 'test_run', event: 'output', line: 'x INFO db odoo.addons.a.tests.t: Starting T.test_a ... ' },
          { job: 'test_run', event: 'output', line: 'x ERROR db odoo.addons.a.tests.t: FAIL: T.test_a' },
        ],
      }),
    )
    const { calls } = renderPage({ 'POST /jobs/5/cancel': [200, testJob(5, { state: 'cancelled' })] }, jobs)
    const progress = await screen.findByTestId('test-progress')
    expect(progress).toHaveTextContent('Running the tests')
    expect(screen.getByTestId('progress-counts')).toHaveTextContent('1 started · 1 failed')
    await fireEvent.click(within(progress).getByRole('button', { name: 'Cancel' }))
    await vi.waitFor(() => expect(calls.some((call) => call.path === '/jobs/5/cancel')).toBe(true))
    await vi.waitFor(() => expect(screen.queryByTestId('test-progress')).not.toBeInTheDocument())
  })

  it('switches watch mode', async () => {
    const { calls } = renderPage({ 'PUT /projects/shop/test-watch': [200, { enabled: true, databases: [] }] })
    const toggle = await screen.findByTestId('watch-toggle')
    expect(toggle).not.toBeChecked()
    await fireEvent.click(toggle)
    await vi.waitFor(() => expect(calls.find((call) => call.method === 'PUT')?.body).toEqual({ enabled: true }))
    await vi.waitFor(() => expect(screen.getByTestId('watch-toggle')).toBeChecked())
  })

  it('says so when there is no run yet', async () => {
    renderPage({ 'GET /projects/shop/test-runs': [200, []] })
    expect(await within(history()).findByText(/No test run yet/)).toBeInTheDocument()
  })
})
