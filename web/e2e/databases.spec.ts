import type { Page } from '@playwright/test'
import { expect, seriousViolations, test } from './fixtures'

// The e2e service has no PostgreSQL server, so the database routes are
// answered here; the request flows themselves are covered by Vitest and
// the server's own tests.
const settings = { socket_dirs: ['/run/postgresql'], port: 5432, user: 'dev', password_set: false, ssl_mode: 'prefer' }
const databases = {
  databases: [
    {
      name: 'shop_main',
      valid_name: true,
      odoo: true,
      odoo_series: '19.0',
      odoo_version: '19.0.1.3',
      size_bytes: 25_165_824,
      last_modified: '2026-11-26T09:05:00Z',
      instances: ['main'],
    },
    { name: 'scratch', valid_name: true, odoo: false, size_bytes: 8_000_000, instances: [] },
  ],
  hidden: 0,
  settings,
}
const snapshots = [
  {
    name: 'shop_main__snap_20261126090500',
    database: 'shop_main',
    created_at: Date.UTC(2026, 10, 26, 9, 5),
    filestore: true,
    broken: false,
    size: 25_165_824,
  },
]
const backups = [
  { file: 'shop_main_20261126-090500.zip', database: 'shop_main', format: 'zip', size: 4_200_000, modified_at: Date.UTC(2026, 10, 26, 9, 5) },
]

async function mockDatabases(page: Page): Promise<void> {
  const json = (body: unknown) => ({ status: 200, contentType: 'application/json', body: JSON.stringify(body) })
  await page.route('**/api/v1/projects/shop/databases', (route) =>
    route.request().method() === 'GET' ? route.fulfill(json(databases)) : route.fallback(),
  )
  await page.route('**/api/v1/projects/shop/snapshots', (route) => route.fulfill(json(snapshots)))
  await page.route('**/api/v1/projects/shop/backups', (route) => route.fulfill(json(backups)))
  await page.route('**/api/v1/projects/shop/postgres/log*', (route) => route.fulfill(json(pgLog)))
  await page.route('**/api/v1/projects/shop/postgres/activity', (route) => route.fulfill(json(pgActivity)))
}

const pgSession = {
  user: 'dev',
  client: null,
  query_truncated: false,
  hidden: false,
  connected_ms: 600_000,
  wait_event_type: null,
  wait_event: null,
  waiting_on_lock: false,
  blocked_by: [],
  long: false,
  instances: ['main'],
  database: 'shop_main',
}
const pgActivity = {
  sessions: [
    {
      ...pgSession,
      pid: 501,
      application: 'odoo-4242',
      state: 'active',
      query: 'SELECT pg_sleep(60) /* a very long report query that goes on and on past the width of a phone screen */',
      query_ms: 65_000,
      transaction_ms: 65_000,
      state_ms: 65_000,
      long: true,
    },
    {
      ...pgSession,
      pid: 502,
      application: 'odoo-4243',
      state: 'active',
      query: 'UPDATE res_partner SET name = name WHERE id = 1',
      query_ms: 1200,
      transaction_ms: 1200,
      state_ms: 1200,
      wait_event_type: 'Lock',
      wait_event: 'transactionid',
      waiting_on_lock: true,
      blocked_by: [503],
    },
    {
      ...pgSession,
      pid: 503,
      application: 'odoo-4244',
      state: 'idle in transaction',
      query: 'UPDATE res_partner SET name = name WHERE id = 1',
      query_ms: 3000,
      transaction_ms: 3000,
      state_ms: 2900,
    },
    { ...pgSession, pid: 504, application: 'odoo-4245', state: 'idle', query: 'COMMIT', query_ms: 10, transaction_ms: null, state_ms: 9000 },
  ],
  omitted: 0,
  databases: ['shop_main', 'scratch'],
  long_query_ms: 5000,
  error: null,
  settings,
}

const pgLog = {
  source: 'file',
  unit: null,
  container: null,
  path: '/var/log/postgresql/postgresql-16-main.log',
  configured: null,
  found: ['/var/log/postgresql/postgresql-16-main.log'],
  status: 'ok',
  message: null,
  hint: null,
  stream: 1,
  records: [
    {
      seq: 1,
      timestamp: '2026-11-27T10:15:01.123Z',
      pid: 42,
      level: 'error',
      db: 'shop_main',
      logger: 'postgresql',
      message: 'relation "x" does not exist\nSTATEMENT:  SELECT * FROM x',
      locations: [],
      exceptions: [],
      truncated: false,
    },
  ],
  skipped: 0,
  next: 2,
}

