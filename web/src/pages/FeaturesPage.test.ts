import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { FeatureList, Project } from '../lib/api'
import { ApiClient } from '../lib/api/client'
import { FeatureStore } from '../lib/features/features.svelte'
import { JobsStore } from '../lib/jobs.svelte'
import { featureInfo, featureJob, featureList, instanceView, live, project, routedFetch } from '../test-fixtures'
import FeaturesPage from './FeaturesPage.svelte'

const LIST = featureList(
  [
    featureInfo('qr', { current: true, last_used: Date.UTC(2026, 11, 6, 9, 30) }),
    featureInfo('pos', {
      repo_states: [{ repo: '/work/shop/addons', branch_exists: true, merged: true, checked_out: false, stashed: true }],
    }),
  ],
  { current: 'qr' },
)
LIST.repos.repos = LIST.repos.repos.map((repo) => ({ ...repo, branch: 'feature/qr' }))

const SHOP: Project = project(
  'shop',
  [instanceView('main', { db: 'shop_main', live: live('shop', 'main', { state: 'running', pid: 1 }) })],
  { addons_paths: ['addons', 'extra'] },
)

function renderPage(list: FeatureList | [number, unknown] = LIST, routes: Record<string, [number, unknown?]> = {}) {
  const jobs = new JobsStore()
  const { fetcher, calls } = routedFetch({
    'GET /projects/shop/features': Array.isArray(list) ? list : [200, list],
    ...routes,
  })
  const store = new FeatureStore(new ApiClient(fetcher), jobs)
  const dialogs = { showSwitch: vi.fn() }
  render(FeaturesPage, { project: 'shop', store, dialogs, projects: { find: (name: string) => (name === 'shop' ? SHOP : undefined) } })
  return { calls, jobs, dialogs, store }
}

const row = (name: string) => screen.getAllByTestId('feature-row').find((item) => item.dataset.feature === name) as HTMLElement
const posted = (calls: { method: string; path: string; body: unknown }[]) =>
  calls.filter((call) => call.method === 'POST').map((call) => [call.path, call.body])

