import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { instanceView, project } from '../../test-fixtures'
import { ApiRequestError } from '../api/client'
import AddServerDialog from './AddServerDialog.svelte'

function setup(addInstance = vi.fn((name: string) => Promise.resolve(project(name)))) {
  const shop = project('shop', [instanceView('main', { db: 'shop_main' })])
  const onclose = vi.fn()
  const onadded = vi.fn()
  render(AddServerDialog, { project: shop, api: { addInstance }, onclose, onadded })
  const dialog = screen.getByRole('dialog', { name: 'Add an Odoo server' })
  return { dialog, addInstance, onclose, onadded }
}

describe('AddServerDialog', () => {
  it('adds a server with only a name; database and port follow the defaults', async () => {
    const { dialog, addInstance, onclose, onadded } = setup()
    const name = within(dialog).getByRole('textbox', { name: 'Name' })
    await vi.waitFor(() => expect(name).toHaveFocus())
    await fireEvent.input(name, { target: { value: 'test' } })
    expect(within(dialog).getByRole('textbox', { name: 'Database' })).toHaveAttribute('placeholder', 'shop_test')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Add server' }))
    await vi.waitFor(() => expect(onadded).toHaveBeenCalledOnce())
    expect(addInstance).toHaveBeenCalledWith('shop', { id: 'test' })
    expect(onclose).toHaveBeenCalledOnce()
  })

  it('checks the fields before sending', async () => {
    const { dialog, addInstance } = setup()
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Add server' }))
    const name = within(dialog).getByRole('textbox', { name: 'Name' })
    expect(name).toHaveAccessibleDescription('Enter a name.')
    expect(name).toHaveFocus()
    await fireEvent.input(name, { target: { value: 'main' } })
    expect(name).toHaveAccessibleDescription(/named “main” already/)
    await fireEvent.input(name, { target: { value: 'test' } })
    const db = within(dialog).getByRole('textbox', { name: 'Database' })
    await fireEvent.input(db, { target: { value: 'shop_main' } })
    expect(db).toHaveAccessibleDescription(/uses “shop_main”/)
    await fireEvent.input(db, { target: { value: '' } })
    const port = within(dialog).getByRole('textbox', { name: 'Port' })
    await fireEvent.input(port, { target: { value: '80' } })
    expect(port).toHaveAccessibleDescription(/from 1024 to 65535/)
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Add server' }))
    expect(addInstance).not.toHaveBeenCalled()
    await fireEvent.input(port, { target: { value: '8070' } })
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Add server' }))
    await vi.waitFor(() => expect(addInstance).toHaveBeenCalledWith('shop', { id: 'test', http_port: 8070 }))
  })

  it('explains a refusal in plain words and stays open', async () => {
    const refuse = vi.fn(() =>
      Promise.reject(new ApiRequestError(409, 'port_pinned', 'port 8070 is set for blog/main; choose another port for shop/test')),
    )
    const { dialog, onclose } = setup(refuse)
    await fireEvent.input(within(dialog).getByRole('textbox', { name: 'Name' }), { target: { value: 'test' } })
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Add server' }))
    const alert = await within(dialog).findByRole('alert')
    expect(alert).toHaveTextContent("Couldn't add it: Another Odoo server is already set to use that port.")
    expect(onclose).not.toHaveBeenCalled()
  })
})
