import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { odooContainersState, odooProject, routedFetch } from '../../test-fixtures'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { OdooContainersStore } from './odoo-containers.svelte'
import OdooContainersPanel from './OdooContainersPanel.svelte'

function renderPanel(routes: Parameters<typeof routedFetch>[0]) {
  const { fetcher, calls } = routedFetch(routes)
  const jobs = new JobsStore()
  const store = new OdooContainersStore(new ApiClient(fetcher), jobs)
  render(OdooContainersPanel, { store })
  return { store, calls, jobs }
}

const TOOL = {
  name: 'odhive-odoo-shop-tool',
  instance: null,
  state: 'exited',
  running: false,
  http_port: null,
  loopback_only: true,
}

describe('OdooContainersPanel', () => {
  it('shows nothing while containers are off', async () => {
    const { calls, store } = renderPanel({
      'GET /odoo-containers': [200, odooContainersState()],
    })
    await vi.waitFor(() => expect(store.state.status).toBe('ready'))
    expect(screen.queryByTestId('odoo-containers-panel')).toBeNull()
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(['GET /odoo-containers'])
  })

  it('lists projects with Odoo, Python, venv size and containers', async () => {
    const shop = odooProject({
      containers: [...odooProject().containers, TOOL],
    })
    const old = odooProject({
      project: 'old',
      registered: false,
      in_container: false,
      containers: [],
      venv_size: null,
    })
    const native = odooProject({
      project: 'crm',
      in_container: false,
      containers: [],
      venv: null,
      venv_size: null,
    })
    renderPanel({
      'GET /odoo-containers': [200, odooContainersState(true, [shop, old, native])],
    })
    const rows = await screen.findAllByTestId('odoo-container-row')
    expect(rows).toHaveLength(3)
    const [first, second, third] = rows as [HTMLElement, HTMLElement, HTMLElement]
    expect(within(first).getByRole('link', { name: 'shop' })).toHaveAttribute('href', '/projects/shop')
    expect(first).toHaveTextContent('Odoo 19 · Python 3.12 · packages 300 MiB')
    expect(within(first).getByTestId('odoo-container-list')).toHaveTextContent('main running 127.0.0.1:8069, tool stopped')
    expect(
      within(first).getByRole('button', {
        name: 'Rebuild the Odoo container of shop',
      }),
    ).toBeEnabled()
    expect(second).toHaveTextContent('(not a project any more)')
    expect(second).toHaveTextContent('packages installed')
    expect(within(second).queryByRole('link')).toBeNull()
    expect(within(second).queryByRole('button', { name: /Rebuild/ })).toBeNull()
    expect(
      within(second).getByRole('button', {
        name: 'Remove the Odoo containers of old',
      }),
    ).toBeEnabled()
    expect(third).toHaveTextContent('(runs on this machine now)')
    expect(third).toHaveTextContent('not set up yet')
    expect(
      within(third).getByRole('button', {
        name: 'Remove the Odoo containers of crm',
      }),
    ).toBeDisabled()
  })

  it('flags a container published beyond loopback', async () => {
    const shop = odooProject({
      containers: [{ ...TOOL, loopback_only: false }],
    })
    renderPanel({
      'GET /odoo-containers': [200, odooContainersState(true, [shop])],
    })
    expect(await screen.findByText(/publishes a port beyond this computer/)).toBeInTheDocument()
  })

  it('shows why the engine cannot be used', async () => {
    const state = odooContainersState(true)
    state.problem = {
      error: 'engine_unavailable',
      message: 'no Docker or Podman socket found',
    }
    renderPanel({ 'GET /odoo-containers': [200, state] })
    expect(await screen.findByText("OdHive can't reach Docker or Podman.")).toBeInTheDocument()
  })

  it('removes after a confirm and shows a refusal in the dialog', async () => {
    const { calls } = renderPanel({
      'GET /odoo-containers': [200, odooContainersState(true, [odooProject()])],
      'DELETE /odoo-containers/shop': [409, { error: 'odoo_container_in_use', message: 'stop shop/main first' }],
    })
    await fireEvent.click(
      await screen.findByRole('button', {
        name: 'Remove the Odoo containers of shop',
      }),
    )
    const dialog = screen.getByTestId('odoo-container-dialog')
    expect(dialog).toHaveTextContent('odhive-odoo-shop-venv')
    expect(dialog).toHaveTextContent('its next setup installs the packages again')
    expect(calls.filter((c) => c.method === 'DELETE')).toHaveLength(0)
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Remove' }))
    expect(await within(dialog).findByText('An Odoo server of this project is running.')).toBeInTheDocument()
    expect(calls.at(-1)).toMatchObject({
      method: 'DELETE',
      path: '/odoo-containers/shop',
    })
  })

  it('rebuilds after a confirm and closes when the job is done', async () => {
    const job = {
      id: 4,
      kind: 'setup',
      name: 'shop',
      state: 'running',
      started_at: 1,
      steps: [],
      output: [],
      output_dropped: 0,
    }
    const { calls, jobs } = renderPanel({
      'GET /odoo-containers': [200, odooContainersState(true, [odooProject()])],
      'POST /odoo-containers/shop/rebuild': [202, job],
    })
    await fireEvent.click(
      await screen.findByRole('button', {
        name: 'Rebuild the Odoo container of shop',
      }),
    )
    const dialog = screen.getByTestId('odoo-container-dialog')
    expect(dialog).toHaveTextContent('without the cache')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Rebuild' }))
    expect(await within(dialog).findByRole('button', { name: 'Rebuilding…' })).toBeDisabled()
    expect(calls.at(-1)).toMatchObject({
      method: 'POST',
      path: '/odoo-containers/shop/rebuild',
    })
    await vi.waitFor(() => expect(jobs.get(4)).toBeDefined())
    jobs.upsert({ ...job, state: 'succeeded' } as never)
    await vi.waitFor(() => expect(screen.queryByTestId('odoo-container-dialog')).toBeNull())
  })
})
