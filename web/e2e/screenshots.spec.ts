// Makes the screenshots of the Help pages and the README (public/help/*.png)
// from the real app. Not part of the normal run: `pnpm help:screenshots`
// after `pnpm build && cargo build -p odhive`, then rebuild so the UI embeds them.
import { spawn } from 'node:child_process'
import { mkdirSync } from 'node:fs'
import { connect } from 'node:net'
import { dirname, join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import type { Page } from '@playwright/test'
import type {
  Containers,
  FeatureInfo,
  FeatureList,
  ModuleDetail,
  ModuleIndexList,
  ModuleSummary,
  OdooContainers, RunRecord, TestResult, TestResults } from '../src/lib/api'
import { SCREENSHOT_SIZE } from '../src/lib/help/topics'
import { binary, odhiveEnv } from './env'
import { card, expect, test } from './fixtures'

const out = join(dirname(fileURLToPath(import.meta.url)), '../public/help')
const themes = ['light', 'dark'] as const

test.skip(!process.env.HELP_SCREENSHOTS, 'set HELP_SCREENSHOTS=1 (pnpm help:screenshots) to make the Help screenshots')
test.use({ viewport: SCREENSHOT_SIZE, deviceScaleFactor: 1 })

/** Saves the page in both themes as `<name>-light.png` and `<name>-dark.png`. */
async function shoot(page: Page, name: string) {
  // No notifications over the picture.
  const dismiss = page.getByRole('button', { name: 'Dismiss notification' })
  while ((await dismiss.count()) > 0) await dismiss.first().click()
  // The test's temporary folder reads as an everyday one.
  await page.evaluate(() => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      node.textContent = (node.textContent ?? '')
        .replace(/\/\S*odhive-e2e-[^/\s]+\/odoo-src/g, '/home/you/src/odoo-19.0')
        .replace(/\/\S*odhive-e2e-[^/\s]+\/OdHive/g, '/home/you/OdHive')
        .replace(/\/\S*\/target\/(?:debug|release)\/odhive/g, '/usr/bin/odhive')
    }
  })
  for (const theme of themes) {
    await page.evaluate((value) => {
      document.documentElement.dataset.theme = value
    }, theme)
    // No caret, hover or focus ring in the picture.
    await page.mouse.move(0, 0)
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
    await page.screenshot({ path: join(out, `${name}-${theme}.png`), animations: 'disabled', caret: 'hide' })
  }
  await page.evaluate(() => {
    document.documentElement.dataset.theme = 'light'
  })
}

test('Getting started screenshots', async ({ page, signIn }) => {
  test.setTimeout(180_000)
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  await signIn()

  await page.getByRole('link', { name: 'New project' }).first().click()
  await page.getByRole('radio', { name: /Odoo 19\.0 · odoo-19\.0/ }).check()
  await shoot(page, 'new-project-odoo')

  await page.getByRole('button', { name: 'Next' }).click()
  await expect(page.getByRole('heading', { name: /Step 2 of 3/ })).toBeVisible()
  await page.getByRole('button', { name: 'Next' }).click()
  await page.getByLabel('Project name').fill('sales')
  await expect(page.getByTestId('wizard-summary')).toContainText('sales_main')
  await shoot(page, 'new-project-create')

  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name: 'sales is ready' })).toBeVisible({ timeout: 120_000 })
  await page.getByRole('region', { name: 'sales is ready' }).getByRole('link', { name: 'Dashboard' }).click()
  const project = card(page, 'sales')
  await project.getByRole('button', { name: 'Start' }).click()
  await expect(project).toHaveAttribute('data-state', 'running', { timeout: 30_000 })
  await page.getByRole('article', { name: 'sales', exact: true }).scrollIntoViewIfNeeded()
  await shoot(page, 'dashboard-running')
  await project.getByRole('button', { name: 'Stop' }).click()
  await expect(project).toHaveAttribute('data-state', 'stopped', { timeout: 30_000 })
})

// The feature screenshots (Help topics and the README). Mail, modules, the
// preset review and AI activity are the service's own answers; what needs
// PostgreSQL, git branches or a container engine — which the e2e service
// doesn't have — is answered here with an everyday example.

const json = (body: unknown) => ({ status: 200, contentType: 'application/json', body: JSON.stringify(body) })

