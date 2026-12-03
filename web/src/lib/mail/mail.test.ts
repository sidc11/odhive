import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { MailEvent, ServerMessage } from '../api'
import { ApiClient } from '../api/client'
import { mailList, routedFetch, stored } from '../../test-fixtures'
import {
  hiddenRecipients,
  InboxStore,
  MAIL_NOTIFY_KEY,
  MailAlerts,
  mailboxText,
  PAGE_SIZE,
  SEARCH_DELAY_MS,
  senderText,
  subjectText,
  type Notifications,
} from './mail.svelte'

function events(...list: MailEvent[]): ServerMessage {
  return { type: 'mail_events', events: list }
}

function fakeNotifications(permission: NotificationPermission = 'granted', answer: NotificationPermission = 'granted') {
  const state = { permission }
  const shown: { title: string; body: string; click: () => void }[] = []
  const notifications: Notifications = {
    permission: () => state.permission,
    request: vi.fn(async () => {
      state.permission = answer
      return answer
    }),
    show: (title, body, click) => shown.push({ title, body, click }),
  }
  return { notifications, shown, state }
}

describe('mail text helpers', () => {
  it('shows mailboxes, senders, subjects and the Bcc recipients', () => {
    expect(mailboxText({ name: 'My Company', address: 'a@b.test' })).toBe('My Company <a@b.test>')
    expect(mailboxText({ address: 'a@b.test' })).toBe('a@b.test')
    expect(senderText({ from: [] })).toBe('(no sender)')
    expect(senderText({ from: [{ address: 'a@b.test', name: null }] })).toBe('a@b.test')
    expect(subjectText('  ')).toBe('(no subject)')
    expect(
      hiddenRecipients({
        to: [{ address: 'Admin@Shop.test' }],
        cc: [{ address: 'cc@shop.test' }],
        envelope_to: ['admin@shop.test', 'cc@shop.test', 'hidden@shop.test'],
      }),
    ).toEqual(['hidden@shop.test'])
  })
})

