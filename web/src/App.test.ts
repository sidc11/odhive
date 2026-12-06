import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from './App.svelte'
import { router } from './lib/router.svelte'
import { connection, environment, toasts } from './lib/stores'
import { envReport, FakeSocket, instanceView, live, project, projectsFetch } from './test-fixtures'

const PROJECTS = [
  project('shop', [
    instanceView('main', { live: live('shop', 'main', { state: 'running', pid: 7 }) }),
    instanceView('test'),
  ]),
  project('crm'),
]

let sockets: FakeSocket[] = []

function renderApp(body: unknown = PROJECTS, status = 200, env = envReport(), fetcher?: typeof fetch) {
  vi.stubGlobal('fetch', vi.fn(fetcher ?? projectsFetch(body, status, env)))
  sockets = []
  vi.stubGlobal(
    'WebSocket',
    class extends FakeSocket {
      constructor(url: string) {
        super(url)
        sockets.push(this)
      }
    },
  )
  return render(App)
}

function socket(): FakeSocket {
  const last = sockets.at(-1)
  if (!last) throw new Error('no WebSocket opened')
  return last
}

const sidebar = () => within(screen.getByTestId('sidebar'))

describe('App shell', () => {
  beforeEach(() => {
    router.navigate('/', { replace: true })
    environment.state = { status: 'idle' }
  })
  afterEach(() => {
    toasts.clear()
    vi.unstubAllGlobals()
  })

  it('lists projects with their instances and status', async () => {
    renderApp()
    const nav = sidebar()
    expect(await nav.findByRole('link', { name: /shop/ })).toHaveTextContent('1/2')
    expect(nav.getByRole('link', { name: 'Running main' })).toHaveAttribute(
      'href',
      '/projects/shop/instances/main',
    )
    expect(nav.getByRole('link', { name: 'Stopped test' })).toBeInTheDocument()
    expect(nav.getByRole('link', { name: 'crm' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeInTheDocument()
    expect(screen.getByText(/1 of 2 Odoo servers running/)).toBeInTheDocument()
  })

  it('shows a card per project on the dashboard, one row per Odoo server', async () => {
    renderApp()
    const shop = await screen.findByRole('article', { name: 'shop' })
    const main = within(shop).getByRole('group', { name: 'Actions for shop / main' })
    expect(within(main).getByRole('button', { name: 'Stop' })).toBeInTheDocument()
    const test = within(shop).getByRole('group', { name: 'Actions for shop / test' })
    expect(within(test).getByRole('button', { name: 'Start' })).toBeEnabled()
    // crm has no Odoo server yet: its card says so.
    expect(within(screen.getByRole('article', { name: 'crm' })).getByText('No Odoo server set up yet.')).toBeInTheDocument()
    expect(screen.getAllByRole('article')).toHaveLength(2)
  })

  it('navigates in-app and marks the current page', async () => {
    renderApp()
    const link = await sidebar().findByRole('link', { name: 'Running main' })
    await fireEvent.click(link)
    expect(window.location.pathname).toBe('/projects/shop/instances/main')
    expect(link).toHaveAttribute('aria-current', 'page')
    // shop has two Odoo servers, so the title names this one; the actions sit on top.
    expect(screen.getByRole('heading', { level: 1, name: 'shop — main' })).toBeInTheDocument()
    const bar = within(screen.getByTestId('instance-actions'))
    expect(bar.getByTestId('status-sentence')).toHaveTextContent('Running')
    expect(bar.getByRole('button', { name: 'Stop' })).toBeEnabled()
    expect(bar.getByRole('button', { name: 'Update module…' })).toBeEnabled()
    expect(document.title).toBe('shop/main · OdHive')

    const crumbs = within(screen.getByRole('navigation', { name: 'Breadcrumb' }))
    await fireEvent.click(crumbs.getByRole('link', { name: 'shop' }))
    expect(screen.getByRole('heading', { level: 1, name: 'shop' })).toBeInTheDocument()
  })

  it('shows an empty state and a sign-in hint', async () => {
    const { unmount } = renderApp([])
    expect(await sidebar().findByText('No projects yet.')).toBeInTheDocument()
    expect(screen.getByText('No projects yet')).toBeInTheDocument()
    unmount()

    renderApp({ error: 'unauthorized', message: 'sign in' }, 401)
    expect(await sidebar().findByRole('alert')).toHaveTextContent('Not signed in')
  })

  it('points to the machine check before the first project when something is missing', async () => {
    renderApp([], 200, envReport({ postgresql: { status: 'error' }, wkhtmltopdf: { status: 'warning' } }))
    const hint = await screen.findByTestId('machine-hint')
    expect(hint).toHaveTextContent("This machine isn't ready for Odoo yet: PostgreSQL needs fixing first.")
    expect(within(hint).getByRole('link', { name: 'Check this machine' })).toHaveAttribute('href', '/environment')
  })

  it('says only "needs a look" for warnings, and nothing once all checks pass', async () => {
    const { unmount } = renderApp([], 200, envReport({ wkhtmltopdf: { status: 'warning' } }))
    expect(await screen.findByTestId('machine-hint')).toHaveTextContent('Something on this machine needs a look: wkhtmltopdf.')
    unmount()

    environment.state = { status: 'idle' }
    renderApp([])
    expect(await screen.findByText('No projects yet')).toBeInTheDocument()
    await waitFor(() => expect(environment.state.status).toBe('ready'))
    expect(screen.queryByTestId('machine-hint')).toBeNull()
  })

  it('says what to do on the logs page when there is nothing to follow', async () => {
    router.navigate('/logs')
    const { unmount } = renderApp([])
    expect(await screen.findByText('No Odoo logs yet')).toBeInTheDocument()
    expect(within(screen.getByRole('main')).getByRole('link', { name: 'New project' })).toHaveAttribute('href', '/new')
    unmount()

    renderApp([project('crm')])
    expect(await screen.findByText('None of your projects has an Odoo server set up yet.')).toBeInTheDocument()
  })

  it('adds an Odoo server from the project page', async () => {
    router.navigate('/projects/shop')
    renderApp()
    await fireEvent.click(await screen.findByRole('button', { name: 'Add Odoo server' }))
    const dialog = screen.getByRole('dialog', { name: 'Add an Odoo server' })
    expect(dialog).toHaveAccessibleDescription('shop')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('renders unknown paths as not found', () => {
    router.navigate('/somewhere/else')
    renderApp()
    expect(screen.getByRole('heading', { name: 'Page not found' })).toBeInTheDocument()
  })

  it('opens the navigation drawer, traps focus and closes on Escape', async () => {
    renderApp()
    const menu = screen.getByRole('button', { name: 'Open navigation' })
    expect(menu).toHaveAttribute('aria-expanded', 'false')
    await fireEvent.click(menu)

    const drawer = screen.getByRole('dialog', { name: 'Navigation' })
    expect(menu).toHaveAttribute('aria-expanded', 'true')
    await waitFor(() => expect(drawer.contains(document.activeElement)).toBe(true))

    // Shift+Tab from the first element wraps to the last one.
    await fireEvent.keyDown(window, { key: 'Tab', shiftKey: true })
    const links = within(drawer).getAllByRole('link')
    expect(document.activeElement).toBe(links[links.length - 1])

    await fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(document.activeElement).toBe(menu)
  })

  it('closes the drawer after following a link', async () => {
    renderApp()
    await fireEvent.click(screen.getByRole('button', { name: 'Open navigation' }))
    const drawer = screen.getByRole('dialog', { name: 'Navigation' })
    await fireEvent.click(await within(drawer).findByRole('link', { name: 'crm' }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(window.location.pathname).toBe('/projects/crm')
  })

  it('opens Help from the side bar and the top bar menu', async () => {
    renderApp()
    const link = sidebar().getByRole('link', { name: 'Help' })
    expect(link).toHaveAttribute('href', '/help')
    await fireEvent.click(link)
    expect(await screen.findByRole('heading', { level: 1, name: 'Help' })).toBeInTheDocument()
    expect(link).toHaveAttribute('aria-current', 'page')
    expect(document.title).toBe('Help · OdHive')

    await fireEvent.click(screen.getByRole('button', { name: 'Help' }))
    const menu = screen.getByRole('menu', { name: 'Help' })
    expect(within(menu).getByRole('menuitem', { name: 'Report a problem' })).toHaveAttribute('rel', 'noopener noreferrer')
    expect(within(menu).getByRole('menuitem', { name: 'Sign out' })).toHaveAttribute('title', expect.stringContaining('every browser tab'))
    await fireEvent.click(within(menu).getByRole('menuitem', { name: 'Troubleshooting' }))
    expect(await screen.findByRole('heading', { level: 1, name: 'Troubleshooting' })).toBeInTheDocument()
    expect(router.path).toBe('/help/troubleshooting')
    expect(document.title).toBe('Troubleshooting · Help · OdHive')
    const crumbs = within(screen.getByRole('navigation', { name: 'Breadcrumb' }))
    expect(crumbs.getByRole('link', { name: 'Help' })).toHaveAttribute('href', '/help')

    await fireEvent.click(screen.getByRole('button', { name: 'Help' }))
    await fireEvent.click(within(screen.getByRole('menu', { name: 'Help' })).getByRole('menuitem', { name: 'Keyboard shortcuts' }))
    expect(await screen.findByRole('dialog', { name: 'Keyboard shortcuts' })).toBeInTheDocument()
  })

  it('switches the theme from the top bar', async () => {
    renderApp()
    const toggle = screen.getByRole('button', { name: /change theme/ })
    await fireEvent.click(toggle) // system → light
    expect(document.documentElement.dataset.theme).toBe('light')
    await fireEvent.click(toggle) // light → dark
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(toggle).toHaveAccessibleName('Dark theme (change theme)')
    await fireEvent.click(toggle) // back to system
  })

  it('keeps status live over the WebSocket and shows toasts', async () => {
    renderApp()
    const nav = sidebar()
    await nav.findByRole('link', { name: 'Stopped test' })
    expect(socket().url).toBe(`ws://${window.location.host}/api/v1/ws`)
    socket().open()
    expect(socket().sent).toEqual([{ op: 'subscribe_events' }, { op: 'subscribe_jobs' }, { op: 'subscribe_mail' }])

    socket().receive({
      type: 'events',
      events: [
        { project: 'shop', instance: 'main', event: 'status', status: { state: 'crashed', exit: { code: 3, port_in_use: false, tail: '' } } },
      ],
    })
    expect(await nav.findByRole('link', { name: 'Stopped unexpectedly main' })).toBeInTheDocument()
    expect(await screen.findByRole('alert')).toHaveTextContent('shop/main crashed')
    expect(nav.getByRole('link', { name: /shop/ })).toHaveTextContent('0/2')
  })

  it('shows when the live connection is lost', async () => {
    renderApp()
    socket().open()
    socket().drop()
    expect(await screen.findByText('Reconnecting…')).toBeInTheDocument()
    connection.stop()
  })

  it('asks the developer about an AI tool\'s call on any page', async () => {
    const id = 'c'.repeat(32)
    const waiting = [
      {
        id,
        client: 'cursor',
        tool: 'stop_instance',
        title: 'Stop an instance',
        level: 'run',
        deletes: false,
        details: [{ name: 'project', value: 'shop' }],
        state: 'waiting',
        expires_in_secs: 120,
      },
    ]
    const answers: unknown[] = []
    const base = projectsFetch(PROJECTS)
    router.navigate('/help')
    renderApp(PROJECTS, 200, envReport(), async (input, init) => {
      const url = String(input)
      if (url.endsWith('/mcp/confirmations')) {
        return new Response(JSON.stringify(answers.length > 0 ? [] : waiting), { status: 200 })
      }
      if (url.endsWith(`/mcp/confirmations/${id}/answer`)) {
        answers.push(JSON.parse(String(init?.body)))
        return new Response(JSON.stringify({ ...waiting[0], state: 'denied' }), { status: 200 })
      }
      return base(input, init)
    })
    const dialog = await screen.findByTestId('mcp-ask-dialog')
    expect(dialog).toHaveTextContent('cursor asks OdHive to: Stop an instance')
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Deny' }))
    expect(answers).toEqual([{ allow: false }])
    await waitFor(() => expect(screen.queryByTestId('mcp-ask-dialog')).toBeNull())
  })
})