/** Sends one mail over SMTP to the catcher on `port`. */
function sendMail(port: number, from: string, to: string, data: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const socket = connect(port, '127.0.0.1')
    const commands = ['EHLO screenshots', `MAIL FROM:<${from}>`, `RCPT TO:<${to}>`, 'DATA', `${data}\r\n.`, 'QUIT']
    let buffer = ''
    socket.setEncoding('utf8')
    socket.on('data', (chunk: string) => {
      buffer += chunk
      for (let end = buffer.indexOf('\r\n'); end >= 0; end = buffer.indexOf('\r\n')) {
        const line = buffer.slice(0, end)
        buffer = buffer.slice(end + 2)
        // Only the last line of a reply (code and a space) moves on.
        if (!/^\d{3} /.test(line)) continue
        if (!/^[23]/.test(line)) {
          socket.destroy()
          reject(new Error(`SMTP refused: ${line}`))
          return
        }
        const next = commands.shift()
        if (next === undefined) {
          socket.end()
          resolve()
          return
        }
        socket.write(`${next}\r\n`)
      }
    })
    socket.on('error', reject)
  })
}

function mail(from: string, to: string, subject: string, body: string): string {
  return [
    `From: ${from}`,
    `To: ${to}`,
    `Subject: ${subject}`,
    'MIME-Version: 1.0',
    'Content-Type: text/plain; charset=utf-8',
    '',
    body,
  ].join('\r\n')
}

test('Mail screenshot', async ({ page, request, e2e, signIn }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  const headers = { Authorization: `Bearer ${e2e.token}`, 'X-OdHive': '1' }
  await request.put(`${e2e.baseURL}/api/v1/projects/shop/mail-settings`, { headers, data: { catch: true } })
  await request.delete(`${e2e.baseURL}/api/v1/projects/shop/mail`, { headers })
  const { port } = (await (await request.get(`${e2e.baseURL}/api/v1/projects/shop/mail`, { headers })).json()) as { port: number }
  const company = 'My Company <noreply@shop.example>'
  await sendMail(port, 'noreply@shop.example', 'deco.addict@example.com', mail(company, 'Deco Addict <deco.addict@example.com>', 'My Company Quotation (Ref S00042)', 'Hello,\r\n\r\nYour quotation S00042 amounting in $ 1,750.00 is ready for review.\r\n\r\nDo not hesitate to contact us if you have any questions.\r\n\r\n--\r\nMitchell Admin'))
  await sendMail(port, 'noreply@shop.example', 'marc.demo@example.com', mail(company, 'Marc Demo <marc.demo@example.com>', 'Welcome to My Company!', 'Dear Marc Demo,\r\n\r\nYou have been invited by Mitchell Admin to connect on My Company.\r\n\r\nAccept the invitation to set up your account.'))
  await sendMail(port, 'noreply@shop.example', 'admin@shop.example', mail(company, 'Mitchell Admin <admin@shop.example>', 'Password reset', 'Dear Mitchell Admin,\r\n\r\nA password reset was requested for the account linked to this email.\r\n\r\nYou may change your password by following the link in this message; it stays valid for 24 hours.\r\n\r\nIf you did not ask for it, you can safely ignore this email.'))
  try {
    await signIn()
    await page.goto('/projects/shop/mail')
    await expect(page.getByText('Password reset').first()).toBeVisible()
    await page.getByText('Password reset').first().click()
    await expect(page.getByText('stays valid for 24 hours')).toBeVisible()
    await shoot(page, 'mail-inbox')
  } finally {
    await request.delete(`${e2e.baseURL}/api/v1/projects/shop/mail`, { headers })
    await request.put(`${e2e.baseURL}/api/v1/projects/shop/mail-settings`, { headers, data: { catch: false } })
  }
})

