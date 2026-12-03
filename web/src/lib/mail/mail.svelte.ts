// The mail catcher in the UI: new-mail counts and desktop notifications
// for every project (`MailAlerts`, fed by the WebSocket), and the state of
// one project's inbox page (`InboxStore`).
import { SvelteMap } from 'svelte/reactivity'
import type { Mailbox, MailEvent, MailList, MailMessage, MailSettings, ServerMessage, StoredMail } from '../api'
import type { ApiClient } from '../api/client'

/** Where the "notify me of new mail" choice is kept. */
export const MAIL_NOTIFY_KEY = 'odhive.mail.notify'

/** Messages per page of the inbox. */
export const PAGE_SIZE = 50
/** Most messages the server lists at once. */
export const MAX_PAGE = 500
/** Wait after typing before searching. */
export const SEARCH_DELAY_MS = 250

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** `Name <address>`, or the address alone. */
export function mailboxText(mailbox: Mailbox): string {
  return mailbox.name ? `${mailbox.name} <${mailbox.address}>` : mailbox.address
}

/** A short sender for the list: the name, else the address. */
export function senderText(mail: Pick<StoredMail, 'from'>): string {
  const first = mail.from[0]
  if (!first) return '(no sender)'
  return first.name || first.address
}

/** The subject, or a placeholder when there is none. */
export function subjectText(subject: string): string {
  return subject.trim() === '' ? '(no subject)' : subject
}

/**
 * Envelope recipients missing from To and Cc: the Bcc recipients (Odoo
 * sends many mails with them).
 */
export function hiddenRecipients(mail: Pick<StoredMail, 'to' | 'cc' | 'envelope_to'>): string[] {
  const shown = [...mail.to, ...mail.cc].map((m) => m.address.toLowerCase())
  return mail.envelope_to.filter((address) => !shown.includes(address.toLowerCase()))
}

/** What inbox pages hear: a mail event, or `missed` (events were lost: reload). */
export type InboxEvent = MailEvent | { kind: 'missed' }

/** The browser's notifications, as far as the alerts use them (tests pass a fake). */
export interface Notifications {
  permission(): NotificationPermission
  request(): Promise<NotificationPermission>
  show(title: string, body: string, onclick: () => void): void
}

/** `Notification` of the browser, or `null` where there is none (the desktop app's window may lack it). */
export function browserNotifications(scope: typeof globalThis = globalThis): Notifications | null {
  const Api = (scope as { Notification?: typeof Notification }).Notification
  if (typeof Api !== 'function') return null
  return {
    permission: () => Api.permission,
    request: () => Api.requestPermission(),
    show: (title, body, onclick) => {
      const shown = new Api(title, { body, tag: 'odhive-mail' })
      shown.onclick = () => {
        window.focus()
        onclick()
        shown.close()
      }
    },
  }
}

function readNotify(): boolean {
  try {
    return window.localStorage.getItem(MAIL_NOTIFY_KEY) === '1'
  } catch {
    return false
  }
}

function saveNotify(on: boolean): void {
  try {
    if (on) window.localStorage.setItem(MAIL_NOTIFY_KEY, '1')
    else window.localStorage.removeItem(MAIL_NOTIFY_KEY)
  } catch {
    // Private mode or storage off: the choice lasts for this tab.
  }
}

/**
 * New mail of every project since this tab opened (or since the inbox was
 * last looked at), and the optional desktop notification for each one.
 */
export class MailAlerts {
  /** New messages per project. */
  readonly unread = new SvelteMap<string, number>()
  /** The user asked for a desktop notification on new mail. */
  notify = $state(false)
  /** The browser's answer to notifications, or `unsupported`. */
  permission = $state<NotificationPermission | 'unsupported'>('unsupported')
  /** Project whose inbox is on screen: its new mail is seen at once. */
  viewing: string | null = null
  /** Inbox pages of this tab (each applies the events of its project). */
  // Listeners, not UI state.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  private readonly listeners = new Set<(event: InboxEvent) => void>()

  private readonly notifications: Notifications | null
  private readonly open: (project: string) => void
  private readonly visible: () => boolean

  constructor(
    options: {
      notifications?: Notifications | null
      open?: (project: string) => void
      visible?: () => boolean
    } = {},
  ) {
    this.notifications = options.notifications === undefined ? browserNotifications() : options.notifications
    this.open = options.open ?? (() => {})
    this.visible = options.visible ?? (() => document.visibilityState === 'visible')
    if (this.notifications) {
      this.permission = this.notifications.permission()
      this.notify = readNotify() && this.permission === 'granted'
    }
  }

