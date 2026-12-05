import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiClient } from '../lib/api/client'
import { ContainersStore } from '../lib/containers/containers.svelte'
import { OdooContainersStore } from '../lib/containers/odoo-containers.svelte'
import { EnvironmentStore } from '../lib/environment.svelte'
import { JobsStore } from '../lib/jobs.svelte'
import { containersState, envReport, odooContainersState, odooProject, routedFetch } from '../test-fixtures'
import Environment from './Environment.svelte'

const BROKEN = envReport({
  postgresql: {
    status: 'error',
    summary: 'PostgreSQL is not reachable',
    details: ['localhost:5432: connection refused'],
    fix: {
      text: 'Install PostgreSQL (it starts on its own) and create a role for your user.',
      commands: ['sudo apt install postgresql', 'sudo -u postgres createuser --createdb dev'],
      url: 'https://www.postgresql.org/download/',
    },
  },
  git: { status: 'ok', version: '2.47.1', location: '/usr/bin/git' },
  uv: { status: 'info', summary: 'Not installed: venvs and requirements use Python’s venv and pip' },
})

/** An Odoo containers store answering that containers are off. */
function offOdooContainers(): OdooContainersStore {
  const { fetcher } = routedFetch({ 'GET /odoo-containers': [200, odooContainersState()] })
  return new OdooContainersStore(new ApiClient(fetcher), new JobsStore())
}

/** A containers store answering that the feature is off. */
function offContainers(): ContainersStore {
  const { fetcher } = routedFetch({ 'GET /containers': [200, containersState()] })
  return new ContainersStore(new ApiClient(fetcher), new JobsStore())
}

function renderPage(report = BROKEN) {
  const { fetcher, calls } = routedFetch({ 'GET /environment': [200, report] })
  const environment = new EnvironmentStore(new ApiClient(fetcher))
  render(Environment, { environment, containers: offContainers(), odooContainers: offOdooContainers() })
  return { calls, environment }
}

/** The verdict, also announced to screen readers. */
async function announced(text: string): Promise<void> {
  await vi.waitFor(() => expect(screen.getByRole('status')).toHaveTextContent(text))
  expect(screen.getAllByText(text)).toHaveLength(2)
}

afterEach(() => vi.unstubAllGlobals())