test('Modules screenshot', async ({ page, signIn }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  const addons = '/home/you/work/shop/addons'
  const databases = [{ name: 'shop_main', instances: ['main'], series: '19.0', error: null }]
  const row = (technical_name: string, name: string, summary: string, state: ModuleSummary['states'][string]): ModuleSummary => ({
    technical_name,
    name,
    version: '19.0.1.0.0',
    summary,
    category: 'Sales',
    source: 'custom',
    application: false,
    installable: true,
    shadowed: 0,
    problems: false,
    in_cycle: false,
    states: { shop_main: state },
  })
  const list: ModuleIndexList = {
    modules: [
      row('shop_delivery', 'Shop Delivery', 'Delivery slots on sales orders', { state: 'installed', installed_version: '19.0.1.0.0', needs_update: false }),
      row('shop_invoice_qr', 'Shop Invoice QR', 'A payment QR code on every invoice', { state: 'uninstalled', installed_version: null, needs_update: false }),
      row('shop_sale', 'Shop Sales', 'Quotation rules and discounts of the shop', { state: 'installed', installed_version: '19.0.0.9.0', needs_update: true }),
    ],
    total: 3,
    categories: ['Sales'],
    databases,
    cycles: [],
  }
  const detail: ModuleDetail = {
    module: {
      technical_name: 'shop_sale',
      path: `${addons}/shop_sale`,
      source: 'custom',
      manifest: {
        name: 'Shop Sales',
        version: '19.0.1.0.0',
        summary: 'Quotation rules and discounts of the shop',
        category: 'Sales',
        author: 'My Company',
        depends: ['sale_management', 'stock'],
        license: 'LGPL-3',
        auto_install: false,
        application: false,
        installable: true,
      },
      shadowed: [],
    },
    dependencies: {
      depends: ['sale_management', 'stock'],
      used_by: ['shop_delivery', 'shop_invoice_qr'],
      used_by_all: ['shop_delivery', 'shop_invoice_qr'],
      problems: {},
      in_cycle: false,
    },
    tree: {
      root: {
        name: 'shop_sale',
        depends: [
          { name: 'sale_management', depends: [{ name: 'sale', depends: [{ name: 'sales_team' }, { name: 'account' }] }] },
          { name: 'stock', depends: [{ name: 'product' }, { name: 'barcodes' }] },
        ],
      },
      truncated: false,
    },
    databases,
    states: { shop_main: { state: 'installed', installed_version: '19.0.0.9.0', needs_update: true } },
  } as ModuleDetail
  await page.route('**/api/v1/projects/shop/module-index?*', (route) => route.fulfill(json(list)))
  await page.route('**/api/v1/projects/shop/module-index', (route) => route.fulfill(json(list)))
  await page.route('**/api/v1/projects/shop/module-index/shop_sale', (route) => route.fulfill(json(detail)))
  await signIn()
  await page.goto('/projects/shop/modules')
  const rowButton = page.getByRole('region', { name: 'Module list' }).getByRole('button', { name: /^Shop Sales shop_sale/ })
  await expect(rowButton).toBeVisible()
  await rowButton.click()
  await expect(page.getByRole('region', { name: 'Module', exact: true }).getByRole('heading', { name: 'Shop Sales' })).toBeVisible()
  await shoot(page, 'modules')
})

test('Test runner screenshot', async ({ page, signIn }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  const now = Date.now()
  const run = (id: string, minutes: number, extra: Partial<RunRecord>): RunRecord => ({
    id,
    chrome: true,
    database: 'odhive_test_4f2a9c1e07b3d566',
    modules: ['shop_sale'],
    scope: { kind: 'module', module: 'shop_sale' },
    spec: '/shop_sale',
    started_at: now - minutes * 60_000,
    finished_at: now - minutes * 60_000 + 48_000,
    status: 'passed',
    counts: { passed: 6, failed: 0, errors: 0, skipped: 0, total: 6, unfinished: 0 },
    ...extra,
  })
  const runs = [
    run('r3', 2, { status: 'failed', counts: { passed: 5, failed: 1, errors: 0, skipped: 0, total: 6, unfinished: 0 } }),
    run('r2', 25, { watch: true }),
    run('r1', 70, {}),
  ]
  const passed = (cls: string, method: string, ms: number): TestResult => ({ class: cls, method, module: 'shop_sale', status: 'passed', time_ms: ms })
  const results: TestResults = {
    counts: runs[0]?.counts as TestResults['counts'],
    tests: [
      passed('TestSaleDiscount', 'test_discount_applies_to_lines', 84),
      {
        class: 'TestSaleDiscount',
        method: 'test_discount_capped_at_30_percent',
        module: 'shop_sale',
        status: 'failed',
        time_ms: 61,
        failures: [
          {
            kind: 'fail',
            message: 'AssertionError: 35.0 != 30.0',
            traceback:
              'Traceback (most recent call last):\n  File "/home/you/work/shop/addons/shop_sale/tests/test_discount.py", line 42, in test_discount_capped_at_30_percent\n    self.assertEqual(order.order_line.discount, 30.0)\nAssertionError: 35.0 != 30.0',
            locations: [{ path: '/home/you/work/shop/addons/shop_sale/tests/test_discount.py', line: 42, function: 'test_discount_capped_at_30_percent' }],
          },
        ],
      },
      passed('TestSaleDiscount', 'test_no_discount_without_rule', 37),
      passed('TestSaleOrder', 'test_confirm_sends_mail', 212),
      passed('TestSaleOrder', 'test_order_reference', 18),
      passed('TestSaleOrder', 'test_quotation_validity', 29),
    ],
  }
  await page.route('**/api/v1/projects/shop/test-runs', (route) =>
    route.request().method() === 'GET' ? route.fulfill(json(runs)) : route.fallback(),
  )
  await page.route('**/api/v1/projects/shop/test-runs/r3/results', (route) => route.fulfill(json(results)))
  await page.route('**/api/v1/projects/shop/test-watch', (route) =>
    route.request().method() === 'GET' ? route.fulfill(json({ enabled: true, databases: [] })) : route.fallback(),
  )
  await signIn()
  await page.goto('/projects/shop/tests')
  await expect(page.getByText('test_discount_capped_at_30_percent', { exact: true })).toBeVisible()
  await shoot(page, 'tests')
})