describe('MailAlerts', () => {
  afterEach(() => window.localStorage.clear())

  it('counts new mail per project until the inbox is seen', () => {
    const alerts = new MailAlerts({ notifications: null })
    alerts.apply(events({ kind: 'caught', project: 'shop', mail: stored('1-0') }))
    alerts.apply(events({ kind: 'caught', project: 'shop', mail: stored('2-0') }, { kind: 'caught', project: 'crm', mail: stored('3-0') }))
    expect(alerts.count('shop')).toBe(2)
    expect(alerts.count('crm')).toBe(1)
    alerts.apply(events({ kind: 'deleted', project: 'shop', id: '1-0' }))
    expect(alerts.count('shop')).toBe(1)
    alerts.apply(events({ kind: 'deleted', project: 'shop', id: '2-0' }, { kind: 'deleted', project: 'shop', id: '9-0' }))
    expect(alerts.count('shop')).toBe(0)
    alerts.apply(events({ kind: 'cleared', project: 'crm' }))
    expect(alerts.count('crm')).toBe(0)
    alerts.apply(events({ kind: 'caught', project: 'crm', mail: stored('4-0') }))
    alerts.seen('crm')
    expect(alerts.count('crm')).toBe(0)
  })

  it('does not count mail of the inbox on screen', () => {
    let visible = true
    const alerts = new MailAlerts({ notifications: null, visible: () => visible })
    alerts.viewing = 'shop'
    alerts.apply(events({ kind: 'caught', project: 'shop', mail: stored('1-0') }))
    expect(alerts.count('shop')).toBe(0)
    visible = false
    alerts.apply(events({ kind: 'caught', project: 'shop', mail: stored('2-0') }))
    expect(alerts.count('shop')).toBe(1)
  })

  it('passes events and lost events on to the inbox pages', () => {
    const alerts = new MailAlerts({ notifications: null })
    const heard: unknown[] = []
    const off = alerts.listen((event) => heard.push(event))
    alerts.apply(events({ kind: 'cleared', project: 'shop' }))
    alerts.apply({ type: 'mail_missed' })
    alerts.apply({ type: 'job_snapshot', jobs: [] })
    off()
    alerts.apply(events({ kind: 'cleared', project: 'shop' }))
    expect(heard).toEqual([{ kind: 'cleared', project: 'shop' }, { kind: 'missed' }])
  })

  it('notifies only when asked to and allowed, and opens the inbox on click', async () => {
    const { notifications, shown, state } = fakeNotifications('default')
    const open = vi.fn()
    const alerts = new MailAlerts({ notifications, open, visible: () => true })
    expect(alerts.notify).toBe(false)
    const caught = (id: string) =>
      events({ kind: 'caught', project: 'shop', mail: stored(id, { subject: 'Password reset' }) })
    alerts.apply(caught('1-0'))
    expect(shown).toHaveLength(0)

    await alerts.setNotify(true)
    expect(notifications.request).toHaveBeenCalledOnce()
    expect(alerts.notify).toBe(true)
    expect(window.localStorage.getItem(MAIL_NOTIFY_KEY)).toBe('1')
    alerts.apply(caught('2-0'))
    expect(shown).toEqual([
      { title: 'New mail in shop', body: 'Password reset\nMy Company <noreply@shop.test>', click: expect.any(Function) },
    ])
    shown[0]?.click()
    expect(open).toHaveBeenCalledWith('shop')

    // Not for the inbox on screen.
    alerts.viewing = 'shop'
    alerts.apply(caught('3-0'))
    expect(shown).toHaveLength(1)
    alerts.viewing = null

    // Taken back in the browser: nothing shown.
    state.permission = 'denied'
    alerts.apply(caught('4-0'))
    expect(shown).toHaveLength(1)

    await alerts.setNotify(false)
    expect(alerts.notify).toBe(false)
    expect(window.localStorage.getItem(MAIL_NOTIFY_KEY)).toBeNull()
  })

  it('stays off when the browser refuses, and remembers the choice', async () => {
    const refused = fakeNotifications('default', 'denied')
    const alerts = new MailAlerts({ notifications: refused.notifications })
    await alerts.setNotify(true)
    expect(alerts.notify).toBe(false)
    expect(alerts.permission).toBe('denied')

    window.localStorage.setItem(MAIL_NOTIFY_KEY, '1')
    expect(new MailAlerts({ notifications: fakeNotifications('granted').notifications }).notify).toBe(true)
    expect(new MailAlerts({ notifications: fakeNotifications('default').notifications }).notify).toBe(false)
    expect(new MailAlerts({ notifications: null }).permission).toBe('unsupported')
  })
})