  count(project: string): number {
    return this.unread.get(project) ?? 0
  }

  /** The inbox of `project` was looked at. */
  seen(project: string): void {
    this.unread.delete(project)
  }

  /** Runs `listener` for every mail event; returns the function that stops it. */
  listen(listener: (event: InboxEvent) => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  /** A message from the WebSocket. */
  apply(msg: ServerMessage): void {
    if (msg.type === 'mail_missed') {
      for (const listener of [...this.listeners]) listener({ kind: 'missed' })
      return
    }
    if (msg.type !== 'mail_events') return
    for (const event of msg.events) {
      this.event(event)
      for (const listener of [...this.listeners]) listener(event)
    }
  }

  private event(event: MailEvent): void {
    switch (event.kind) {
      case 'caught': {
        const looking = this.viewing === event.project && this.visible()
        if (!looking) this.unread.set(event.project, this.count(event.project) + 1)
        if (!looking && this.notify && this.notifications?.permission() === 'granted') {
          const from = event.mail.from[0] ? mailboxText(event.mail.from[0]) : ''
          const body = [subjectText(event.mail.subject), from].filter((part) => part !== '').join('\n')
          this.notifications.show(`New mail in ${event.project}`, body, () => this.open(event.project))
        }
        break
      }
      case 'cleared':
        this.unread.delete(event.project)
        break
      case 'deleted': {
        // Which message it was is unknown here; never below zero.
        const left = this.count(event.project) - 1
        if (left > 0) this.unread.set(event.project, left)
        else this.unread.delete(event.project)
        break
      }
    }
  }

  /**
   * Turns the desktop notification on or off. Turning it on asks the
   * browser first; refused, it stays off.
   */
  async setNotify(on: boolean): Promise<void> {
    if (!on || !this.notifications) {
      this.notify = false
      saveNotify(false)
      return
    }
    let permission = this.notifications.permission()
    if (permission === 'default') permission = await this.notifications.request()
    this.permission = permission
    this.notify = permission === 'granted'
    saveNotify(this.notify)
  }
}

type Loaded<T> = { status: 'loading' } | { status: 'ready'; value: T } | { status: 'error'; message: string }

export type InboxApi = Pick<
  ApiClient,
  | 'listMail'
  | 'getMail'
  | 'deleteMail'
  | 'clearMail'
  | 'mailSettings'
  | 'putMailSettings'
  | 'mailHtmlUrl'
  | 'mailRawUrl'
  | 'mailAttachmentUrl'
>

/** Text (default) or the HTML body in its sandboxed frame. */
export type BodyView = 'text' | 'html'

/** One project's inbox: the list, the search, the open message, the catcher switch. */
export class InboxStore {
  readonly project: string
  /** The last list answer (counts, catcher state), without its messages. */
  list = $state<Loaded<Omit<MailList, 'mails'>>>({ status: 'loading' })
  /** Messages of the pages loaded so far, newest first. */
  mails = $state<StoredMail[]>([])
  /** Search text as typed. */
  query = $state('')
  loadingMore = $state(false)
  selected = $state<string | null>(null)
  message = $state<Loaded<MailMessage> | null>(null)
  view = $state<BodyView>('text')
  settings = $state<MailSettings | null>(null)
  /** The catcher switch is being saved. */
  saving = $state(false)
  /** Why the last action (delete, clear, switch) failed. */
  error = $state<string | null>(null)

  private readonly api: InboxApi
  private listRequest = 0
  private messageRequest = 0
  private searchTimer: ReturnType<typeof setTimeout> | null = null

  constructor(api: InboxApi, project: string) {
    this.api = api
    this.project = project
  }

  /** More messages match than are loaded. */
  get hasMore(): boolean {
    return this.list.status === 'ready' && this.mails.length < this.list.value.matched
  }

  async load(): Promise<void> {
    await Promise.all([this.reload(), this.loadSettings()])
  }

  /** The first page again (as many messages as are shown, at least one page). */
  async reload(): Promise<void> {
    const request = ++this.listRequest
    const limit = Math.min(MAX_PAGE, Math.max(PAGE_SIZE, this.mails.length))
    try {
      const page = await this.api.listMail(this.project, { q: this.query.trim() || undefined, limit })
      if (request !== this.listRequest) return
      const { mails, ...rest } = page
      this.mails = mails
      this.list = { status: 'ready', value: rest }
    } catch (error) {
      if (request !== this.listRequest) return
      this.list = { status: 'error', message: message(error) }
    }
  }