test('Features screenshot', async ({ page, signIn, request, e2e }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  const headers = { Authorization: `Bearer ${e2e.token}`, 'X-OdHive': '1' }
  const project = (await (await request.get(`${e2e.baseURL}/api/v1/projects/shop`, { headers })).json()) as { path: string }
  const addons = join(project.path, 'addons')
  const feature = (name: string, extra: Partial<FeatureInfo> = {}): FeatureInfo => ({
    name,
    branch: `feature/${name}`,
    base: '19.0',
    instance: 'main',
    database: `shop_${name}`,
    repos: [addons],
    current: false,
    repo_states: [{ repo: addons, branch_exists: true, merged: false, checked_out: false, stashed: false }],
    ...extra,
  })
  const features: FeatureList = {
    current: 'invoice-qr',
    features: [
      feature('invoice-qr', {
        current: true,
        last_used: Date.now() - 600_000,
        repo_states: [{ repo: addons, branch_exists: true, merged: false, checked_out: true, stashed: false }],
      }),
      feature('delivery-slots', {
        last_used: Date.now() - 26 * 3_600_000,
        repo_states: [{ repo: addons, branch_exists: true, merged: false, checked_out: false, stashed: true }],
      }),
      feature('discount-cap', {
        last_used: Date.now() - 4 * 86_400_000,
        repo_states: [{ repo: addons, branch_exists: true, merged: true, checked_out: false, stashed: false }],
      }),
    ],
    repos: {
      problems: [],
      repos: [
        {
          root: addons,
          addons_paths: [addons],
          branch: 'feature/invoice-qr',
          branches: ['19.0', 'feature/invoice-qr', 'feature/delivery-slots', 'feature/discount-cap'],
          branches_total: 4,
          dirty: [{ code: ' M', path: 'shop_invoice_qr/models/account_move.py' }],
          dirty_total: 1,
        },
      ],
    },
  }
  await page.route('**/api/v1/projects/shop/features', (route) =>
    route.request().method() === 'GET' ? route.fulfill(json(features)) : route.fallback(),
  )
  await signIn()
  await page.goto('/projects/shop/features')
  await expect(page.getByText('stashed work')).toBeVisible()
  await shoot(page, 'features')
})

test('Preset import screenshot', async ({ page, signIn }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  await signIn()
  await page.goto('/new/preset')
  await page.getByLabel('Or paste it').fill(`format = 1
name = "shop"
description = "The shop team's Odoo 19 setup."

[odoo]
version = "19.0"
edition = "community"

[dev]
reload = "auto"
mail_catcher = true

[[repos]]
name = "shop-addons"
url = "https://github.com/my-company/shop-addons.git"
branch = "19.0"

[options]
limit_time_cpu = "120"
limit_time_real = "240"
`)
  await page.getByLabel('Project name').fill('shop2')
  await page.getByRole('button', { name: 'Review' }).click()
  await expect(page.getByRole('button', { name: 'Import' })).toBeVisible()
  await shoot(page, 'preset-review')
})