describe('Environment', () => {
  it('offers running Odoo in a container when the Python check has options', async () => {
    renderPage(
      envReport({
        python: {
          status: 'warning',
          summary: 'No fitting Python for Odoo 20.0',
          fix: { text: 'Install a standard CPython. Or run Odoo in a container.', commands: [], url: null },
          container_options: [{ label: 'Odoo 20.0', odoo_major: 20, python: '3.13' }],
        },
        containers: { status: 'ok', summary: 'Podman 5.3.1 (rootless)' },
      }),
    )
    const py = await screen.findByRole('article', { name: /Python/ })
    const offer = within(py).getByRole('region', { name: 'Run Odoo in a container' })
    const items = within(offer).getByRole('list', { name: 'Odoo versions that can run in a container' })
    expect(within(items).getAllByRole('listitem').map((li) => li.textContent)).toEqual([
      'Odoo 20.0: Python 3.13 in the container',
    ])
    // Other checks carry no offer.
    const pg = screen.getByRole('article', { name: /PostgreSQL/ })
    expect(within(pg).queryByRole('region', { name: 'Run Odoo in a container' })).toBeNull()
  })

  it('shows no container offer without options', async () => {
    renderPage()
    await announced('1 problem needs fixing before Odoo can run.')
    expect(screen.queryByRole('region', { name: 'Run Odoo in a container' })).toBeNull()
  })

  it('runs the check on open and shows each result with its fix', async () => {
    const { calls } = renderPage()
    await announced('1 problem needs fixing before Odoo can run.')
    expect(calls).toHaveLength(1)
    expect(screen.getByText(/Commands are for apt; OdHive never runs them/)).toBeInTheDocument()

    const pg = screen.getByRole('article', { name: /PostgreSQL/ })
    expect(pg).toHaveAttribute('data-status', 'error')
    expect(within(pg).getByText('localhost:5432: connection refused')).toBeInTheDocument()
    const commands = within(pg).getByRole('list', { name: 'Commands for apt' })
    expect(within(commands).getAllByRole('listitem').map((li) => li.querySelector('code')?.textContent)).toEqual([
      'sudo apt install postgresql',
      'sudo -u postgres createuser --createdb dev',
    ])
    const more = within(pg).getByRole('link', { name: /Read more/ })
    expect(more).toHaveAttribute('href', 'https://www.postgresql.org/download/')
    expect(more).toHaveAttribute('rel', 'noopener noreferrer')

    const git = screen.getByRole('article', { name: /git/ })
    expect(within(git).getByText('2.47.1')).toBeInTheDocument()
    expect(within(git).getByText('/usr/bin/git')).toBeInTheDocument()
    expect(within(git).queryByText(/How to fix/)).toBeNull()
  })

  it('shows the container engine check, off by default and as a rootless engine', async () => {
    renderPage(
      envReport({
        containers: {
          status: 'info',
          summary: 'Off: projects use PostgreSQL on this machine',
          details: ['Turn it on with enabled = true under [containers] in config.toml.'],
        },
      }),
    )
    await announced('Everything Odoo needs is here.')
    const off = screen.getByRole('article', { name: /Docker \/ Podman/ })
    expect(off).toHaveAttribute('data-status', 'info')
    expect(within(off).getByText('Off: projects use PostgreSQL on this machine')).toBeInTheDocument()
    expect(within(off).getByText(/runs PostgreSQL in a container/)).toBeInTheDocument()
    expect(within(off).queryByText(/How to fix/)).toBeNull()
  })

  it('shows a container engine that is not running with its fix', async () => {
    renderPage(
      envReport({
        containers: {
          status: 'warning',
          summary: 'The container engine is not running',
          location: '/run/user/1000/podman/podman.sock',
          fix: {
            text: 'Start Podman and try again.',
            commands: ['systemctl --user start podman.socket'],
            url: null,
          },
        },
      }),
    )
    const engine = await screen.findByRole('article', { name: /Docker \/ Podman/ })
    expect(engine).toHaveAttribute('data-status', 'warning')
    expect(within(engine).getByText('/run/user/1000/podman/podman.sock')).toBeInTheDocument()
    expect(within(engine).getByText('systemctl --user start podman.socket')).toBeInTheDocument()
  })

  it('copies a command', async () => {
    const writeText = vi.fn(async () => {})
    vi.stubGlobal('navigator', { clipboard: { writeText } })
    renderPage()
    const button = await screen.findByRole('button', { name: 'Copy command: sudo apt install postgresql' })
    await fireEvent.click(button)
    expect(writeText).toHaveBeenCalledWith('sudo apt install postgresql')
    expect(await within(button).findByText('Copied')).toBeInTheDocument()
  })

  it('checks again on request and says when all is well', async () => {
    const { calls } = renderPage(envReport({ uv: { status: 'info' } }))
    await announced('Everything Odoo needs is here.')
    await fireEvent.click(screen.getByRole('button', { name: 'Check again' }))
    expect(calls).toHaveLength(2)
  })

  it("lists projects' Odoo containers next to PostgreSQL ones when containers are on", async () => {
    const { fetcher } = routedFetch({ 'GET /environment': [200, BROKEN] })
    const odoo = routedFetch({ 'GET /odoo-containers': [200, odooContainersState(true, [odooProject()])] })
    const pg = routedFetch({ 'GET /containers': [200, containersState(true, [])] })
    render(Environment, {
      environment: new EnvironmentStore(new ApiClient(fetcher)),
      containers: new ContainersStore(new ApiClient(pg.fetcher), new JobsStore()),
      odooContainers: new OdooContainersStore(new ApiClient(odoo.fetcher), new JobsStore()),
    })
    const panel = await screen.findByTestId('odoo-containers-panel')
    expect(within(panel).getByRole('heading', { name: 'Odoo in a container' })).toBeInTheDocument()
    expect(within(panel).getAllByTestId('odoo-container-row')).toHaveLength(1)
    expect(screen.getByTestId('containers-panel')).toBeInTheDocument()
  })

  it('shows no Odoo containers panel while containers are off', async () => {
    renderPage()
    await screen.findByText('Off. Projects use PostgreSQL on this machine.')
    expect(screen.queryByTestId('odoo-containers-panel')).toBeNull()
  })

  it('reports a failed check', async () => {
    const { fetcher } = routedFetch({ 'GET /environment': [500, { error: 'internal', message: 'config unreadable' }] })
    render(Environment, {
      environment: new EnvironmentStore(new ApiClient(fetcher)),
      containers: offContainers(),
      odooContainers: offOdooContainers(),
    })
    expect(await screen.findByRole('alert')).toHaveTextContent("Couldn't run the check: config unreadable")
  })
})
