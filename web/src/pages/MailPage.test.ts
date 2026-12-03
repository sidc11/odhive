import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { MailMessage } from '../lib/api'
import { ApiClient } from '../lib/api/client'
import { MailAlerts } from '../lib/mail/mail.svelte'
import { mailList, routedFetch, stored } from '../test-fixtures'
import MailPage from './MailPage.svelte'

const HTML_MAIL: MailMessage = {
  ...stored('2-0', {
    subject: 'Invoice INV/2026/0001',
    to: [{ name: 'Admin', address: 'admin@shop.test' }],
    envelope_to: ['admin@shop.test', 'hidden@shop.test'],
    attachments: 1,
  }),
  reply_to: [],
  headers: [
    ['Subject', 'Invoice INV/2026/0001'],
    ['X-Odoo-Objects', 'account.move-1'],
  ],
  text: 'Your invoice <script>alert(1)</script>',
  html: '<p>Your <b>invoice</b></p><script>alert(1)</script>',
  attachment_list: [{ index: 0, name: 'INV_2026_0001.pdf', content_type: 'application/pdf', size: 2048 }],
}

function renderPage(routes: Record<string, [number, unknown?]> = {}) {
  const { fetcher, calls } = routedFetch({
    'GET /projects/shop/mail?limit=50': [200, mailList([stored('2-0', { subject: 'Invoice INV/2026/0001', attachments: 1 }), stored('1-0')])],
    'GET /projects/shop/mail-settings': [200, { catch: true }],
    'GET /projects/shop/mail/2-0': [200, HTML_MAIL],
    ...routes,
  })
  const alerts = new MailAlerts({ notifications: null })
  const view = render(MailPage, { project: 'shop', api: new ApiClient(fetcher), alerts })
  return { calls, alerts, view }
}

const messages = () => screen.getByRole('region', { name: 'Messages' })
const reader = () => screen.getByRole('region', { name: 'Message' })

describe('MailPage', () => {
  it('lists the inbox and shows the catcher', async () => {
    renderPage()
    expect(await within(messages()).findByText('Invoice INV/2026/0001')).toBeInTheDocument()
    expect(within(messages()).getByText('Subject 1-0')).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: "Catch this project's mail" })).toBeChecked()
    expect(screen.getByTestId('catcher-state')).toHaveTextContent('Listening on 127.0.0.1:2525')
    expect(screen.getByText(/2 messages/)).toBeInTheDocument()
    expect(within(reader()).getByText('Choose a message to read it.')).toBeInTheDocument()
  })

  it('reads a message as text first, HTML only in a sandboxed frame of its own route', async () => {
    renderPage()
    await fireEvent.click(await within(messages()).findByRole('button', { name: /Invoice INV/ }))
    expect(await within(reader()).findByRole('heading', { name: 'Invoice INV/2026/0001' })).toBeInTheDocument()

    // Text: the markup is shown as text, never parsed.
    expect(screen.getByTestId('mail-text')).toHaveTextContent('Your invoice <script>alert(1)</script>')
    expect(reader().querySelector('script')).toBeNull()
    expect(reader().querySelector('iframe')).toBeNull()
    expect(within(reader()).getByText('hidden@shop.test')).toBeInTheDocument()
    expect(within(reader()).getByText('Admin <admin@shop.test>')).toBeInTheDocument()

    await fireEvent.click(screen.getByRole('tab', { name: 'HTML' }))
    const frame = reader().querySelector('iframe')
    expect(frame).not.toBeNull()
    expect(frame?.getAttribute('sandbox')).toBe('')
    expect(frame?.getAttribute('src')).toBe('/api/v1/projects/shop/mail/2-0/html')
    expect(frame?.getAttribute('referrerpolicy')).toBe('no-referrer')
    expect(frame?.hasAttribute('srcdoc')).toBe(false)
    expect(reader().innerHTML).not.toContain('<b>invoice</b>')

    // Attachments and the message itself: plain downloads.
    const attachment = within(reader()).getByRole('link', { name: /INV_2026_0001\.pdf/ })
    expect(attachment).toHaveAttribute('href', '/api/v1/projects/shop/mail/2-0/attachments/0')
    expect(attachment).toHaveAttribute('download', 'INV_2026_0001.pdf')
    expect(within(reader()).getByRole('link', { name: 'Download .eml' })).toHaveAttribute(
      'href',
      '/api/v1/projects/shop/mail/2-0/raw',
    )
  })

  it('has no HTML tab for a text-only message', async () => {
    renderPage({ 'GET /projects/shop/mail/1-0': [200, { ...HTML_MAIL, ...stored('1-0'), html: null, attachment_list: [] }] })
    await fireEvent.click(await within(messages()).findByRole('button', { name: /Subject 1-0/ }))
    await within(reader()).findByRole('heading', { name: 'Subject 1-0' })
    expect(screen.queryByRole('tab', { name: 'HTML' })).toBeNull()
  })

  it('switches the catcher off and deletes mail', async () => {
    const { calls } = renderPage({
      'PUT /projects/shop/mail-settings': [200, { catch: false }],
      'DELETE /projects/shop/mail/2-0': [204],
      'DELETE /projects/shop/mail': [200, { deleted: 1 }],
    })
    await within(messages()).findByText('Subject 1-0')
    await fireEvent.click(screen.getByRole('switch', { name: "Catch this project's mail" }))
    await vi.waitFor(() => expect(calls.find((c) => c.method === 'PUT')?.body).toEqual({ catch: false }))

    await fireEvent.click(within(messages()).getByRole('button', { name: /Invoice INV/ }))
    await fireEvent.click(await within(reader()).findByRole('button', { name: 'Delete' }))
    await vi.waitFor(() => expect(within(messages()).queryByText('Invoice INV/2026/0001')).toBeNull())

    await fireEvent.click(screen.getByRole('button', { name: 'Delete all…' }))
    await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Delete all' }))
    await vi.waitFor(() => expect(calls.some((c) => c.method === 'DELETE' && c.path === '/projects/shop/mail')).toBe(true))
    expect(await within(messages()).findByText(/No mail yet/)).toBeInTheDocument()
  })

  it('marks its project seen and follows new mail', async () => {
    const { alerts, calls, view } = renderPage()
    await within(messages()).findByText('Subject 1-0')
    expect(alerts.viewing).toBe('shop')
    alerts.apply({ type: 'mail_events', events: [{ kind: 'caught', project: 'shop', mail: stored('3-0') }] })
    expect(alerts.count('shop')).toBe(0)
    await vi.waitFor(() => expect(calls.filter((c) => c.path === '/projects/shop/mail?limit=50')).toHaveLength(2))
    view.unmount()
    expect(alerts.viewing).toBeNull()
  })
})