test('AI activity screenshot', async ({ page, signIn, e2e }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  // An AI tool's session, as a client runs `odhive mcp`: one JSON-RPC message per line.
  const child = spawn(binary(), ['mcp'], { env: odhiveEnv(e2e.home), stdio: ['pipe', 'pipe', 'pipe'] })
  const answers = createInterface({ input: child.stdout })
  const waiting = new Map<number, () => void>()
  answers.on('line', (line) => {
    const id = (JSON.parse(line) as { id?: number }).id
    if (typeof id === 'number') waiting.get(id)?.()
  })
  let next = 0
  const send = (method: string, params: unknown = {}) =>
    new Promise<void>((done) => {
      const id = next++
      waiting.set(id, done)
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`)
    })
  try {
    await send('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'claude-code', version: '2.1.0' } })
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' })}\n`)
    await send('tools/list')
    for (const [name, args] of [
      ['list_projects', {}],
      ['project_status', { project: 'shop' }],
      ['env_check', {}],
      ['list_modules', { project: 'shop' }],
      ['list_mail', { project: 'shop' }],
      ['start_instance', { project: 'shop', instance: 'main' }],
    ] as const) {
      await send('tools/call', { name, arguments: args })
    }
  } finally {
    child.stdin.end()
    await new Promise((done) => child.once('exit', done))
  }
  await signIn()
  await page.goto('/ai-activity')
  await expect(page.getByText('project_status').first()).toBeVisible()
  await page.getByRole('heading', { name: /calls? since OdHive started/ }).evaluate((h) => h.scrollIntoView({ block: 'start' }))
  await page.evaluate(() => window.scrollBy(0, -24))
  await shoot(page, 'ai-activity')
})

test('Client-safe restore screenshot', async ({ page, signIn }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  const settings = { socket_dirs: ['/run/postgresql'], port: 5432, user: 'you', password_set: false, ssl_mode: 'prefer' }
  const databases = {
    databases: [
      { name: 'shop_main', valid_name: true, odoo: true, odoo_series: '19.0', odoo_version: '19.0.1.3', size_bytes: 25_165_824, last_modified: '2026-12-08T09:05:00Z', instances: ['main'] },
    ],
    hidden: 0,
    settings,
  }
  await page.route('**/api/v1/projects/shop/databases', (route) =>
    route.request().method() === 'GET' ? route.fulfill(json(databases)) : route.fallback(),
  )
  await page.route('**/api/v1/projects/shop/databases/*/safety', (route) => route.fulfill(json({ neutralized: false, level: null, report: null })))
  await page.route('**/api/v1/projects/shop/snapshots', (route) => route.fulfill(json([])))
  await page.route('**/api/v1/projects/shop/backups', (route) => route.fulfill(json([])))
  await signIn()
  await page.goto('/projects/shop/databases')
  await page.getByRole('button', { name: 'Restore a backup…' }).click()
  const dialog = page.getByRole('dialog', { name: 'Restore a backup' })
  await expect(dialog).toBeVisible()
  await dialog.getByRole('radio', { name: /^Neutralize \+ dev logins(?! \+)/ }).check()
  await dialog.getByLabel('Database name').fill('acme_prod_copy')
  await shoot(page, 'client-safe-restore')
})

test('Containers screenshot', async ({ page, signIn }) => {
  mkdirSync(out, { recursive: true })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  const containers: Containers = {
    enabled: true,
    engine: { kind: 'podman', version: '5.3.1', rootless: true, socket: '/run/user/1000/podman/podman.sock' },
    problem: null,
    versions: [14, 15, 16, 17, 18].map((major) => ({ major, default: major === 17 })),
    odoo_images: [
      { odoo_major: 19, python: '3.12' },
      { odoo_major: 20, python: '3.13' },
    ],
    containers: [
      { name: 'pg17', major: 17, state: 'running', running: true, port: 15432, loopback_only: true, volume: 'odhive-pg-pg17-data', size: 412_000_000, projects: ['shop', 'sales'] },
      { name: 'pg16', major: 16, state: 'exited', running: false, port: 15433, loopback_only: true, volume: 'odhive-pg-pg16-data', size: 96_000_000, projects: [] },
    ],
  }
  const odoo: OdooContainers = {
    enabled: true,
    problem: null,
    projects: [
      {
        project: 'sales',
        registered: true,
        in_container: true,
        odoo_major: 20,
        python: '3.13',
        venv: 'odhive-odoo-sales-venv',
        venv_size: 331_000_000,
        containers: [{ name: 'odhive-odoo-sales-main', instance: 'main', state: 'running', running: true, http_port: 8070, loopback_only: true }],
      },
    ],
  }
  await page.route('**/api/v1/containers', (route) => (route.request().method() === 'GET' ? route.fulfill(json(containers)) : route.fallback()))
  await page.route('**/api/v1/odoo-containers', (route) => (route.request().method() === 'GET' ? route.fulfill(json(odoo)) : route.fallback()))
  await signIn()
  await page.goto('/environment')
  await expect(page.getByRole('list', { name: 'PostgreSQL containers' })).toContainText('pg17')
  await page.evaluate(() => {
    document.getElementById('containers-heading')?.scrollIntoView({ block: 'start' })
    window.scrollBy(0, 40)
  })
  await shoot(page, 'containers')
})
