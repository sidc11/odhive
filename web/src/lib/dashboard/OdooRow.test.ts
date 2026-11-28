import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { instanceView, live, project } from '../../test-fixtures'
import type { InstanceUsage, InstanceView, Project } from '../api'
import OdooRow from './OdooRow.svelte'

const NOW = 1_700_000_000_000
const USAGE: InstanceUsage = {
  project: 'shop',
  instance: 'main',
  pid: 7,
  cpu_percent: 12.4,
  memory_bytes: 300 * 1024 * 1024,
  processes: 3,
  started_at: NOW / 1000 - 192,
}

type Extra = { project?: Project; usage?: InstanceUsage; busy?: 'start' | 'stop' | 'restart' | 'update'; details?: boolean; onlogpage?: boolean }

function show(view: InstanceView, extra: Extra = {}) {
  const onaction = vi.fn()
  const onupdate = vi.fn()
  const onsettings = vi.fn()
  const p = extra.project ?? project('shop', [view], { git: [{ repo: '/p/shop', branch: 'feature/pos', commit: null }] })
  render(OdooRow, {
    project: p,
    view,
    usage: extra.usage,
    now: NOW,
    busy: extra.busy,
    details: extra.details ?? false,
    named: false,
    onlogpage: extra.onlogpage ?? false,
    onaction,
    onupdate,
    onsettings,
  })
  const actions = screen.getByRole('group', { name: `Actions for shop / ${view.id}` })
  return { onaction, onupdate, onsettings, actions }
}

function field(name: string): string {
  const term = screen.getByText(name, { selector: 'dt' })
  return term.nextElementSibling?.textContent?.trim() ?? ''
}

const running = (port = 8070) => ({ ...live('shop', 'main', { state: 'running', pid: 7 }), http_port: port })

