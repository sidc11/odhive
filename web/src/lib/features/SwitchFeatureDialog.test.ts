import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { SwitchPreview } from '../api'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { featureJob, featureList, routedFetch } from '../../test-fixtures'
import { FeatureStore } from './features.svelte'
import SwitchFeatureDialog from './SwitchFeatureDialog.svelte'

function preview(extra: Partial<SwitchPreview> = {}): SwitchPreview {
  return {
    from: null,
    to: 'qr',
    branch: 'feature/qr',
    instance: 'main',
    database: 'shop_main_qr',
    left_database: 'shop_main',
    modules: ['sale_x', 'stock_y'],
    update: ['sale_x', 'stock_y'],
    repos: [
      {
        repo: '/work/shop/addons',
        from: 'main',
        dirty: [
          { path: 'sale_x/models.py', code: ' M' },
          { path: 'notes.txt', code: '??' },
        ],
        dirty_total: 2,
        stash_pending: false,
        stash_waiting: false,
      },
    ],
    ...extra,
  }
}

function renderDialog(answer: SwitchPreview | [number, unknown], to: string | null = 'qr') {
  const jobs = new JobsStore()
  const query = to === null ? '' : `?to=${to}`
  const { fetcher, calls } = routedFetch({
    [`GET /projects/shop/features/preview${query}`]: Array.isArray(answer) ? answer : [200, answer],
    'POST /projects/shop/features/switch': [202, featureJob(3)],
    'GET /projects/shop/features': [200, featureList()],
  })
  const store = new FeatureStore(new ApiClient(fetcher), jobs)
  const onclose = vi.fn()
  render(SwitchFeatureDialog, { project: 'shop', to, store, onclose })
  return { calls, jobs, onclose }
}

const dialog = () => screen.getByTestId('switch-feature-dialog')
const posted = (calls: { method: string; path: string; body: unknown }[]) =>
  calls.filter((call) => call.method === 'POST').map((call) => call.body)

describe('SwitchFeatureDialog', () => {
  it('lists the uncommitted files and the modules, then stashes and switches', async () => {
    const { calls, jobs } = renderDialog(preview())
    expect(await within(dialog()).findByText('2 uncommitted files')).toBeInTheDocument()
    expect(within(dialog()).getByText('sale_x/models.py')).toBeInTheDocument()
    expect(within(dialog()).getByText('untracked')).toBeInTheDocument()
    expect(screen.getByTestId('switch-update')).toHaveTextContent('Updated with -u: sale_x, stock_y')
    expect(screen.getByTestId('switch-summary')).toHaveTextContent('shop_main_qr')
    expect(screen.getByTestId('switch-summary')).toHaveTextContent('leaving shop_main as it is')

    await fireEvent.click(within(dialog()).getByRole('checkbox', { name: /Take a snapshot of shop_main/ }))
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Stash and switch' }))
    await screen.findByTestId('switch-progress')
    expect(posted(calls)).toEqual([{ to: 'qr', stash: true, snapshot: true }])

    jobs.upsert(featureJob(3, { steps: [{ job: 'switch_feature', event: 'step', step: 'stop_instances' }] }))
    expect(await screen.findByText('Stopping the running instances')).toBeInTheDocument()
    jobs.upsert(
      featureJob(3, {
        state: 'succeeded',
        result: {
          kind: 'switch_feature',
          outcome: { to: 'qr', branch: 'feature/qr', updated: ['sale_x', 'stock_y'], repos: [], started: ['main'], stopped: ['main'] },
        },
      }),
    )
    expect(await screen.findByText('Now on feature qr (feature/qr).')).toBeInTheDocument()
    expect(within(dialog()).getByRole('button', { name: 'Close' })).toBeInTheDocument()
  })

  it('never switches with uncommitted work while "Commit first" is chosen', async () => {
    const { calls } = renderDialog(preview())
    await within(dialog()).findByText('2 uncommitted files')
    await fireEvent.click(within(dialog()).getByRole('radio', { name: /Commit first/ }))
    expect(within(dialog()).getByRole('button', { name: 'Switch' })).toBeDisabled()
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Check again' }))
    expect(calls.filter((call) => call.path.startsWith('/projects/shop/features/preview'))).toHaveLength(2)
    expect(posted(calls)).toEqual([])
  })

  it('switches a clean tree without stashing, back to the base branch', async () => {
    const { calls } = renderDialog(preview({ to: null, branch: 'main', repos: [], update: [], modules: [] }), null)
    expect(await screen.findByText(/nothing is updated/)).toBeInTheDocument()
    expect(screen.queryByText(/uncommitted/)).not.toBeInTheDocument()
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Switch' }))
    expect(posted(calls)).toEqual([{ to: null, stash: false, snapshot: false }])
  })

  it('refuses dirty work over a pending stash, and says why', async () => {
    const base = preview()
    const blocked = { ...base, repos: base.repos.map((repo) => ({ ...repo, stash_pending: true })) }
    const { calls } = renderDialog(blocked)
    expect(await screen.findByRole('alert')).toHaveTextContent(/earlier stash/)
    expect(within(dialog()).getByRole('button', { name: 'Stash and switch' })).toBeDisabled()
    expect(posted(calls)).toEqual([])
  })

  it('shows a refused preview and a job that rolled back', async () => {
    renderDialog([409, { error: 'detached_head', message: 'The repository /w is not on a branch.' }])
    expect(await screen.findByText(/not on a branch/)).toBeInTheDocument()
  })

  it('says a failed switch was put back', async () => {
    const { jobs } = renderDialog(preview({ repos: [] }))
    await screen.findByTestId('switch-update')
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Switch' }))
    await screen.findByTestId('switch-progress')
    jobs.upsert(
      featureJob(3, { state: 'failed', error: { error: 'switch_rolled_back', message: 'Odoo did not start; rolled back.' } }),
    )
    expect(await screen.findByText(/was put back as it was/)).toBeInTheDocument()
    expect(screen.getByText(/rolled back/)).toBeInTheDocument()
  })
})
