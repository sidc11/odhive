import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { ProductionWarning } from '../actions.svelte'
import type { ProductionCheck } from '../api'
import ProductionCheckDialog from './ProductionCheckDialog.svelte'
import { liveLines } from './production'

const check: ProductionCheck = {
  database: 'client_prod',
  exists: true,
  neutralized: false,
  mail_servers: [
    { name: 'client smtp', host: 'smtp.client.example' },
    { name: 'no host', host: null },
  ],
  crons: 12,
  payment_providers: ['stripe'],
  base_url: 'https://erp.client.example',
  warn: true,
}

function warning(c: ProductionCheck | null): ProductionWarning {
  return { project: 'shop', instance: 'main', action: 'start', message: 'client_prod is not neutralized and still live: x', check: c }
}

describe('production check', () => {
  it('names what is live, outward-facing things first', () => {
    expect(liveLines(check)).toEqual([
      'Outgoing mail server “client smtp” (smtp.client.example) is active',
      'Outgoing mail server “no host” is active',
      'Payment provider stripe is enabled',
      'web.base.url is https://erp.client.example',
      '12 scheduled actions are enabled',
    ])
    expect(liveLines({ ...check, mail_servers: [], payment_providers: [], base_url: null, crons: 1 })).toEqual([
      '1 scheduled action is enabled',
    ])
  })

  it('asks before starting: Make safe now, Start anyway or Cancel, Cancel focused', async () => {
    const onmakesafe = vi.fn()
    const onanyway = vi.fn()
    const oncancel = vi.fn()
    render(ProductionCheckDialog, { warning: warning(check), onmakesafe, onanyway, oncancel })
    const dialog = screen.getByTestId('production-check-dialog')
    expect(within(dialog).getByText('client_prod looks like a production database')).toBeTruthy()
    const live = within(dialog).getByTestId('production-live')
    expect(within(live).getAllByRole('listitem')).toHaveLength(5)
    await vi.waitFor(() => expect(document.activeElement?.textContent).toBe('Cancel'))
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Start anyway' }))
    expect(onanyway).toHaveBeenCalledOnce()
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    expect(oncancel).toHaveBeenCalledOnce()
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Make safe now' }))
    expect(onmakesafe).toHaveBeenCalledOnce()
    expect(dialog.textContent).toContain('takes a snapshot first')
  })

  it('offers Make safe now only for a database that exists', () => {
    render(ProductionCheckDialog, {
      warning: warning({ ...check, exists: false }),
      onmakesafe: vi.fn(),
      onanyway: vi.fn(),
      oncancel: vi.fn(),
    })
    expect(screen.queryByRole('button', { name: 'Make safe now' })).toBeNull()
    expect(screen.getByText(/restore or duplicate it with a safety level/)).toBeTruthy()
  })

  it("shows the server's message when the check could not be read", () => {
    render(ProductionCheckDialog, { warning: warning(null), onmakesafe: vi.fn(), onanyway: vi.fn(), oncancel: vi.fn() })
    expect(screen.queryByRole('button', { name: 'Make safe now' })).toBeNull()
    expect(screen.getByTestId('production-message').textContent).toContain('not neutralized and still live')
    expect(screen.getByText('the database of main looks like a production database')).toBeTruthy()
  })
})