describe('OdooRow', () => {
  it('shows a running server as a sentence with its three actions', async () => {
    const { actions, onaction, onupdate } = show(instanceView('main', { live: running() }))
    expect(screen.getByTestId('status-sentence')).toHaveTextContent('Running on port 8070')
    expect(screen.queryByTestId('odoo-details')).toBeNull()
    await fireEvent.click(within(actions).getByRole('button', { name: 'Stop' }))
    expect(onaction).toHaveBeenCalledWith('stop')
    const open = within(actions).getByRole('link', { name: /^Open Odoo/ })
    expect(open).toHaveAttribute('href', 'http://127.0.0.1:8070/web')
    expect(open).toHaveAttribute('target', '_blank')
    expect(open).toHaveAttribute('rel', 'noopener noreferrer')
    await fireEvent.click(within(actions).getByRole('button', { name: 'Update module…' }))
    expect(onupdate).toHaveBeenCalledOnce()
  })

  it('keeps the rest in the More menu, usable by keyboard', async () => {
    const { actions, onaction, onsettings } = show(instanceView('main', { live: running() }))
    const more = within(actions).getByRole('button', { name: 'More for shop / main' })
    expect(more).toHaveAttribute('aria-expanded', 'false')
    await fireEvent.click(more)
    const menu = screen.getByRole('menu', { name: 'More for shop / main' })
    const items = within(menu).getAllByRole('menuitem')
    expect(items.map((i) => i.textContent?.trim())).toEqual(['Restart', 'Debug mode', 'Log', 'Databases', 'Odoo settings', 'Settings'])
    await vi.waitFor(() => expect(items[0]).toHaveFocus())
    expect(within(menu).getByRole('menuitem', { name: 'Debug mode' })).toHaveAttribute('href', 'http://127.0.0.1:8070/web?debug=assets')
    expect(within(menu).getByRole('menuitem', { name: 'Log' })).toHaveAttribute('href', '/projects/shop/instances/main')
    await fireEvent.keyDown(menu, { key: 'ArrowUp' })
    expect(within(menu).getByRole('menuitem', { name: 'Settings' })).toHaveFocus()
    await fireEvent.keyDown(menu, { key: 'Escape' })
    expect(screen.queryByRole('menu')).toBeNull()
    expect(more).toHaveFocus()

    await fireEvent.keyDown(more, { key: 'ArrowDown' })
    await fireEvent.click(screen.getByRole('menuitem', { name: 'Restart' }))
    expect(onaction).toHaveBeenCalledWith('restart')
    await fireEvent.click(more)
    await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings' }))
    expect(onsettings).toHaveBeenCalledOnce()
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('shows port, database, branch and usage only with details on', () => {
    const view = instanceView('main', {
      db: 'shop_main',
      live: { ...running(), port_changes: [{ kind: 'http', requested: 8069, assigned: 8070, reason: { reason: 'in_use' } } as const] },
    })
    show(view, { usage: USAGE, details: true })
    expect(field('Port')).toContain('8070')
    expect(screen.getByTestId('port-moved')).toHaveAttribute('title', '8069 was busy; using 8070')
    expect(field('Database')).toBe('db_main')
    expect(field('Branch')).toBe('feature/pos')
    expect(field('Uptime')).toBe('3m 12s')
    expect(field('CPU')).toBe('12%')
    expect(field('Memory')).toBe('300 MiB')
  })

  it('offers Start for a stopped server; Open Odoo waits for it', async () => {
    const { actions, onaction } = show(instanceView('main', { http_port: 8069 }))
    expect(screen.getByTestId('status-sentence')).toHaveTextContent('Stopped')
    expect(within(actions).getByRole('button', { name: 'Open Odoo' })).toBeDisabled()
    expect(within(actions).getByRole('button', { name: 'Update module…' })).toBeEnabled()
    await fireEvent.click(within(actions).getByRole('button', { name: 'Start' }))
    expect(onaction).toHaveBeenCalledWith('start')
  })

  it('cannot start or update without Python set up, and says why', () => {
    const view = instanceView('main')
    const { actions } = show(view, { project: project('shop', [view], { has_venv: false }) })
    expect(within(actions).getByRole('button', { name: 'Start' })).toBeDisabled()
    expect(within(actions).getByRole('button', { name: 'Update module…' })).toBeDisabled()
    expect(screen.getByText(/Set up Python/)).toBeInTheDocument()
  })

  it('links to the log when it stopped unexpectedly', () => {
    const crashed = live('shop', 'main', { state: 'crashed', exit: { code: 3, port_in_use: false, tail: '' } })
    const { actions } = show(instanceView('main', { live: crashed }), { details: true })
    expect(screen.getByTestId('status-sentence')).toHaveTextContent('Stopped unexpectedly')
    const why = screen.getByRole('link', { name: /see why/ })
    expect(why).toHaveAttribute('href', '/projects/shop/instances/main')
    expect(why).toHaveAttribute('title', 'Stopped unexpectedly (exit code 3)')
    expect(field('Last run')).toBe('Stopped unexpectedly (exit code 3)')
    expect(within(actions).getByRole('button', { name: 'Start' })).toBeEnabled()
  })

  it('above its own log: no link to the log, the reason is the log below', async () => {
    const crashed = live('shop', 'main', { state: 'crashed', exit: { code: 3, port_in_use: false, tail: '' } })
    const { actions } = show(instanceView('main', { live: crashed }), { onlogpage: true })
    expect(screen.queryByRole('link', { name: /see why/ })).toBeNull()
    expect(screen.getByText('— the log below says why')).toBeInTheDocument()
    await fireEvent.click(within(actions).getByRole('button', { name: 'More for shop / main' }))
    const items = within(screen.getByRole('menu')).getAllByRole('menuitem')
    expect(items.map((i) => i.textContent?.trim())).toEqual(['Restart', 'Debug mode', 'Databases', 'Odoo settings', 'Settings'])
  })

  it('can only stop and open a server run outside OdHive', () => {
    const { actions } = show(instanceView('main', { external: { pid: 9, http_port: 8075, supervisor: null } }))
    expect(screen.getByTestId('status-sentence')).toHaveTextContent('Running outside OdHive on port 8075')
    expect(within(actions).getByRole('button', { name: 'Stop' })).toBeEnabled()
    expect(within(actions).getByRole('button', { name: 'Update module…' })).toBeDisabled()
    expect(within(actions).getByRole('link', { name: /^Open Odoo/ })).toHaveAttribute('href', 'http://127.0.0.1:8075/web')
  })

  it('disables the actions while one is under way', () => {
    const { actions } = show(instanceView('main', { live: running() }), { busy: 'update' })
    expect(within(actions).getByRole('button', { name: 'Stop' })).toBeDisabled()
    expect(within(actions).getByRole('button', { name: 'Updating…' })).toBeDisabled()
  })
})
