import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { containersState, pgContainer, routedFetch } from '../../test-fixtures'
import { ApiClient } from '../api/client'
import { JobsStore } from '../jobs.svelte'
import { ContainersStore } from './containers.svelte'
import ContainersPanel from './ContainersPanel.svelte'

function renderPanel(routes: Parameters<typeof routedFetch>[0]) {
  const { fetcher, calls } = routedFetch(routes)
  const store = new ContainersStore(new ApiClient(fetcher), new JobsStore())
  const onswitch = vi.fn()
  render(ContainersPanel, { store, onswitch })
  return { store, calls, onswitch }
}

const USED = pgContainer({ state: 'running', running: true, projects: ['shop'] })

describe('ContainersPanel', () => {
  it('is off by default and turns on on request only', async () => {
    const { calls, onswitch } = renderPanel({
      'GET /containers': [200, containersState()],
      'PUT /containers/settings': [200, containersState(true, [])],
    })
    expect(await screen.findByText('Off. Projects use PostgreSQL on this machine.')).toBeInTheDocument()
    expect(screen.getByText(/access to Docker's socket is as powerful as root/)).toBeInTheDocument()
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(['GET /containers'])

    await fireEvent.click(screen.getByRole('button', { name: 'Turn on' }))
    expect(await screen.findByText(/No PostgreSQL containers yet/)).toBeInTheDocument()
    expect(calls.at(-1)).toMatchObject({ method: 'PUT', path: '/containers/settings', body: { enabled: true } })
    expect(onswitch).toHaveBeenCalledOnce()
    expect(screen.getByTestId('engine')).toHaveTextContent('Using Podman 5.3.1 (rootless).')
  })

  it('lists containers with state, version, port, size and projects', async () => {
    renderPanel({
      'GET /containers': [200, containersState(true, [USED, pgContainer({ name: 'old', major: 15, size: null })])],
    })
    const rows = await screen.findAllByTestId('container-row')
    expect(rows).toHaveLength(2)
    expect(rows[0]).toHaveTextContent('pg17')
    expect(rows[0]).toHaveTextContent('Running')
    expect(rows[0]).toHaveTextContent('PostgreSQL 17 · 127.0.0.1:15432 · 50 MiB')
    expect(within(rows[0] as HTMLElement).getByRole('link', { name: 'shop' })).toHaveAttribute('href', '/projects/shop')
    expect(within(rows[0] as HTMLElement).getByRole('button', { name: 'Stop' })).toBeInTheDocument()
    expect(rows[1]).toHaveTextContent('Stopped')
    expect(rows[1]).toHaveTextContent('No project uses it.')
    expect(within(rows[1] as HTMLElement).getByRole('button', { name: 'Start' })).toBeInTheDocument()
  })

  it('shows why the engine cannot be used', async () => {
    const state = containersState(true)
    state.problem = { error: 'engine_unavailable', message: 'no Docker or Podman socket found' }
    renderPanel({ 'GET /containers': [200, state] })
    expect(await screen.findByText("OdHive can't reach Docker or Podman.")).toBeInTheDocument()
    expect(screen.queryByRole('form', { name: 'New PostgreSQL container' })).toBeNull()
  })

  it('creates a container with the chosen version', async () => {
    const { calls } = renderPanel({
      'GET /containers': [200, containersState(true, [])],
      'POST /containers': [422, { error: 'invalid_container', message: 'port 15432 is in use' }],
    })
    const name = await screen.findByLabelText('New container')
    await fireEvent.click(screen.getByRole('button', { name: 'Create' }))
    expect(screen.getByText('Enter a name.')).toBeInTheDocument()
    expect(calls.filter((c) => c.method === 'POST')).toHaveLength(0)
    await fireEvent.input(name, { target: { value: 'pg16' } })
    await fireEvent.change(screen.getByLabelText('Version'), { target: { value: '16' } })
    await fireEvent.click(screen.getByRole('button', { name: 'Create' }))
    await vi.waitFor(() => expect(calls.at(-1)).toMatchObject({ method: 'POST', path: '/containers', body: { name: 'pg16', major: 16 } }))
    expect(await screen.findByText('port 15432 is in use')).toBeInTheDocument()
  })

  it('removes with the data only after the name is typed, offering a backup first', async () => {
    const { calls } = renderPanel({
      'GET /containers': [200, containersState(true, [USED])],
      'DELETE /containers/pg17': [200, { name: 'pg17', data_kept: false }],
    })
    await fireEvent.click(await screen.findByRole('button', { name: 'Remove pg17' }))
    const dialog = screen.getByTestId('remove-container-dialog')
    const keep = within(dialog).getByRole('checkbox', { name: /Keep the data/ })
    expect(keep).toBeChecked()
    expect(within(dialog).getByRole('button', { name: 'Remove, keep the data' })).toBeEnabled()

    await fireEvent.click(keep)
    expect(within(dialog).getByTestId('remove-data-warning')).toHaveTextContent('cannot be undone')
    expect(within(dialog).getByRole('link', { name: 'Back up the databases of shop' })).toHaveAttribute(
      'href',
      '/projects/shop/databases',
    )
    const remove = within(dialog).getByRole('button', { name: 'Remove with the data' })
    expect(remove).toBeDisabled()
    await fireEvent.input(within(dialog).getByLabelText(/to confirm/), { target: { value: 'pg1' } })
    expect(remove).toBeDisabled()
    await fireEvent.input(within(dialog).getByLabelText(/to confirm/), { target: { value: 'pg17' } })
    expect(remove).toBeEnabled()
    await fireEvent.click(remove)
    await vi.waitFor(() => expect(screen.queryByTestId('remove-container-dialog')).toBeNull())
    expect(calls.at(-1)).toMatchObject({ method: 'DELETE', path: '/containers/pg17', body: { keep_data: false, confirm: 'pg17' } })
    expect(screen.queryAllByTestId('container-row')).toHaveLength(0)
  })
})
