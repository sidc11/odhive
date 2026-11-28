import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { instanceView, live, project } from '../../test-fixtures'
import type { InstanceView } from '../api'
import { rememberModules } from './modules'
import UpdateModuleDialog from './UpdateModuleDialog.svelte'

const MODULES = [
  { name: 'shop_sale', custom: true },
  { name: 'sale', custom: false },
]

function setup(views: InstanceView[] = [instanceView('main')], ok = true) {
  const shop = project('shop', views)
  const api = { projectModules: vi.fn(() => Promise.resolve({ modules: MODULES })) }
  const projects = { find: vi.fn(() => shop) }
  const actions = { run: vi.fn(() => Promise.resolve(ok)), busy: vi.fn(() => undefined) }
  const onclose = vi.fn()
  render(UpdateModuleDialog, { server: { project: 'shop', instance: 'main' }, onclose, api, projects, actions })
  return { api, actions, onclose, dialog: screen.getByRole('dialog', { name: 'Update modules' }) }
}

describe('UpdateModuleDialog', () => {
  beforeEach(() => window.localStorage.clear())

  it('suggests the modules, checks the names and updates a stopped server by starting it', async () => {
    const { api, actions, onclose, dialog } = setup()
    expect(api.projectModules).toHaveBeenCalledWith('shop')
    expect(dialog).toHaveAccessibleDescription('shop')
    const field = within(dialog).getByRole('textbox', { name: 'Modules to update' })
    await vi.waitFor(() => expect(field).toHaveFocus())

    await fireEvent.click(await within(dialog).findByRole('button', { name: 'Add shop_sale' }))
    expect(field).toHaveValue('shop_sale, ')
    await fireEvent.input(field, { target: { value: 'shop_sale, nope' } })
    expect(within(dialog).getByText(/No module named nope/)).toBeInTheDocument()
    expect(field).toHaveAttribute('aria-invalid', 'true')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Start and update' }))
    expect(actions.run).not.toHaveBeenCalled()

    await fireEvent.input(field, { target: { value: 'shop_sale, sale' } })
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Start and update' }))
    expect(actions.run).toHaveBeenCalledWith('update', 'shop', 'main', ['shop_sale', 'sale'])
    await vi.waitFor(() => expect(onclose).toHaveBeenCalled())
    expect(window.localStorage.getItem('odhive.update.shop/main')).toBe('shop_sale, sale')
  })

  it('starts from the last choice, restarts a running server, and stays open when it fails', async () => {
    rememberModules('shop', 'main', 'sale')
    const running = instanceView('main', { live: live('shop', 'main', { state: 'running', pid: 2 }) })
    const { actions, onclose, dialog } = setup([running, instanceView('test')], false)
    expect(dialog).toHaveAccessibleDescription('shop · Odoo server main')
    expect(within(dialog).getByRole('textbox', { name: 'Modules to update' })).toHaveValue('sale')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Update and restart' }))
    expect(actions.run).toHaveBeenCalledWith('update', 'shop', 'main', ['sale'])
    await Promise.resolve()
    expect(onclose).not.toHaveBeenCalled()
  })

  it('asks for a module before sending anything', async () => {
    const { actions, dialog } = setup()
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Start and update' }))
    expect(within(dialog).getByText('Enter at least one module.')).toBeInTheDocument()
    expect(actions.run).not.toHaveBeenCalled()
  })
})
