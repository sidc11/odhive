import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import ShortcutsDialog from './ShortcutsDialog.svelte'
import { ShortcutsStore } from './shortcuts.svelte'

function setup(platform = 'Mozilla/5.0 (X11; Linux x86_64)') {
  const store = new ShortcutsStore()
  render(ShortcutsDialog, { store, platform })
  return store
}

describe('ShortcutsDialog', () => {
  it('opens on "?" and lists the shortcuts by group', async () => {
    const store = setup()
    expect(screen.queryByRole('dialog')).toBeNull()
    await fireEvent.keyDown(document.body, { key: '?' })
    expect(store.open).toBe(true)
    const dialog = await screen.findByRole('dialog', { name: 'Keyboard shortcuts' })
    for (const name of ['Everywhere', 'Command palette', 'Logs', 'Menus']) {
      expect(within(dialog).getByRole('heading', { name })).toBeInTheDocument()
    }
    const everywhere = within(dialog).getByRole('region', { name: 'Everywhere' })
    expect(within(everywhere).getByText('Open the command palette').nextElementSibling?.textContent).toMatch(/Ctrl\s*K/)
  })

  it('writes ⌘ on a Mac', async () => {
    const store = setup('Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)')
    store.show()
    const dialog = await screen.findByRole('dialog', { name: 'Keyboard shortcuts' })
    expect(within(dialog).getAllByText('⌘').length).toBeGreaterThan(0)
    expect(within(dialog).queryByText('Ctrl')).toBeNull()
  })

  it('ignores "?" typed in a field', async () => {
    const store = setup()
    const input = document.createElement('input')
    document.body.append(input)
    await fireEvent.keyDown(input, { key: '?' })
    expect(store.open).toBe(false)
    input.remove()
  })

  it('closes with Escape and the close button', async () => {
    const store = setup()
    store.show()
    const dialog = await screen.findByRole('dialog', { name: 'Keyboard shortcuts' })
    await fireEvent.keyDown(dialog, { key: 'Escape' })
    expect(store.open).toBe(false)
    store.show()
    await fireEvent.click(await screen.findByRole('button', { name: 'Close dialog' }))
    expect(store.open).toBe(false)
    await vi.waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  })
})
