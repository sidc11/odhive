import { describe, expect, it } from 'vitest'
import { featureInfo, featureJob, featureList, routedFetch } from '../../test-fixtures'
import { ApiClient, ApiRequestError } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import {
  branchProblem,
  checkedOut,
  currentFeature,
  dirtyLabel,
  featureJobStep,
  featureNameProblem,
  FeatureDialogs,
  FeatureStore,
  hasFeatureSupport,
  isJob,
  mergedState,
  previewBlocker,
  repoName,
  runningFeatureJob,
  switchSummary,
  updateText,
} from './features.svelte'

const repo = (extra: Partial<ReturnType<typeof featureInfo>['repo_states'][number]> = {}) => ({
  repo: '/work/shop/addons',
  branch_exists: true,
  merged: false,
  checked_out: false,
  stashed: false,
  ...extra,
})

describe('names', () => {
  it('takes feature names the server takes', () => {
    expect(featureNameProblem('invoice-qr')).toBeNull()
    expect(featureNameProblem('qr_2')).toBeNull()
    for (const bad of ['', 'Invoice', '-qr', '_qr', 'a b', 'qr/x', '../x', 'a'.repeat(41), 'qr;rm']) {
      expect(featureNameProblem(bad), bad).not.toBeNull()
    }
  })

  it('refuses branch names that look like options or leave the ref rules', () => {
    for (const good of ['main', '19.0', 'feature/invoice-qr', 'dev/a_b.c']) expect(branchProblem(good), good).toBeNull()
    for (const bad of ['', '--force', '-D', 'a..b', '../x', 'x/', '/x', 'x.lock', 'a//b', '.hidden', 'x/.y', 'a b', 'a~1', 'a^', 'a:b', 'x.', 'é']) {
      expect(branchProblem(bad), bad).not.toBeNull()
    }
    expect(branchProblem('a'.repeat(201))).toMatch(/at most 200/)
  })
})

describe('states', () => {
  it('reads the merged state over every repository', () => {
    expect(mergedState({ repo_states: [repo({ merged: true })] })).toEqual({ label: 'Merged', tone: 'ok' })
    expect(mergedState({ repo_states: [repo({ merged: true }), repo({ merged: false })] }).label).toBe('Not merged')
    expect(mergedState({ repo_states: [repo({ branch_exists: false, merged: null })] }).label).toBe('Branch gone')
    // A repository where the branch is gone does not hide the others.
    expect(mergedState({ repo_states: [repo({ branch_exists: false, merged: null }), repo({ merged: true })] }).label).toBe(
      'Merged',
    )
    expect(mergedState({ repo_states: [repo({ merged: null })] }).label).toBe('Unknown')
    expect(mergedState({ repo_states: [], problem: 'git failed' })).toEqual({ label: "Can't read", tone: 'bad' })
  })

  it('names the current feature and the branches checked out', () => {
    const list = featureList([featureInfo('qr', { current: true })], { current: 'qr' })
    expect(currentFeature(list)?.name).toBe('qr')
    expect(currentFeature(featureList([], { current: 'gone' }))).toBeUndefined()
    expect(checkedOut(list)).toEqual(['main'])
    const detached = featureList()
    const first = detached.repos.repos[0]
    if (!first) throw new Error('fixture without a repository')
    detached.repos.repos.push({ ...first, root: '/b', branch: null, commit: 'abc1234' }, { ...first, root: '/c' })
    expect(checkedOut(detached)).toEqual(['main', 'detached at abc1234'])
    expect(hasFeatureSupport(featureList())).toBe(true)
    expect(hasFeatureSupport({ features: [], repos: { problems: [], repos: [] } })).toBe(false)
  })

  it('puts git status codes and repository roots in words', () => {
    expect(['??', ' M', 'M ', 'A ', ' D', 'R ', 'UU'].map((code) => dirtyLabel({ code }))).toEqual([
      'untracked',
      'modified',
      'modified',
      'added',
      'deleted',
      'renamed',
      'conflict',
    ])
    expect(repoName('/home/dev/work/shop/addons')).toBe('…/shop/addons')
    expect(repoName('/addons')).toBe('/addons')
  })
})