  /** The next page. */
  async more(): Promise<void> {
    if (!this.hasMore || this.loadingMore) return
    const request = ++this.listRequest
    this.loadingMore = true
    try {
      const page = await this.api.listMail(this.project, {
        q: this.query.trim() || undefined,
        offset: this.mails.length,
        limit: PAGE_SIZE,
      })
      if (request !== this.listRequest) return
      const known = this.mails.map((mail) => mail.id)
      const { mails, ...rest } = page
      this.mails = [...this.mails, ...mails.filter((mail) => !known.includes(mail.id))]
      this.list = { status: 'ready', value: rest }
    } catch (error) {
      if (request !== this.listRequest) return
      this.error = message(error)
    } finally {
      if (request === this.listRequest) this.loadingMore = false
    }
  }

  /** Searches after a short pause in typing. */
  search(text: string): void {
    this.query = text
    if (this.searchTimer !== null) clearTimeout(this.searchTimer)
    this.searchTimer = setTimeout(() => {
      this.searchTimer = null
      this.mails = []
      void this.reload()
    }, SEARCH_DELAY_MS)
  }

  async loadSettings(): Promise<void> {
    try {
      this.settings = await this.api.mailSettings(this.project)
    } catch (error) {
      this.error = message(error)
    }
  }

  /** Opens message `id` in the reading pane, as text. */
  async select(id: string): Promise<void> {
    const request = ++this.messageRequest
    this.selected = id
    this.view = 'text'
    this.message = { status: 'loading' }
    try {
      const mail = await this.api.getMail(this.project, id)
      if (request === this.messageRequest) this.message = { status: 'ready', value: mail }
    } catch (error) {
      if (request === this.messageRequest) this.message = { status: 'error', message: message(error) }
    }
  }

  close(): void {
    this.messageRequest++
    this.selected = null
    this.message = null
    this.view = 'text'
  }

  async remove(id: string): Promise<void> {
    this.error = null
    try {
      await this.api.deleteMail(this.project, id)
      this.dropped(id)
    } catch (error) {
      this.error = message(error)
    }
  }

  async clear(): Promise<void> {
    this.error = null
    try {
      await this.api.clearMail(this.project)
      this.emptied()
    } catch (error) {
      this.error = message(error)
    }
  }

  /** Turns the project's catcher on or off. */
  async setCatch(on: boolean): Promise<void> {
    if (!this.settings || this.saving) return
    this.error = null
    this.saving = true
    try {
      this.settings = await this.api.putMailSettings(this.project, { ...this.settings, catch: on })
    } catch (error) {
      this.error = message(error)
    } finally {
      this.saving = false
    }
    await this.reload()
  }

  /** An event of the WebSocket (any project; others are ignored). */
  apply(event: InboxEvent): void {
    if (event.kind === 'missed') {
      void this.reload()
      return
    }
    if (event.project !== this.project) return
    switch (event.kind) {
      case 'caught':
        // Retention may have dropped older mail on the way: the page again.
        void this.reload()
        break
      case 'deleted':
        this.dropped(event.id)
        break
      case 'cleared':
        this.emptied()
        break
    }
  }

  /** Where the HTML body of the open message is framed. */
  htmlUrl(id: string): string {
    return this.api.mailHtmlUrl(this.project, id)
  }

  rawUrl(id: string): string {
    return this.api.mailRawUrl(this.project, id)
  }

  attachmentUrl(id: string, index: number): string {
    return this.api.mailAttachmentUrl(this.project, id, index)
  }

  dispose(): void {
    if (this.searchTimer !== null) clearTimeout(this.searchTimer)
    this.searchTimer = null
    this.listRequest++
    this.messageRequest++
  }

  private dropped(id: string): void {
    const before = this.mails.length
    this.mails = this.mails.filter((mail) => mail.id !== id)
    if (this.list.status === 'ready' && this.mails.length < before) {
      const value = this.list.value
      this.list = {
        status: 'ready',
        value: { ...value, matched: Math.max(0, value.matched - 1), total: Math.max(0, value.total - 1) },
      }
    }
    if (this.selected === id) this.close()
  }

  private emptied(): void {
    this.mails = []
    if (this.list.status === 'ready') {
      this.list = { status: 'ready', value: { ...this.list.value, matched: 0, total: 0, total_bytes: 0 } }
    }
    this.close()
  }
}
