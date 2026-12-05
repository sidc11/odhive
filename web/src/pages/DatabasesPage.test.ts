import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { ApiClient } from '../lib/api/client'
import { JobsStore } from '../lib/jobs.svelte'
import { advancedStore, backup, database, databaseJob, databaseList, envReport, routedFetch, snapshot } from '../test-fixtures'
import DatabasesPage from './DatabasesPage.svelte'

const SNAP = 'shop_main__snap_20261126090500'

function renderPage(routes: Record<string, [number, unknown?]> = {}, jobs = new JobsStore(), advanced = advancedStore('databases')) {
  const { fetcher, calls } = routedFetch({
    'GET /projects/shop/databases': [
      200,
      databaseList([database('shop_main', { instances: ['main'] }), database('shop_test', { size_bytes: null, odoo: false })]),
    ],
    'GET /projects/shop/backups': [200, [backup('shop_main_20261126-090500.zip')]],
    'GET /projects/shop/snapshots': [200, [snapshot(SNAP), snapshot('shop_old__snap_20261101000000', { broken: true })]],
    ...routes,
  })
  render(DatabasesPage, { project: 'shop', api: new ApiClient(fetcher), jobs, advanced })
  return { calls, jobs, advanced }
}

const row = (name: string) => screen.getByRole('row', { name: new RegExp(`^${name}`) })
const dialog = () => screen.getByRole('dialog')

