import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { Job, PythonList, SourceEntry } from '../lib/api'
import { ApiClient } from '../lib/api/client'
import { EnvironmentStore } from '../lib/environment.svelte'
import { JobsStore } from '../lib/jobs.svelte'
import { ProjectsStore } from '../lib/projects.svelte'
import { ProjectWizard } from '../lib/wizard/wizard.svelte'
import { advancedStore, containersState, envReport, pgContainer, project, routedFetch } from '../test-fixtures'
import NewProject from './NewProject.svelte'

const C19: SourceEntry = { id: 'odoo-19.0', edition: 'community', odoo_version: '19.0', path: '/src/odoo-19.0' }
const PYTHONS: PythonList = {
  support: { min: [3, 10], max: [3, 14] },
  recommended: '/usr/bin/python3.12',
  interpreters: [
    { path: '/usr/bin/python3.12', version: '3.12.4', implementation: 'cpython', free_threaded: false, standard: true, compat: 'supported' },
    { path: '/usr/bin/python3.8', version: '3.8.10', implementation: 'cpython', free_threaded: false, standard: true, compat: 'too_old' },
  ],
}

function setupJob(state: Job['state']): Job {
  return { id: 9, kind: 'setup', project: 'shop', state, started_at: 1, steps: [], output: ['Installed 42 packages'], output_dropped: 0 } as Job
}

function renderWizard(environment = envReport(), containers = containersState()) {
  const advanced = advancedStore()
  const { fetcher, calls } = routedFetch({
    'GET /containers': [200, containers],
    'GET /environment': [200, environment],
    'GET /projects': [200, []],
    'GET /sources': [200, [C19]],
    'GET /pythons?source=odoo-19.0': [200, PYTHONS],
    'POST /projects': [201, project('shop', [], { has_venv: false })],
    'POST /projects/shop/setup': [202, setupJob('running')],
  })
  const api = new ApiClient(fetcher)
  const jobs = new JobsStore()
  const wizard = new ProjectWizard(api, jobs, new ProjectsStore(api))
  render(NewProject, { wizard, environment: new EnvironmentStore(api), advanced })
  return { calls, jobs, wizard }
}

const next = () => fireEvent.click(screen.getByRole('button', { name: 'Next' }))
const stepHeading = () => screen.getByRole('heading', { level: 2 })