describe('switch', () => {
  it('says which modules are updated', () => {
    expect(updateText([])).toMatch(/nothing is updated/)
    expect(updateText(['all'])).toMatch(/-u all/)
    expect(updateText(['sale_x', 'stock_y'])).toBe('Updated with -u: sale_x, stock_y')
  })

  it('blocks a switch only where dirty work meets a pending stash', () => {
    const preview = (pending: boolean, dirty: number) => ({
      repos: [{ repo: '/w/a', from: 'main', dirty: [], dirty_total: dirty, stash_pending: pending, stash_waiting: false }],
    })
    expect(previewBlocker(preview(false, 3))).toBeNull()
    expect(previewBlocker(preview(true, 0))).toBeNull()
    expect(previewBlocker(preview(true, 1))).toMatch(/earlier stash of \/w\/a \(main\)/)
  })

  it('follows the steps of the project’s feature job', () => {
    const job = featureJob(4, {
      steps: [
        { job: 'switch_feature', event: 'step', step: 'check' },
        { job: 'switch_feature', event: 'output', line: 'x' },
        { job: 'switch_feature', event: 'step', step: 'switch_branches' },
      ],
    })
    expect(featureJobStep(job)).toBe('Switching branches')
    expect(featureJobStep(featureJob(5))).toBeNull()
    const jobs = [featureJob(1, { state: 'succeeded' }), featureJob(2, { project: 'crm' }), job]
    expect(runningFeatureJob(jobs, 'shop')?.id).toBe(4)
    expect(runningFeatureJob([featureJob(9, { kind: 'test_run' } as never)], 'shop')).toBeUndefined()
  })

  it('sums up a finished switch', () => {
    const job = featureJob(1, {
      state: 'succeeded',
      result: {
        kind: 'switch_feature',
        outcome: {
          to: 'qr',
          from: null,
          branch: 'feature/qr',
          updated: ['sale_x'],
          repos: [{ repo: '/w/shop/addons', from: 'main', stashed: 'abc', restored: null }],
          snapshot: 'shop_main__snap_1',
          started: ['main'],
          stopped: ['main'],
        },
      },
    })
    expect(switchSummary(job)).toEqual([
      'Now on feature qr (feature/qr).',
      'Updated: sale_x.',
      'Your work on main in …/shop/addons was stashed; it comes back when you switch back.',
      'Snapshot taken: shop_main__snap_1.',
      'Started: main.',
    ])
    expect(switchSummary(featureJob(2))).toEqual([])
  })
})

describe('FeatureStore', () => {
  it('reads a list, keeps it while reading again, and keeps a failure', async () => {
    const list = featureList([featureInfo('qr')])
    const { fetcher } = routedFetch({ 'GET /projects/shop/features': [200, list] })
    const store = new FeatureStore(new ApiClient(fetcher), new JobsStore())
    expect(store.list('shop')).toBeUndefined()
    await store.load('shop')
    expect(store.list('shop')?.features[0]?.name).toBe('qr')
    const again = store.load('shop')
    expect(store.lists.shop?.status).toBe('ready')
    await again

    const { fetcher: odd } = routedFetch({ 'GET /projects/shop/features': [200, [{ name: 'shop' }]] })
    const confused = new FeatureStore(new ApiClient(odd), new JobsStore())
    await confused.load('shop')
    expect(confused.lists.shop?.status).toBe('error')

    await store.load('nope')
    const failed = store.lists.nope
    expect(failed?.status === 'error' && failed.failure instanceof ApiRequestError && failed.failure.code).toBe('not_found')
  })

  it('starts a job, then reads the list again once it ends', async () => {
    const jobs = new JobsStore()
    const { fetcher, calls } = routedFetch({
      'GET /projects/shop/features': [200, featureList()],
      'POST /projects/shop/features/switch': [202, featureJob(7)],
    })
    const store = new FeatureStore(new ApiClient(fetcher), jobs)
    const started = await store.switch('shop', { to: 'qr', stash: true, snapshot: false })
    expect(isJob(started)).toBe(true)
    expect(calls.at(-1)).toMatchObject({ method: 'POST', body: { to: 'qr', stash: true, snapshot: false } })
    expect(store.active('shop')?.id).toBe(7)
    const reads = () => calls.filter((call) => call.method === 'GET').length
    expect(reads()).toBe(0)
    const ended = store.follow('shop', 7)
    jobs.upsert(featureJob(7, { state: 'succeeded' }))
    expect((await ended)?.state).toBe('succeeded')
    expect(reads()).toBe(1)
    expect(store.active('shop')).toBeUndefined()
  })

  it('hands back a refusal instead of a job', async () => {
    const { fetcher } = routedFetch({
      'POST /projects/shop/features': [409, { error: 'feature_exists', message: 'Feature qr exists.' }],
    })
    const store = new FeatureStore(new ApiClient(fetcher), new JobsStore())
    const answer = await store.create('shop', { name: 'qr', base: 'main' })
    expect(isJob(answer)).toBe(false)
    expect(answer instanceof ApiRequestError && answer.code).toBe('feature_exists')
    expect(store.starting).toBe(false)
  })
})

describe('FeatureDialogs', () => {
  it('opens one switch dialog at a time', () => {
    const dialogs = new FeatureDialogs()
    dialogs.showSwitch('shop', 'qr')
    expect(dialogs.target).toEqual({ project: 'shop', to: 'qr' })
    dialogs.showSwitch('shop', null)
    expect(dialogs.target).toEqual({ project: 'shop', to: null })
    dialogs.hide()
    expect(dialogs.target).toBeNull()
  })
})