describe('InboxStore', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  function setup(routes: Record<string, [number, unknown?]>) {
    const { fetcher, calls } = routedFetch(routes)
    const store = new InboxStore(new ApiClient(fetcher), 'shop')
    return { store, calls }
  }

  const mails = Array.from({ length: PAGE_SIZE + 3 }, (_, i) => stored(`${1000 - i}-0`))

  it('loads pages, searches and opens a message', async () => {
    const { store, calls } = setup({
      'GET /projects/shop/mail?limit=50': [200, mailList(mails.slice(0, PAGE_SIZE), { matched: mails.length, total: mails.length })],
      'GET /projects/shop/mail?offset=50&limit=50': [200, mailList(mails.slice(PAGE_SIZE), { matched: mails.length, total: mails.length })],
      'GET /projects/shop/mail?q=reset&limit=50': [200, mailList([stored('998-0')], { total: mails.length })],
      'GET /projects/shop/mail-settings': [200, { catch: true }],
      'GET /projects/shop/mail/998-0': [
        200,
        { ...stored('998-0'), attachment_list: [], headers: [], reply_to: [], text: 'Hi', html: '<p>Hi</p>' },
      ],
    })
    await store.load()
    expect(store.mails).toHaveLength(PAGE_SIZE)
    expect(store.settings).toEqual({ catch: true })
    expect(store.hasMore).toBe(true)
    await store.more()
    expect(store.mails).toHaveLength(mails.length)
    expect(store.hasMore).toBe(false)

    store.search('reset')
    store.search('reset ')
    await vi.advanceTimersByTimeAsync(SEARCH_DELAY_MS)
    expect(calls.filter((c) => c.path.includes('q=reset'))).toHaveLength(1)
    expect(store.mails.map((m) => m.id)).toEqual(['998-0'])

    const opening = store.select('998-0')
    expect(store.message).toEqual({ status: 'loading' })
    await opening
    expect(store.message).toMatchObject({ status: 'ready', value: { text: 'Hi' } })
    expect(store.view).toBe('text')
    expect(store.htmlUrl('998-0')).toBe('/api/v1/projects/shop/mail/998-0/html')
    expect(store.rawUrl('998-0')).toBe('/api/v1/projects/shop/mail/998-0/raw')
    expect(store.attachmentUrl('998-0', 2)).toBe('/api/v1/projects/shop/mail/998-0/attachments/2')
  })

  it('follows the events of its own project', async () => {
    const first = mailList([stored('2-0'), stored('1-0')])
    const { store, calls } = setup({
      'GET /projects/shop/mail?limit=50': [200, first],
      'GET /projects/shop/mail-settings': [200, { catch: true }],
      'GET /projects/shop/mail/2-0': [200, { ...stored('2-0'), attachment_list: [], headers: [], reply_to: [] }],
    })
    await store.load()
    await store.select('2-0')
    const lists = () => calls.filter((c) => c.path.startsWith('/projects/shop/mail?')).length

    store.apply({ kind: 'caught', project: 'crm', mail: stored('9-0') })
    store.apply({ kind: 'deleted', project: 'crm', id: '2-0' })
    expect(lists()).toBe(1)
    expect(store.mails).toHaveLength(2)

    store.apply({ kind: 'caught', project: 'shop', mail: stored('3-0') })
    await vi.waitFor(() => expect(lists()).toBe(2))
    store.apply({ kind: 'missed' })
    await vi.waitFor(() => expect(lists()).toBe(3))

    store.apply({ kind: 'deleted', project: 'shop', id: '2-0' })
    expect(store.mails.map((m) => m.id)).toEqual(['1-0'])
    expect(store.list).toMatchObject({ value: { total: 1, matched: 1 } })
    expect(store.selected).toBeNull()

    store.apply({ kind: 'cleared', project: 'shop' })
    expect(store.mails).toEqual([])
    expect(store.list).toMatchObject({ value: { total: 0, total_bytes: 0 } })
  })

  it('switches the catcher, deletes and clears, and reports failures', async () => {
    const { store, calls } = setup({
      'GET /projects/shop/mail?limit=50': [200, mailList([stored('1-0')], { catching: false, port: null })],
      'GET /projects/shop/mail-settings': [200, { catch: false, keep: 500 }],
      'PUT /projects/shop/mail-settings': [409, { error: 'mail_catcher_unavailable', message: 'port 2600 is taken' }],
      'DELETE /projects/shop/mail/1-0': [204],
      'DELETE /projects/shop/mail': [200, { deleted: 0 }],
    })
    await store.load()
    await store.setCatch(true)
    expect(calls.find((c) => c.method === 'PUT')?.body).toEqual({ catch: true, keep: 500 })
    expect(store.error).toBe('port 2600 is taken')
    expect(store.settings).toEqual({ catch: false, keep: 500 })
    expect(store.saving).toBe(false)

    await store.remove('1-0')
    expect(store.error).toBeNull()
    expect(store.mails).toEqual([])
    await store.clear()
    expect(calls.filter((c) => c.method === 'DELETE').map((c) => c.path)).toEqual(['/projects/shop/mail/1-0', '/projects/shop/mail'])

    await store.remove('7-0')
    expect(store.error).toBe('no route')
  })

  it('keeps only the newest answer', async () => {
    let answer: (value: Response) => void = () => {}
    const fetcher = vi.fn(
      (input: RequestInfo | URL) =>
        new Promise<Response>((resolve) => {
          if (String(input).includes('/mail/1-0')) answer = resolve
          else resolve(new Response(JSON.stringify({ ...stored('2-0'), attachment_list: [], headers: [], reply_to: [] })))
        }),
    )
    const store = new InboxStore(new ApiClient(fetcher as typeof fetch), 'shop')
    const slow = store.select('1-0')
    await store.select('2-0')
    answer(new Response(JSON.stringify({ ...stored('1-0'), attachment_list: [], headers: [], reply_to: [] })))
    await slow
    expect(store.message).toMatchObject({ value: { id: '2-0' } })
  })
})