describe('NewProject', () => {
  it('asks where PostgreSQL runs only when containers are on', async () => {
    const { calls } = renderWizard(envReport(), containersState(true, [pgContainer()]))
    await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    await next()
    await next()
    const choice = within(await screen.findByTestId('wizard-postgres'))
    expect(choice.getByRole('radio', { name: /On this machine/ })).toBeChecked()
    await fireEvent.click(choice.getByRole('radio', { name: /OdHive container pg17/ }))
    expect(choice.getByText('PostgreSQL 17 · port 15432 · started when the project needs it')).toBeInTheDocument()
    expect(within(screen.getByTestId('wizard-summary')).getByText('OdHive container pg17')).toBeInTheDocument()
    await fireEvent.input(screen.getByLabelText('Project name'), { target: { value: 'shop' } })
    await fireEvent.click(screen.getByRole('button', { name: 'Create project' }))
    await vi.waitFor(() =>
      expect(calls.find((c) => c.method === 'POST' && c.path === '/projects')?.body).toMatchObject({ postgres_container: 'pg17' }),
    )
  })

  it('asks where Odoo runs when containers are on and sends the choice', async () => {
    const { calls } = renderWizard(envReport(), containersState(true))
    await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    await next()
    await next()
    const choice = within(await screen.findByTestId('wizard-odoo-runtime'))
    expect(choice.getByRole('radio', { name: /On this machine/ })).toBeChecked()
    await fireEvent.click(choice.getByRole('radio', { name: /In a container \(Python 3\.12\)/ }))
    expect(within(screen.getByTestId('wizard-summary')).getByText(/In a container · Python 3\.12/)).toBeInTheDocument()
    await fireEvent.input(screen.getByLabelText('Project name'), { target: { value: 'shop' } })
    await fireEvent.click(screen.getByRole('button', { name: 'Create project' }))
    await vi.waitFor(() =>
      expect(calls.find((c) => c.method === 'POST' && c.path === '/projects')?.body).toMatchObject({
        odoo_container: true,
        python: null,
      }),
    )
  })

  it('leaves the PostgreSQL question out while containers are off', async () => {
    renderWizard()
    await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    await next()
    await next()
    await screen.findByLabelText('Project name')
    expect(screen.queryByTestId('wizard-postgres')).toBeNull()
    expect(screen.queryByTestId('wizard-odoo-runtime')).toBeNull()
    expect(within(screen.getByTestId('wizard-summary')).getByText('On this machine')).toBeInTheDocument()
  })

  it('walks through the three steps and creates and sets up the project', async () => {
    const { calls, jobs } = renderWizard()
    expect(stepHeading()).toHaveTextContent('Step 1 of 3 · Odoo')
    const source = await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    expect(source).toBeChecked()
    expect(screen.getByRole('radio', { name: /Community only/ })).toBeChecked()
    await next()

    expect(stepHeading()).toHaveTextContent('Step 2 of 3 · Your modules')
    await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }))
    await fireEvent.input(screen.getByLabelText('Module folder 1'), { target: { value: '/home/dev/addons' } })
    await next()

    expect(stepHeading()).toHaveTextContent('Step 3 of 3 · Name & create')
    // A problem is shown only after trying to go on.
    expect(screen.queryByRole('alert')).toBeNull()
    await fireEvent.click(screen.getByRole('button', { name: 'Create project' }))
    expect(screen.getByRole('alert')).toHaveTextContent('Enter a name.')
    await fireEvent.input(screen.getByLabelText('Project name'), { target: { value: 'shop' } })

    // The defaults are said, not asked.
    const summary = within(screen.getByTestId('wizard-summary'))
    expect(summary.getByText('shop_main')).toBeInTheDocument()
    expect(summary.getByText('8069, or the next free one')).toBeInTheDocument()
    expect(screen.queryByLabelText('Port')).toBeNull()
    expect(screen.getByRole('switch', { name: 'Change these defaults' })).toHaveAttribute('aria-checked', 'false')

    await fireEvent.click(screen.getByRole('button', { name: 'Create project' }))
    expect(await screen.findByRole('heading', { name: 'Setting up shop' })).toBeInTheDocument()
    expect(calls.find((c) => c.method === 'POST' && c.path === '/projects')?.body).toEqual({
      name: 'shop',
      community: 'odoo-19.0',
      enterprise: null,
      addons_paths: ['/home/dev/addons'],
      python: null,
      instance: { id: 'main', db: null, http_port: null },
      catch_mail: true,
      postgres_container: null,
      odoo_container: false,
    })
    expect(within(screen.getByRole('list', { name: 'Setup steps' })).getAllByRole('listitem')).toHaveLength(3)

    jobs.upsert(setupJob('succeeded'))
    expect(await screen.findByRole('heading', { name: 'shop is ready' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Open project' })).toBeInTheDocument()
  })

  it('changes Python, port and database behind the switch', async () => {
    const { calls } = renderWizard()
    await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    await next()
    await next()
    await fireEvent.input(screen.getByLabelText('Project name'), { target: { value: 'shop' } })
    await fireEvent.click(screen.getByRole('switch', { name: 'Change these defaults' }))

    expect(await screen.findByRole('radio', { name: /Automatic/ })).toBeChecked()
    expect(screen.getByRole('radio', { name: /3\.8\.10/ })).toBeDisabled()
    await fireEvent.click(screen.getByRole('radio', { name: /^Python 3\.12\.4/ }))
    await fireEvent.input(screen.getByLabelText('Port'), { target: { value: '8070' } })
    await fireEvent.click(screen.getByRole('checkbox', { name: /Catch the project's mail/ }))
    expect(screen.getByLabelText('Database')).toHaveAttribute('placeholder', 'shop_main')
    await fireEvent.click(screen.getByRole('button', { name: 'Create project' }))

    await screen.findByRole('heading', { name: 'Setting up shop' })
    expect(calls.find((c) => c.method === 'POST' && c.path === '/projects')?.body).toMatchObject({
      python: '/usr/bin/python3.12',
      instance: { id: 'main', db: null, http_port: 8070 },
      catch_mail: false,
      postgres_container: null,
    })
  })

  it('opens the switch when a field behind it is wrong', async () => {
    const { wizard } = renderWizard()
    await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    await next()
    await next()
    wizard.name = 'shop'
    wizard.httpPort = '80'
    await fireEvent.click(screen.getByRole('button', { name: 'Create project' }))
    expect(screen.getByRole('alert')).toHaveTextContent(/port/)
    expect(screen.getByRole('switch', { name: 'Change these defaults' })).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByLabelText('Port')).toHaveValue('80')
  })

  it('lets finished steps be revisited from the step list', async () => {
    renderWizard()
    await screen.findByRole('radio', { name: /Odoo 19\.0/ })
    await next()
    const steps = within(screen.getByRole('navigation', { name: 'Wizard steps' }))
    expect(steps.getByRole('button', { name: /Name & create/ })).toBeDisabled()
    await fireEvent.click(steps.getByRole('button', { name: /Odoo/ }))
    expect(stepHeading()).toHaveTextContent('Odoo')
    expect(steps.getByRole('button', { name: /Odoo/ })).toHaveAttribute('aria-current', 'step')
  })

  it('warns up front when the machine cannot run Odoo', async () => {
    renderWizard(
      envReport({
        postgresql: { status: 'error', summary: 'PostgreSQL is not reachable' },
        wkhtmltopdf: { status: 'warning', summary: 'Not installed' },
      }),
    )
    const banner = await screen.findByRole('region', { name: 'This machine is not ready for Odoo yet' })
    expect(within(banner).getByRole('listitem')).toHaveTextContent('PostgreSQL: PostgreSQL is not reachable')
    expect(within(banner).getByRole('link', { name: 'See how to fix it' })).toHaveAttribute('href', '/environment')
  })

  it('shows no pre-check banner when nothing blocks', async () => {
    const { calls } = renderWizard(envReport({ wkhtmltopdf: { status: 'warning' } }))
    await vi.waitFor(() => expect(calls.some((c) => c.path === '/environment')).toBe(true))
    await Promise.resolve()
    expect(screen.queryByRole('region', { name: /not ready/ })).toBeNull()
  })
})
