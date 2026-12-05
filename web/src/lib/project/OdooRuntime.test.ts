import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { project } from '../../test-fixtures'
import type { Project } from '../api'
import { ApiRequestError } from '../api/client'
import OdooRuntime from './OdooRuntime.svelte'

function switched(saved: Project, extra: Record<string, unknown> = {}) {
  return {
    project: saved,
    changed: true,
    containers: [],
    venv_removed: false,
    python_cleared: null,
    engine_skipped: false,
    ...extra,
  }
}

function setup(
  shop: Project,
  options: {
    containersEnabled?: boolean
    running?: boolean
    answer?: () => Promise<unknown>
  } = {},
) {
  const switchOdooRuntime = vi.fn((name: string, container: boolean) =>
    options.answer ? options.answer() : Promise.resolve(switched({ ...shop, name, odoo_container: container })),
  )
  const onswitched = vi.fn()
  render(OdooRuntime, {
    project: shop,
    api: { switchOdooRuntime } as never,
    containersEnabled: options.containersEnabled ?? true,
    running: options.running ?? false,
    onswitched,
  })
  return { switchOdooRuntime, onswitched }
}

describe('OdooRuntime', () => {
  it('is hidden for a native project while containers are off', () => {
    setup(project('shop'), { containersEnabled: false })
    expect(screen.queryByTestId('odoo-runtime')).toBeNull()
  })

  it('is hidden when the series has no container image', () => {
    setup(project('shop', [], { container_python: null }))
    expect(screen.queryByTestId('odoo-runtime')).toBeNull()
  })

  it('switches a native project to a container and sets it up', async () => {
    const { switchOdooRuntime, onswitched } = setup(project('shop'), {
      answer: () => Promise.resolve(switched({ ...project('shop'), odoo_container: true }, { python_cleared: '3.11' })),
    })
    expect(screen.getByTestId('odoo-runtime-where')).toHaveTextContent('On this machine')
    await fireEvent.click(screen.getByRole('button', { name: 'Run in a container…' }))
    const dialog = screen.getByTestId('odoo-runtime-dialog')
    expect(dialog).toHaveTextContent('Python 3.12')
    expect(within(dialog).getByRole('checkbox', { name: /Set it up now/ })).toBeChecked()
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Run in a container' }))
    await vi.waitFor(() => expect(onswitched).toHaveBeenCalledOnce())
    expect(switchOdooRuntime).toHaveBeenCalledWith('shop', true)
    expect(onswitched.mock.calls[0]?.[1]).toBe(true)
    expect(screen.queryByTestId('odoo-runtime-dialog')).toBeNull()
    expect(screen.getByRole('status')).toHaveTextContent('Its own Python choice (3.11) was dropped')
  })

  it('switches back to this machine without a setup when unticked', async () => {
    const { switchOdooRuntime, onswitched } = setup(project('shop', [], { odoo_container: true }), {
      answer: () =>
        Promise.resolve(
          switched(project('shop'), {
            containers: ['odhive-odoo-shop-main'],
            venv_removed: true,
          }),
        ),
    })
    expect(screen.getByTestId('odoo-runtime-where')).toHaveTextContent('In a container (Python 3.12)')
    await fireEvent.click(screen.getByRole('button', { name: 'Run on this machine…' }))
    const dialog = screen.getByTestId('odoo-runtime-dialog')
    await fireEvent.click(within(dialog).getByRole('checkbox', { name: /Set it up now/ }))
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Run on this machine' }))
    await vi.waitFor(() => expect(onswitched).toHaveBeenCalledOnce())
    expect(switchOdooRuntime).toHaveBeenCalledWith('shop', false)
    expect(onswitched.mock.calls[0]?.[1]).toBe(false)
    expect(screen.getByRole('status')).toHaveTextContent('old Odoo containers were removed')
  })

  it('a container project while containers are off says so and can still go back', () => {
    setup(project('shop', [], { odoo_container: true }), {
      containersEnabled: false,
    })
    expect(screen.getByTestId('odoo-runtime')).toHaveTextContent("Containers are turned off, so this project's Odoo can't start.")
    expect(screen.getByRole('link', { name: 'Turn them on under This machine' })).toHaveAttribute('href', '/environment')
    expect(screen.getByRole('button', { name: 'Run on this machine…' })).toBeEnabled()
  })

  it('cannot switch while an Odoo server runs', () => {
    setup(project('shop'), { running: true })
    expect(screen.getByRole('button', { name: 'Run in a container…' })).toBeDisabled()
    expect(screen.getByText(/Stop the project's Odoo servers/)).toBeInTheDocument()
  })

  it('keeps the dialog open with a refusal', async () => {
    const { onswitched } = setup(project('shop'), {
      answer: () => Promise.reject(new ApiRequestError(409, 'setup_running', 'shop is being set up')),
    })
    await fireEvent.click(screen.getByRole('button', { name: 'Run in a container…' }))
    const dialog = screen.getByTestId('odoo-runtime-dialog')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Run in a container' }))
    expect(await within(dialog).findByText('OdHive is still setting up this project.')).toBeInTheDocument()
    expect(onswitched).not.toHaveBeenCalled()
  })
})
