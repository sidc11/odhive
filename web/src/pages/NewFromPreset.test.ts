import { fireEvent, render, screen, waitFor } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import type { ImportReview, Job } from '../lib/api'
import { ApiClient } from '../lib/api/client'
import { JobsStore } from '../lib/jobs.svelte'
import { MAX_PRESET_BYTES, PresetImport } from '../lib/preset/presetImport.svelte'
import { routedFetch } from '../test-fixtures'
import NewFromPreset from './NewFromPreset.svelte'

const PRESET = `format = 1
name = "teamshop"
description = "<img src=x onerror=alert(1)>"

[odoo]
version = "19.0"
`

const FINGERPRINT = 'f'.repeat(64)

function review(extra: Partial<ImportReview> = {}): ImportReview {
  return {
    name: 'teamshop',
    description: '<img src=x onerror=alert(1)>',
    odoo_version: '19.0',
    edition: 'community',
    odoo_run: 'native',
    postgres_run: 'local',
    fingerprint: FINGERPRINT,
    blockers: [],
    steps: [
      { kind: 'create_project', name: 'teamshop', folder: '/home/bob/OdHive/projects/teamshop', community: 'odoo-19.0' },
      {
        kind: 'clone_repo',
        name: 'web',
        url: 'https://github.com/OCA/web.git',
        branch: '19.0',
        folder: '/home/bob/OdHive/projects/teamshop/repos/web',
      },
      { kind: 'python_env', python: null },
      { kind: 'install_packages' },
    ],
    ...extra,
  } as ImportReview
}

function importJob(state: Job['state'], steps: Job['steps'] = [], extra: Partial<Job> = {}): Job {
  return {
    id: 4,
    kind: 'import_preset',
    project: 'teamshop',
    state,
    started_at: 1,
    steps,
    output: [],
    output_dropped: 0,
    ...extra,
  } as Job
}

const CLONED: Job['steps'] = [
  { job: 'import_preset', step: 'cloning', name: 'web', url: 'https://github.com/OCA/web.git', branch: '19.0' },
  { job: 'import_preset', step: 'cloned', name: 'web' },
  { job: 'import_preset', step: 'project_created', name: 'teamshop', folder: '/home/bob/OdHive/projects/teamshop' },
] as Job['steps']

function setup(routes: Record<string, [number, unknown?]> = {}, from?: { project: string; repo: number }) {
  const { fetcher, calls } = routedFetch({
    'POST /presets/review': [200, review()],
    'POST /presets/import': [202, importJob('running')],
    'GET /projects': [200, []],
    'POST /jobs/4/cancel': [200, importJob('running')],
    ...routes,
  })
  const api = new ApiClient(fetcher)
  const jobs = new JobsStore()
  let loads = 0
  const flow = new PresetImport(api, jobs, {
    load: async () => {
      loads += 1
    },
  })
  render(NewFromPreset, from ? { flow, from, source: api } : { flow })
  return { calls, jobs, flow, loads: () => loads }
}

const posts = <T extends { method: string; path: string }>(calls: T[], path: string): T[] =>
  calls.filter((call) => call.method === 'POST' && call.path === path)

async function paste(text = PRESET, name = ''): Promise<void> {
  await fireEvent.input(screen.getByLabelText('Or paste it'), { target: { value: text } })
  if (name) await fireEvent.input(screen.getByLabelText('Project name'), { target: { value: name } })
}

async function reviewIt(): Promise<void> {
  await fireEvent.click(screen.getByRole('button', { name: 'Review' }))
  await screen.findByTestId('preset-review')
}