describe('DatabasesPage', () => {
  it('shows placeholder rows until the databases arrive', async () => {
    renderPage()
    expect(screen.getByTestId('skeleton')).toHaveTextContent('Loading databases…')
    await vi.waitFor(() => row('shop_main'))
    expect(screen.queryByTestId('skeleton')).toBeNull()
  })

  it('keeps troubleshooting tools and backup options behind the Advanced switch', async () => {
    const advanced = advancedStore()
    const { calls } = renderPage(
      { 'POST /projects/shop/databases/shop_main/backup': [202, databaseJob(9, 'backup_database', 'shop_main')] },
      new JobsStore(),
      advanced,
    )
    expect(screen.queryByRole('button', { name: 'Show log' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Show activity' })).toBeNull()

    const main = await vi.waitFor(() => row('shop_main'))
    expect(within(main).getByRole('button', { name: 'Back up now' })).toBeEnabled()
    expect(within(main).queryByRole('button', { name: 'Back up…' })).toBeNull()

    await fireEvent.click(screen.getByRole('button', { name: 'Restore a backup…' }))
    // The level is chosen in both modes; keeping the links is offered only in advanced mode, with each step.
    expect(within(dialog()).getByRole('radio', { name: /^Neutralize Odoo/ })).toBeChecked()
    expect(within(dialog()).queryByRole('radio', { name: /Keep its links to the outside/ })).toBeNull()
    expect(within(dialog()).queryByTestId('safety-steps')).toBeNull()
    expect(within(dialog()).getByText(/An Odoo backup \(.zip\) or a database file/)).toBeInTheDocument()
    expect(within(dialog()).getByTestId('dialog-defaults')).toHaveTextContent('Links to the outside (mail, scheduled actions) are cut')
    await fireEvent.click(within(dialog()).getByRole('switch', { name: 'Show advanced options' }))
    expect(within(dialog()).getByRole('radio', { name: /Keep its links to the outside/ })).not.toBeChecked()
    expect(within(dialog()).getByTestId('safety-steps').querySelectorAll('li')).toHaveLength(6)
    expect(within(dialog()).queryByTestId('dialog-defaults')).toBeNull()
    await fireEvent.keyDown(window, { key: 'Escape' })

    expect(advanced.shown('databases')).toBe(true)
    expect(screen.getByRole('button', { name: 'Show log' })).toBeInTheDocument()

    await fireEvent.click(within(row('shop_main')).getByRole('button', { name: 'Back up…' }))
    await fireEvent.click(within(dialog()).getByRole('radio', { name: /Database only/ }))
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Back up' }))
    await vi.waitFor(() => expect(calls.at(-1)?.body).toEqual({ format: 'dump' }))
  })

  it('sets how many backups of each database are kept', async () => {
    const { calls } = renderPage({
      'GET /projects/shop/backup-settings': [200, { keep: 7 }],
      'PUT /projects/shop/backup-settings': [200, { keep: 5 }],
    })
    const keep = await vi.waitFor(() => screen.getByLabelText('Keep') as HTMLSelectElement)
    // The saved number is offered even when it isn't a usual choice.
    expect(keep.value).toBe('7')
    expect(within(keep).getByRole('option', { name: 'every backup' })).toBeInTheDocument()
    await fireEvent.change(keep, { target: { value: '5' } })
    await vi.waitFor(() => expect(calls.at(-1)).toMatchObject({ method: 'PUT', path: '/projects/shop/backup-settings', body: { keep: 5 } }))
    await vi.waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Older ones are deleted when the next backup is made.'))
  })

  it('keeps every backup again and shows a refused save', async () => {
    const { calls } = renderPage({
      'GET /projects/shop/backup-settings': [200, { keep: 3 }],
      'PUT /projects/shop/backup-settings': [409, { error: 'setup_running', message: 'project shop is being set up' }],
    })
    const keep = await vi.waitFor(() => screen.getByLabelText('Keep') as HTMLSelectElement)
    await fireEvent.change(keep, { target: { value: '' } })
    await vi.waitFor(() => expect(calls.at(-1)).toMatchObject({ method: 'PUT', body: {} }))
    await vi.waitFor(() => expect(screen.getByText(/project shop is being set up/)).toBeInTheDocument())
  })

  it('backs up in one click and follows the job in the row', async () => {
    const job = databaseJob(9, 'backup_database', 'shop_main')
    const file = 'shop_main_20261128-100000.zip'
    const { calls, jobs } = renderPage(
      { 'POST /projects/shop/databases/shop_main/backup': [202, job] },
      new JobsStore(),
      advancedStore(),
    )
    await fireEvent.click(within(await vi.waitFor(() => row('shop_main'))).getByRole('button', { name: 'Back up now' }))
    await vi.waitFor(() => expect(calls.at(-1)).toMatchObject({ method: 'POST', body: { format: 'zip' } }))
    expect(screen.queryByRole('dialog')).toBeNull()
    await vi.waitFor(() => expect(within(row('shop_main')).getByRole('button', { name: 'Show progress' })).toBeInTheDocument())

    jobs.apply({ type: 'job_events', events: [{ event: 'step', id: 9, step: { job: 'backup_database', event: 'step', step: 'dump' } }] })
    await vi.waitFor(() => expect(within(row('shop_main')).getByRole('status')).toHaveTextContent('Backing up… Dump the database'))
    expect(within(row('shop_main')).getByRole('button', { name: 'Back up now' })).toBeDisabled()
    expect(within(row('shop_main')).queryByText('Back up database…')).toBeNull()

    const listsBefore = calls.filter((c) => c.path === '/projects/shop/backups').length
    jobs.apply({
      type: 'job_events',
      events: [
        {
          event: 'finished',
          job: { ...job, state: 'succeeded', result: { kind: 'backup_database', backup: backup(file, { size: 4096 }) } },
        },
      ],
    })
    await vi.waitFor(() => expect(within(row('shop_main')).getByRole('status')).toHaveTextContent('Backup saved (4.0 KiB).'))
    expect(within(row('shop_main')).getByRole('link', { name: `Download ${file}` })).toHaveAttribute(
      'href',
      `/api/v1/projects/shop/backups/${file}`,
    )
    await vi.waitFor(() => expect(calls.filter((c) => c.path === '/projects/shop/backups').length).toBe(listsBefore + 1))
    await fireEvent.click(within(row('shop_main')).getByRole('button', { name: 'Dismiss' }))
    expect(within(row('shop_main')).queryByTestId('backup-status')).toBeNull()
  })

  it('says in the row why a one-click backup was refused or failed', async () => {
    const jobs = new JobsStore()
    const { calls } = renderPage(
      {
        'POST /projects/shop/databases/shop_main/backup': [503, { error: 'postgres_unavailable', message: 'PostgreSQL is down' }],
        'POST /projects/shop/databases/shop_test/backup': [202, databaseJob(4, 'backup_database', 'shop_test')],
      },
      jobs,
      advancedStore(),
    )
    await fireEvent.click(within(await vi.waitFor(() => row('shop_main'))).getByRole('button', { name: 'Back up now' }))
    await vi.waitFor(() => expect(within(row('shop_main')).getByRole('alert')).toHaveTextContent("Couldn't back up: PostgreSQL isn't running, or OdHive can't sign in to it."))
    expect(within(row('shop_main')).getByRole('link', { name: 'Check this machine' })).toHaveAttribute('href', '/environment')
    expect(within(row('shop_main')).getByText('Details')).toBeInTheDocument()
    expect(within(row('shop_main')).getByRole('button', { name: 'Back up now' })).toBeEnabled()

    await fireEvent.click(within(row('shop_test')).getByRole('button', { name: 'Back up now' }))
    await vi.waitFor(() => expect(calls.some((c) => c.path === '/projects/shop/databases/shop_test/backup')).toBe(true))
    await vi.waitFor(() => expect(within(row('shop_test')).getByRole('status')).toHaveTextContent('Backing up…'))
    jobs.apply({
      type: 'job_events',
      events: [
        {
          event: 'finished',
          job: { ...databaseJob(4, 'backup_database', 'shop_test'), state: 'failed', error: { error: 'tool_failed', message: 'pg_dump: no space left' } },
        },
      ],
    })
    await vi.waitFor(() => expect(within(row('shop_test')).getByRole('alert')).toHaveTextContent("Couldn't back up: pg_dump: no space left"))
    await fireEvent.click(within(row('shop_test')).getByRole('button', { name: 'See why' }))
    expect(within(dialog()).getByTestId('job-outcome')).toHaveTextContent('pg_dump: no space left')
  })

  it('folds restore points and backups, with their counts', async () => {
    renderPage()
    await vi.waitFor(() => row('shop_main'))
    const snapshots = screen.getByTestId('snapshots-section')
    const backups = screen.getByTestId('backups-section')
    expect(snapshots).not.toHaveAttribute('open')
    expect(backups).not.toHaveAttribute('open')
    expect(within(snapshots).getByText('(2)')).toBeInTheDocument()
    expect(within(backups).getByText('(1)')).toBeInTheDocument()
    expect(within(backups).getByText(/Odoo backup \(.zip\)/)).toBeInTheDocument()
  })

  it('reads the PostgreSQL server log only while it is shown', async () => {
    const pgLog = {
      path: '/var/log/postgresql/postgresql-16-main.log',
      configured: null,
      found: ['/var/log/postgresql/postgresql-16-main.log'],
      status: 'ok',
      message: null,
      hint: null,
      stream: 1,
      records: [],
      skipped: 0,
      next: 1,
    }
    const { calls } = renderPage({ 'GET /projects/shop/postgres/log?limit=1000': [200, pgLog] })
    const toggle = screen.getByRole('button', { name: 'Show log' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(calls.some((c) => c.path.includes('postgres/log'))).toBe(false)
    await fireEvent.click(toggle)
    expect(await screen.findByTestId('postgres-log-path')).toHaveTextContent('postgresql-16-main.log')
    await fireEvent.click(screen.getByRole('button', { name: 'Hide log' }))
    expect(screen.queryByTestId('postgres-log-path')).not.toBeInTheDocument()
  })

  it('lists the databases, snapshots and backups', async () => {
    renderPage()
    const main = await vi.waitFor(() => row('shop_main'))
    expect(within(main).getByText('19.0.1.3')).toBeInTheDocument()
    expect(within(main).getByText('12 MiB')).toBeInTheDocument()
    expect(within(main).getByRole('link', { name: 'main' })).toHaveAttribute('href', '/projects/shop/instances/main')
    expect(within(row('shop_test')).getByText('Not Odoo')).toBeInTheDocument()

    const snap = screen.getByRole('group', { name: `Actions for snapshot ${SNAP}` })
    expect(within(snap).getByRole('button', { name: 'Restore' })).toBeEnabled()
    const broken = screen.getByRole('group', { name: 'Actions for snapshot shop_old__snap_20261101000000' })
    expect(within(broken).getByRole('button', { name: 'Restore' })).toBeDisabled()
    expect(within(broken).getByRole('button', { name: 'Delete' })).toBeEnabled()
    expect(screen.getByText(/can only be deleted/)).toBeInTheDocument()

    const download = screen.getByRole('link', { name: 'Download' })
    expect(download).toHaveAttribute('href', '/api/v1/projects/shop/backups/shop_main_20261126-090500.zip')
    expect(download).toHaveAttribute('download', 'shop_main_20261126-090500.zip')
  })

  it('deletes after the exact name is typed, then follows the job', async () => {
    const job = databaseJob(5, 'delete_database', 'shop_test')
    const { calls, jobs } = renderPage({ 'DELETE /projects/shop/databases/shop_test': [202, job] })
    await fireEvent.click(within(await vi.waitFor(() => row('shop_test'))).getByRole('button', { name: 'Delete' }))

    const confirm = within(dialog()).getByLabelText(/to confirm/)
    const submit = within(dialog()).getByRole('button', { name: 'Delete' })
    expect(submit).toBeDisabled()
    await fireEvent.input(confirm, { target: { value: 'SHOP_TEST' } })
    expect(submit).toBeDisabled()
    await fireEvent.input(confirm, { target: { value: 'shop_test' } })
    await fireEvent.click(within(dialog()).getByLabelText(/Save a restore point first/))
    await fireEvent.click(submit)

    await vi.waitFor(() => expect(within(dialog()).getByRole('button', { name: 'Cancel job' })).toBeInTheDocument())
    expect(within(dialog()).getByRole('heading', { name: 'Delete database' })).toBeInTheDocument()
    expect(calls.find((c) => c.method === 'DELETE')?.body).toEqual({ confirm: 'shop_test', snapshot: false })

    jobs.apply({ type: 'job_events', events: [{ event: 'step', id: 5, step: { job: 'delete_database', event: 'step', step: 'drop' } }] })
    await vi.waitFor(() =>
      expect(within(dialog()).getByText('Drop the database and its filestore')).toBeInTheDocument(),
    )
    const listsBefore = calls.filter((c) => c.path === '/projects/shop/databases').length
    jobs.apply({
      type: 'job_events',
      events: [
        {
          event: 'finished',
          job: {
            ...job,
            state: 'succeeded',
            steps: [{ job: 'delete_database', event: 'step', step: 'drop' }],
            result: { kind: 'delete_database', database: { name: 'shop_test', filestore_removed: true } },
          },
        },
      ],
    })
    await vi.waitFor(() => expect(screen.getByTestId('job-outcome')).toHaveTextContent('Deleted shop_test.'))
    expect(within(dialog()).queryByRole('button', { name: 'Cancel job' })).toBeNull()
    await vi.waitFor(() => expect(calls.filter((c) => c.path === '/projects/shop/databases').length).toBe(listsBefore + 1))

    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Close' }))
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('checks the create form before sending it', async () => {
    const { calls } = renderPage({ 'POST /projects/shop/databases': [202, databaseJob(6, 'create_database', 'shop_new')] })
    await fireEvent.click(await screen.findByRole('button', { name: 'New database…' }))
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Create' }))
    expect(within(dialog()).getByText('Enter a name.')).toBeInTheDocument()
    expect(within(dialog()).getByText('Enter a password.')).toBeInTheDocument()
    expect(calls.some((c) => c.method === 'POST')).toBe(false)

    await fireEvent.input(within(dialog()).getByLabelText('Database name'), { target: { value: 'shop_new' } })
    await fireEvent.input(within(dialog()).getByLabelText('Admin password'), { target: { value: 'secret' } })
    await fireEvent.input(within(dialog()).getByLabelText('Modules to install'), { target: { value: 'sale, Bad' } })
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Create' }))
    expect(within(dialog()).getByText('Not a module name: Bad')).toBeInTheDocument()
    expect(calls.some((c) => c.method === 'POST')).toBe(false)

    await fireEvent.input(within(dialog()).getByLabelText('Modules to install'), { target: { value: 'sale stock' } })
    await fireEvent.input(within(dialog()).getByLabelText('Country'), { target: { value: 'BE' } })
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Create' }))
    await vi.waitFor(() => expect(calls.some((c) => c.method === 'POST')).toBe(true))
    expect(calls.find((c) => c.method === 'POST')?.body).toEqual({
      name: 'shop_new',
      password: 'secret',
      demo: false,
      modules: ['sale', 'stock'],
      language: null,
      country: 'BE',
      login: null,
    })
  })

  it('offers to stop the instances using a database it copies, and shows a refusal', async () => {
    const { calls } = renderPage({
      'POST /projects/shop/databases/shop_main/duplicate': [409, { error: 'database_in_use', message: 'main runs on shop_main' }],
    })
    await fireEvent.click(within(await vi.waitFor(() => row('shop_main'))).getByRole('button', { name: 'Make a copy' }))
    expect(within(dialog()).getByLabelText('Name of the copy')).toHaveValue('shop_main_copy')
    expect(within(dialog()).getByText(/main runs on it/)).toBeInTheDocument()
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Make the copy' }))
    await vi.waitFor(() => expect(within(dialog()).getByRole('alert')).toHaveTextContent('main runs on shop_main'))
    expect(calls.at(-1)?.body).toEqual({ name: 'shop_main_copy', neutralize: false, stop_instances: false })

    await fireEvent.click(within(dialog()).getByLabelText(/Stop the Odoo servers using it/))
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Make the copy' }))
    await vi.waitFor(() => expect(calls.at(-1)?.body).toMatchObject({ stop_instances: true }))
  })

  it('shows a job started elsewhere and blocks actions on its database', async () => {
    const jobs = new JobsStore()
    jobs.upsert(databaseJob(8, 'backup_database', 'shop_main'))
    renderPage({}, jobs)
    const main = await vi.waitFor(() => row('shop_main'))
    expect(within(main).getByText('Back up database…')).toBeInTheDocument()
    for (const name of ['Back up now', 'Back up…', 'Save restore point', 'Make a copy', 'Delete']) {
      expect(within(main).getByRole('button', { name })).toBeDisabled()
    }
    expect(within(row('shop_test')).getByRole('button', { name: 'Back up now' })).toBeEnabled()

    await fireEvent.click(screen.getByRole('button', { name: 'Show progress' }))
    expect(within(dialog()).getByRole('heading', { name: 'Back up database' })).toBeInTheDocument()
    expect(within(dialog()).getByText('Starting…')).toBeInTheDocument()
    await fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('explains an unusable PostgreSQL server and turns off creating', async () => {
    const check = envReport().checks.find((c) => c.id === 'postgresql')
    if (!check) throw new Error('no postgresql check')
    renderPage({
      'GET /projects/shop/databases': [
        200,
        databaseList([], {
          error: { ...check, status: 'error', summary: 'PostgreSQL is not reachable', details: ['/run/postgresql: no socket'] },
        }),
      ],
    })
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('PostgreSQL is not reachable')
    expect(within(alert).getByRole('link', { name: 'Check this machine' })).toHaveAttribute('href', '/environment')
    expect(screen.getByRole('button', { name: 'New database…' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Restore a backup…' })).toBeDisabled()
    expect(screen.queryByText(/No databases yet/)).toBeNull()
  })

  it('says what to do when there are no databases, restore points or backups yet', async () => {
    renderPage({
      'GET /projects/shop/databases': [200, databaseList([])],
      'GET /projects/shop/backups': [200, []],
      'GET /projects/shop/snapshots': [200, []],
    })
    expect(await screen.findByText('No databases yet')).toBeInTheDocument()
    expect(screen.getByText(/Make an empty one with/)).toHaveTextContent('New database…')
    const snapshots = screen.getByTestId('snapshots-section')
    await vi.waitFor(() => expect(snapshots).toHaveTextContent('No restore points yet.'))
    expect(snapshots).toHaveTextContent('Save restore point')
    expect(screen.getByTestId('backups-section')).toHaveTextContent('No backups yet. Back up now on a database')
  })

  it('says the database filter hides every database instead of "none yet"', async () => {
    renderPage({ 'GET /projects/shop/databases': [200, databaseList([], { filter: '^shop_.*$', hidden: 2 })] })
    expect(await screen.findByText('No databases this project can use')).toBeInTheDocument()
    expect(screen.getByText(/hides 2/)).toBeInTheDocument()
  })

  it('restores an uploaded file with a name taken from it', async () => {
    renderPage()
    await fireEvent.click(await screen.findByRole('button', { name: 'Restore a backup…' }))
    const file = new File(['PK'], 'shop prod 2026.zip', { type: 'application/zip' })
    await fireEvent.change(within(dialog()).getByLabelText('Backup file'), { target: { files: [file] } })
    expect(within(dialog()).getByLabelText('Database name')).toHaveValue('shop_prod_2026')
    expect(within(dialog()).getByRole('radio', { name: /^Neutralize Odoo/ })).toBeChecked()
    expect(within(dialog()).getByLabelText(/It is a copy/)).toBeChecked()
  })

  it('badges client-safe databases and makes one safe from its report', async () => {
    const report = { level: 'neutralize', applied_at: '2026-12-05T10:00:00Z', steps: [{ step: 'mail_servers', rows: 2 }] }
    const { calls } = renderPage({
      'GET /projects/shop/databases': [200, databaseList([database('shop_main', { instances: ['main'] }), database('shop_copy')])],
      'GET /projects/shop/databases/shop_main/safety': [200, { database: 'shop_main', neutralized: false }],
      'GET /projects/shop/databases/shop_copy/safety': [200, { database: 'shop_copy', neutralized: true, level: 'neutralize', report }],
      'POST /projects/shop/databases/shop_copy/make-safe': [202, databaseJob(5, 'make_database_safe', 'shop_copy')],
    })
    const badge = await vi.waitFor(() => within(row('shop_copy')).getByTestId('safety-badge'))
    expect(badge).toHaveTextContent('Client-safe')
    expect(badge).toHaveAttribute('title', 'Made client-safe: Neutralize')
    expect(within(row('shop_main')).queryByTestId('safety-badge')).toBeNull()

    await fireEvent.click(badge)
    expect(within(dialog()).getByTestId('safety-report')).toHaveTextContent('Outgoing mail servers switched off')
    expect(within(dialog()).queryByRole('radio', { name: /Keep its links/ })).toBeNull()
    await fireEvent.click(within(dialog()).getByRole('radio', { name: /^Neutralize \+ dev logins Also/ }))
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Make safe' }))
    await vi.waitFor(() =>
      expect(calls.at(-1)).toMatchObject({ path: '/projects/shop/databases/shop_copy/make-safe', body: { safety: 'dev-logins', stop_instances: false } }),
    )
  })

  it('offers Make safe on a live database in advanced mode and says what is live', async () => {
    renderPage({ 'GET /projects/shop/databases/shop_main/safety': [200, { database: 'shop_main', neutralized: false }] })
    const main = await vi.waitFor(() => row('shop_main'))
    await fireEvent.click(within(main).getByRole('button', { name: 'Make safe…' }))
    await vi.waitFor(() => expect(within(dialog()).getByTestId('safety-current')).toHaveTextContent('Not neutralized'))
    // Advanced mode lists the steps; the instance on it can be stopped for the job.
    expect(within(dialog()).getByTestId('safety-steps').querySelectorAll('li')).toHaveLength(6)
    expect(within(dialog()).getByLabelText(/Stop the Odoo servers using it/)).toBeInTheDocument()
    // Not Odoo: nothing to make safe.
    expect(within(row('shop_test')).queryByRole('button', { name: 'Make safe…' })).toBeNull()
  })

  it('copies a database at a client-safe level', async () => {
    const { calls } = renderPage({
      'POST /projects/shop/databases/shop_main/duplicate': [202, databaseJob(6, 'duplicate_database', 'shop_main_copy')],
    })
    await fireEvent.click(within(await vi.waitFor(() => row('shop_main'))).getByRole('button', { name: 'Make a copy' }))
    expect(within(dialog()).getByRole('radio', { name: /Keep its links to the outside/ })).toBeChecked()
    await fireEvent.click(within(dialog()).getByRole('radio', { name: /^Neutralize \+ dev logins \+ anonymize/ }))
    await fireEvent.click(within(dialog()).getByRole('button', { name: 'Make the copy' }))
    await vi.waitFor(() =>
      expect(calls.at(-1)?.body).toEqual({ name: 'shop_main_copy', neutralize: true, safety: 'anonymize', stop_instances: false }),
    )
  })
})