test('the database page lists databases and opens dialogs that keep focus', async ({ page, signIn }) => {
  await mockDatabases(page)
  await signIn()
  await page.goto('/projects/shop')
  await page.getByRole('link', { name: 'Databases' }).click()
  await expect(page).toHaveURL(/\/projects\/shop\/databases$/)
  await expect(page.getByRole('heading', { level: 1, name: 'Databases' })).toBeVisible()

  const main = page.getByRole('row', { name: /^shop_main/ })
  await expect(main.getByRole('cell', { name: '19.0.1.3' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Download' })).toBeHidden()
  await page.getByTestId('backups-section').locator('summary').click()
  await expect(page.getByRole('link', { name: 'Download' })).toHaveAttribute(
    'href',
    '/api/v1/projects/shop/backups/shop_main_20261126-090500.zip',
  )

  const del = main.getByRole('button', { name: 'Delete' })
  await del.click()
  const dialog = page.getByRole('dialog', { name: 'Delete database' })
  await expect(dialog).toBeVisible()
  // Tab stays inside the dialog.
  for (let i = 0; i < 6; i++) await page.keyboard.press('Tab')
  await expect(dialog.locator(':focus')).toHaveCount(1)
  await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toBeDisabled()
  await dialog.getByLabel(/to confirm/).fill('shop_main')
  await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toBeEnabled()
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await expect(del).toBeFocused()
})

test('Back up now starts an Odoo .zip backup without a dialog and shows it in the row', async ({ page, signIn }) => {
  await mockDatabases(page)
  let body: unknown = null
  await page.route('**/api/v1/projects/shop/databases/shop_main/backup', (route) => {
    body = route.request().postDataJSON()
    const job = { id: 41, kind: 'backup_database', project: 'shop', database: 'shop_main', state: 'running', started_at: 1, steps: [], output: [], output_dropped: 0 }
    return route.fulfill({ status: 202, contentType: 'application/json', body: JSON.stringify(job) })
  })
  await signIn()
  await page.goto('/projects/shop/databases')
  const main = page.getByRole('row', { name: /^shop_main/ })
  await main.getByRole('button', { name: 'Back up now' }).click()
  await expect(main.getByRole('status')).toHaveText(/Backing up…/)
  expect(body).toEqual({ format: 'zip' })
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(main.getByRole('button', { name: 'Back up now' })).toBeDisabled()
  await expect(main.getByRole('button', { name: 'Back up…' })).toHaveCount(0)
  expect(await seriousViolations(page)).toEqual([])
})

for (const scheme of ['light', 'dark'] as const) {
  test(`database page and its dialog have no serious accessibility violations (${scheme})`, async ({ page, signIn }) => {
    await page.emulateMedia({ colorScheme: scheme })
    await mockDatabases(page)
    await signIn()
    await page.goto('/projects/shop/databases')
    await expect(page.getByRole('row', { name: /^shop_main/ })).toBeVisible()
    expect(await seriousViolations(page)).toEqual([])

    await page.getByRole('button', { name: 'New database…' }).click()
    await expect(page.getByRole('dialog', { name: 'New database' })).toBeVisible()
    const create = page.getByRole('dialog').getByRole('button', { name: 'Create' })
    await create.click()
    await expect(page.getByText('Enter a password.')).toBeVisible()
    // With the pointer on it: a filled button keeps its own background.
    await create.hover()
    expect(await seriousViolations(page)).toEqual([])
  })
}

for (const scheme of ['light', 'dark'] as const) {
  test(`the PostgreSQL server log has no serious accessibility violations (${scheme})`, async ({ page, signIn }) => {
    await page.emulateMedia({ colorScheme: scheme })
    await mockDatabases(page)
    await signIn()
    await page.goto('/projects/shop/databases')
    await page.getByRole('switch', { name: 'Show advanced options' }).click()
    await page.getByRole('button', { name: 'Show log' }).click()
    await expect(page.getByText('relation "x" does not exist')).toBeVisible()
    await page.getByRole('button', { name: 'Change…' }).click()
    await expect(page.getByRole('combobox', { name: 'Log file' })).toBeVisible()
    expect(await seriousViolations(page)).toEqual([])
  })
}

for (const scheme of ['light', 'dark'] as const) {
  test(`live activity shows long queries and locks without serious accessibility violations (${scheme})`, async ({ page, signIn }) => {
    await page.emulateMedia({ colorScheme: scheme })
    await mockDatabases(page)
    await signIn()
    await page.goto('/projects/shop/databases')
    await page.getByRole('switch', { name: 'Show advanced options' }).click()
    await page.getByRole('button', { name: 'Show activity' }).click()
    await expect(page.getByTestId('activity-summary')).toContainText('1 waiting for a lock')
    const rows = page.getByTestId('activity-session')
    await expect(rows).toHaveCount(3)
    await expect(rows.first()).toHaveAttribute('data-long', 'true')
    await expect(page.getByText('Waiting for a lock held by PID 503')).toBeVisible()
    await page.getByLabel('Show idle connections').check()
    await expect(rows).toHaveCount(4)
    await rows.first().locator('summary').click()
    expect(await seriousViolations(page)).toEqual([])
  })
}

test('the database page fits a phone screen', async ({ page, signIn }) => {
  await page.setViewportSize({ width: 360, height: 800 })
  await mockDatabases(page)
  await signIn()
  await page.goto('/projects/shop/databases')
  await expect(page.getByRole('row', { name: /^shop_main/ })).toBeVisible()
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)
  expect(overflow).toBeLessThanOrEqual(0)
  await page.getByRole('switch', { name: 'Show advanced options' }).click()
  await page.getByRole('button', { name: 'Show log' }).click()
  await expect(page.getByTestId('postgres-log-path')).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0)
  await page.getByRole('button', { name: 'Show activity' }).click()
  await page.getByTestId('activity-session').first().locator('summary').click()
  await expect(page.getByTestId('activity-session').first().locator('pre')).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0)
  await page.getByRole('button', { name: 'Restore a backup…' }).click()
  const dialog = page.getByRole('dialog', { name: 'Restore a backup' })
  await expect(dialog).toBeInViewport()
  await expect(dialog.getByRole('button', { name: 'Upload and restore' })).toBeInViewport()
})