describe('NewFromPreset', () => {
  it('asks for a preset before reviewing, and sends nothing', async () => {
    const { calls } = setup()
    await fireEvent.click(screen.getByRole('button', { name: 'Review' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Paste a preset or choose its file first.')
    expect(calls.filter((call) => call.method === 'POST')).toEqual([])
  })

  it('reviews the pasted text and imports only after the confirm', async () => {
    const { calls, jobs, loads } = setup()
    await paste(PRESET, 'myshop')
    await reviewIt()
    expect(posts(calls, '/presets/review').map((call) => call.body)).toEqual([{ content: PRESET, name: 'myshop' }])
    // The review is on screen; nothing was imported yet.
    expect(screen.getByText(/Clone https:\/\/github.com\/OCA\/web.git \(branch 19.0\)/)).toBeInTheDocument()
    expect(posts(calls, '/presets/import')).toEqual([])
    // The description is text, never HTML.
    expect(document.querySelector('img')).toBeNull()

    await fireEvent.click(screen.getByRole('button', { name: 'Import' }))
    await screen.findByRole('heading', { name: 'Importing teamshop' })
    expect(posts(calls, '/presets/import').map((call) => call.body)).toEqual([
      { content: PRESET, name: 'myshop', fingerprint: FINGERPRINT, setup: true },
    ])

    jobs.upsert(importJob('running', CLONED))
    await screen.findByText('Cloned web')
    expect(screen.getByText('Project teamshop created in /home/bob/OdHive/projects/teamshop')).toBeInTheDocument()

    jobs.upsert(
      importJob('succeeded', CLONED, {
        result: {
          kind: 'import_preset',
          imported: { project: 'myshop', folder: '/home/bob/OdHive/projects/myshop', repos: ['web'] },
        },
      } as Partial<Job>),
    )
    await screen.findByRole('heading', { name: 'teamshop is ready' })
    expect(screen.getByRole('button', { name: 'Open project' })).toBeInTheDocument()
    expect(loads()).toBe(1)
  })

  it('uses the preset name when none is given and can skip the setup', async () => {
    const { calls } = setup()
    await paste()
    await reviewIt()
    await fireEvent.click(screen.getByRole('checkbox'))
    await fireEvent.click(screen.getByRole('button', { name: 'Import' }))
    await screen.findByRole('heading', { name: 'Importing teamshop' })
    expect(posts(calls, '/presets/review')[0]?.body).toEqual({ content: PRESET, name: null })
    expect(posts(calls, '/presets/import')[0]?.body).toEqual({
      content: PRESET,
      name: null,
      fingerprint: FINGERPRINT,
      setup: false,
    })
  })

  it('cannot import while the review has blockers', async () => {
    const { calls } = setup({
      'POST /presets/review': [200, review({ blockers: ['register an Odoo 19.0 Community source first'] })],
    })
    await paste()
    await reviewIt()
    expect(screen.getByRole('alert')).toHaveTextContent('register an Odoo 19.0 Community source first')
    expect(screen.getByRole('button', { name: 'Import' })).toBeDisabled()
    expect(posts(calls, '/presets/import')).toEqual([])
  })

  it('shows why the service refused the preset and stays on the text', async () => {
    const { calls } = setup({
      'POST /presets/review': [422, { error: 'preset_refused', message: 'repos[0].url: file:// URLs are refused' }],
    })
    await paste()
    await fireEvent.click(screen.getByRole('button', { name: 'Review' }))
    await screen.findByText(/file:\/\/ URLs are refused/)
    expect(screen.getByLabelText('Or paste it')).toBeInTheDocument()
    expect(posts(calls, '/presets/import')).toEqual([])
  })

  it('names the failure when the import job fails, and can go back', async () => {
    const { jobs } = setup()
    await paste()
    await reviewIt()
    await fireEvent.click(screen.getByRole('button', { name: 'Import' }))
    await screen.findByRole('heading', { name: 'Importing teamshop' })
    jobs.upsert(
      importJob('failed', CLONED.slice(0, 1), {
        error: { error: 'import_failed', message: 'could not clone web: repository not found' },
      } as Partial<Job>),
    )
    await screen.findByRole('heading', { name: 'The import of teamshop stopped' })
    expect(screen.getByText(/repository not found/)).toBeInTheDocument()
    await fireEvent.click(screen.getByRole('button', { name: 'Back to the preset' }))
    expect(screen.getByLabelText('Or paste it')).toHaveValue(PRESET)
  })

  it('cancels a running import', async () => {
    const { calls } = setup()
    await paste()
    await reviewIt()
    await fireEvent.click(screen.getByRole('button', { name: 'Import' }))
    await fireEvent.click(await screen.findByRole('button', { name: 'Cancel import' }))
    await waitFor(() => expect(calls.some((call) => call.method === 'POST' && call.path === '/jobs/4/cancel')).toBe(true))
  })
})

describe('PresetImport', () => {
  function flow(routes: Record<string, [number, unknown?]> = {}) {
    const { fetcher, calls } = routedFetch({
      'POST /presets/review': [200, review()],
      'POST /presets/import': [202, importJob('running')],
      ...routes,
    })
    return { flow: new PresetImport(new ApiClient(fetcher), new JobsStore(), { load: async () => {} }), calls }
  }

  it('drops the review when the text or the name changes', async () => {
    const { flow: f, calls } = flow()
    f.content = PRESET
    await f.review()
    expect(f.phase.name).toBe('reviewed')
    f.content = `${PRESET}\n# changed`
    expect(f.phase.name).toBe('editing')
    await f.confirm()
    expect(posts(calls, '/presets/import')).toEqual([])

    await f.review()
    f.name = 'other'
    expect(f.phase.name).toBe('editing')
    await f.confirm()
    expect(posts(calls, '/presets/import')).toEqual([])
  })

  it('imports exactly the text that was reviewed', async () => {
    const { flow: f, calls } = flow()
    f.content = PRESET
    f.name = ' shop '
    await f.review()
    // Runs until the job ends; only the request matters here.
    void f.confirm()
    await waitFor(() => expect(f.phase.name).toBe('importing'))
    expect(posts(calls, '/presets/import')[0]?.body).toMatchObject({ content: PRESET, name: 'shop' })
  })

  it('refuses a file larger than a preset before reading it', async () => {
    const { flow: f } = flow()
    const big = new File(['x'.repeat(MAX_PRESET_BYTES + 1)], 'huge.toml')
    await f.readFile(big)
    expect(f.content).toBe('')
    expect(f.problem).toBe('huge.toml is larger than a preset can be (64 KiB).')
  })

  it('reads a picked file', async () => {
    const { flow: f } = flow()
    await f.readFile(new File([PRESET], 'odhive-preset.toml'))
    expect(f.content).toBe(PRESET)
    expect(f.fileName).toBe('odhive-preset.toml')
  })

  it('counts the size in UTF-8 bytes, as the service does', async () => {
    const { flow: f, calls } = flow()
    // 3 bytes each: under the limit in characters, over it in bytes.
    f.content = '€'.repeat(Math.floor(MAX_PRESET_BYTES / 3) + 1)
    expect(f.reviewProblem).toBe('This file is larger than a preset can be (64 KiB).')
    await f.review()
    expect(calls).toEqual([])
  })

  it('starts from a repository preset and still reviews before importing', async () => {
    const found = [
      {
        repo: '/home/bob/OdHive/projects/shop/shop-addons',
        repo_name: 'shop-addons',
        file: '.odhive/preset.toml',
        content: PRESET,
        preset_name: 'teamshop',
        odoo_version: '19.0',
        problem: null,
      },
    ]
    const { calls } = setup({ 'GET /projects/shop/repo-presets': [200, found] }, { project: 'shop', repo: 0 })
    await screen.findByText('Read from shop-addons/.odhive/preset.toml (project shop)')
    expect(screen.getByLabelText<HTMLTextAreaElement>('Or paste it').value).toBe(PRESET)
    // Filling the text runs nothing.
    expect(calls.filter((call) => call.method === 'POST')).toEqual([])
    await reviewIt()
    expect(posts(calls, '/presets/review').map((call) => call.body)).toEqual([{ content: PRESET, name: null }])
    expect(posts(calls, '/presets/import')).toEqual([])
  })

  it('says when the repository preset is refused', async () => {
    const refused = [
      {
        repo: '/r',
        repo_name: 'r',
        file: '.odhive/preset.toml',
        content: null,
        preset_name: null,
        odoo_version: null,
        problem: '`.odhive/preset.toml` is a symbolic link',
      },
    ]
    setup({ 'GET /projects/shop/repo-presets': [200, refused] }, { project: 'shop', repo: 0 })
    await screen.findByText(/is a symbolic link/)
    expect(screen.getByLabelText<HTMLTextAreaElement>('Or paste it').value).toBe('')
  })

  it('says when the repository preset is no longer there', async () => {
    setup({ 'GET /projects/shop/repo-presets': [200, []] }, { project: 'shop', repo: 3 })
    await screen.findByText(/no longer there/)
  })
})