describe('FeaturesPage', () => {
  it('shows the current feature and branch, and each feature with its database, last use and merged state', async () => {
    renderPage()
    expect(await screen.findByTestId('current-feature')).toHaveTextContent('qr')
    expect(screen.getByTestId('current-branch')).toHaveTextContent('feature/qr')
    const qr = row('qr')
    expect(qr).toHaveTextContent('current')
    expect(qr).toHaveTextContent('Not merged')
    expect(qr).toHaveTextContent('shop_main_qr')
    expect(qr).toHaveTextContent('2026')
    expect(within(qr).getByRole('button', { name: 'Switch' })).toBeDisabled()
    expect(within(qr).getByRole('button', { name: 'Finish' })).toBeDisabled()
    const pos = row('pos')
    expect(pos).toHaveTextContent('Merged')
    expect(pos).toHaveTextContent('stashed work')
    expect(pos).toHaveTextContent('never')
  })

  it('opens the switch dialog from the list, the header switcher and the back-to-base button', async () => {
    const { dialogs } = renderPage()
    await fireEvent.click(within(await screen.findByTestId('feature-header')).getByRole('combobox', { name: 'Switch feature' }))
    await fireEvent.click(within(row('pos')).getByRole('button', { name: 'Switch' }))
    expect(dialogs.showSwitch).toHaveBeenLastCalledWith('shop', 'pos')
    const select = screen.getByRole('combobox', { name: 'Switch feature' }) as HTMLSelectElement
    select.value = ' base'
    await fireEvent.change(select)
    expect(dialogs.showSwitch).toHaveBeenLastCalledWith('shop', null)
    // The switcher keeps showing where the project is until the switch is done.
    expect(select.value).toBe('qr')
    await fireEvent.click(screen.getByRole('button', { name: 'Back to the base branch' }))
    expect(dialogs.showSwitch).toHaveBeenCalledTimes(2 + 1)
  })

  it('makes a feature, then opens its switch once the job succeeded', async () => {
    const { calls, jobs, dialogs } = renderPage(LIST, { 'POST /projects/shop/features': [202, featureJob(5, { kind: 'create_feature' })] })
    await fireEvent.click(await screen.findByRole('button', { name: 'New feature' }))
    const dialog = screen.getByTestId('new-feature-dialog')
    // Starts from the current feature's base.
    expect(within(dialog).getByLabelText('Starts from')).toHaveValue('main')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Make feature' }))
    expect(within(dialog).getByText(/Type a name/)).toBeInTheDocument()
    expect(posted(calls)).toEqual([])

    await fireEvent.input(within(dialog).getByLabelText('Name'), { target: { value: 'invoice' } })
    expect(dialog).toHaveTextContent('Its database shop_main_invoice')
    await fireEvent.click(within(dialog).getByRole('checkbox', { name: 'extra' }))
    await fireEvent.click(within(dialog).getByRole('radio', { name: /^Neutralize \+ dev logins Also/ }))
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Make feature' }))
    expect(posted(calls)).toEqual([
      [
        '/projects/shop/features',
        {
          name: 'invoice',
          base: 'main',
          branch: null,
          instance: 'main',
          repos: ['addons', 'extra'],
          database: { kind: 'copy', safety: 'dev-logins' },
          stop_instances: true,
        },
      ],
    ])
    expect(await screen.findByTestId('feature-job')).toHaveTextContent('Making feature')
    jobs.upsert(featureJob(5, { kind: 'create_feature', state: 'succeeded' }))
    await vi.waitFor(() => expect(dialogs.showSwitch).toHaveBeenCalledWith('shop', 'invoice'))
  })

  it('refuses hostile names and option-like branches before sending', async () => {
    const { calls } = renderPage()
    await fireEvent.click(await screen.findByRole('button', { name: 'New feature' }))
    const dialog = screen.getByTestId('new-feature-dialog')
    await fireEvent.input(within(dialog).getByLabelText('Name'), { target: { value: '../x' } })
    await fireEvent.input(within(dialog).getByLabelText('Branch'), { target: { value: '--force' } })
    await fireEvent.click(within(dialog).getByRole('radio', { name: /Empty/ }))
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Make feature' }))
    expect(within(dialog).getByText('A branch name never starts with -.')).toBeInTheDocument()
    expect(posted(calls)).toEqual([])
  })

  it('finishes a feature, keeping its database unless its name is typed', async () => {
    const { calls } = renderPage(LIST, {
      'POST /projects/shop/features/pos/finish': [202, featureJob(6, { kind: 'finish_feature' })],
    })
    await screen.findAllByTestId('feature-row')
    await fireEvent.click(within(row('pos')).getByRole('button', { name: 'Finish' }))
    const dialog = screen.getByTestId('finish-feature-dialog')
    expect(dialog).toHaveTextContent('merged')
    await fireEvent.click(within(dialog).getByRole('checkbox', { name: /Also delete its database shop_main_pos/ }))
    const drop = within(dialog).getByRole('button', { name: 'Finish and delete the database' })
    expect(drop).toBeDisabled()
    await fireEvent.input(within(dialog).getByLabelText(/to confirm/), { target: { value: 'shop_main_pos' } })
    await fireEvent.click(drop)
    expect(posted(calls)).toEqual([
      ['/projects/shop/features/pos/finish', { drop_database: true, confirm: 'shop_main_pos' }],
    ])
  })

  it('explains a project without a git repository and a list that cannot be read', async () => {
    renderPage({ current: null, features: [], repos: { problems: [{ addons_path: '/x/addons', message: 'no repo', not_a_repo: true }], repos: [] } })
    expect(await screen.findByText(/not inside a git repository/)).toBeInTheDocument()
    expect(screen.getByText(/has no features/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'New feature' })).not.toBeInTheDocument()
    expect(screen.queryByTestId('feature-header')).not.toBeInTheDocument()
  })

  it('shows why the list could not be read', async () => {
    renderPage([404, { error: 'unknown_project', message: 'No project named shop.' }])
    expect(await screen.findByText(/No project named shop/)).toBeInTheDocument()
  })
})
