// Client-safe restore on a real Odoo (M17): a production-like database (an
// outside mail server, an enabled Stripe provider, a production URL and
// subscription code, a customer with personal data) is refused at start by
// the production check, backed up, deleted and restored at the highest
// safety level (`anonymize`). Started again, it sends no mail, runs no cron
// but Odoo's own clean-up and calls no payment provider; the report and the
// database agree. Environment: see harness.ts.
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooLogin, odooRpc, type Project, requireRealOdoo, startService, until } from './harness'

type ProductionCheck = components['schemas']['ProductionCheck']
type DatabaseSafety = components['schemas']['DatabaseSafety']
type MailList = components['schemas']['MailList']

const PROJECT = 'client'
/** The instance `main` runs on `<project>_main`: first the production copy, then the safe one. */
const DB = 'client_main'
const PROD_URL = 'https://erp.client.example'
const SUBSCRIPTION = 'M2612ODHIVE'
const CUSTOMER_EMAIL = 'jane@client.example'

/**
 * How a payment provider is live: Odoo 19 has `state` (`enabled` / `test` /
 * `disabled`), Odoo 20 dropped it for the boolean `is_live`.
 */
const liveProvider = (fields: Record<string, unknown>) =>
  'state' in fields
    ? { live: { state: 'enabled' }, domain: [['state', '=', 'enabled']], field: 'state', off: 'disabled' }
    : { live: { is_live: true }, domain: [['is_live', '=', true]], field: 'is_live', off: false }

type Rpc = ReturnType<typeof odooRpc>

/**
 * A system parameter's value (`false` when missing or empty), read as a
 * record: Odoo 20 replaced `get_param` / `set_param` by typed methods and
 * keeps the old names out of RPC.
 */
async function getParam(call: Rpc, key: string): Promise<string | false> {
  const [row] = (await call('ir.config_parameter', 'search_read', [[['key', '=', key]]], { fields: ['value'] })) as {
    value: string | false
  }[]
  return row?.value || false
}

/** Sets a system parameter, creating it when missing (see `getParam`). */
async function setParam(call: Rpc, key: string, value: string): Promise<void> {
  const ids = (await call('ir.config_parameter', 'search', [[['key', '=', key]]])) as number[]
  if (ids.length) await call('ir.config_parameter', 'write', [ids, { value }])
  else await call('ir.config_parameter', 'create', [{ key, value }])
}

requireRealOdoo()

test('a client database restored at anonymize sends no mail, runs no cron, calls no payment provider', async () => {
  test.setTimeout(90 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job, running } = service

  /** Waits for `/web/login` on `port` to answer 200. */
  async function loginPage(port: number): Promise<void> {
    await until('/web/login', 5 * MINUTE, async () => {
      const res = await fetch(`http://127.0.0.1:${port}/web/login`, { redirect: 'manual' })
      return res.status === 200 ? true : undefined
    })
  }

  try {
    const source = await test.step('register the Community source', () => service.source())

    const project = await test.step('create the project and set up its venv', async () => {
      const created = await api<Project>('POST', '/projects', { name: PROJECT, community: source.id, python, catch_mail: true })
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, { python }), 30 * MINUTE)
      return created
    })

    await test.step('create the database with Stripe (payment comes along)', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: DB, password: 'admin', modules: ['payment_stripe'] }), 30 * MINUTE)
    })

    const prod = await test.step('make it look like production: mail server, Stripe live, URL, subscription, a customer', async () => {
      // A fresh development database: nothing live yet, so it starts.
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      const run = await running(PROJECT)
      await loginPage(run.port)
      const call = odooRpc(run.port, DB)
      await call('ir.mail_server', 'create', [
        {
          name: 'Client SMTP',
          smtp_host: 'smtp.client.example',
          smtp_port: 587,
          smtp_encryption: 'starttls',
          smtp_user: 'mailer',
          smtp_pass: 'smtp-secret',
        },
      ])
      const [stripe] = (await call('payment.provider', 'search', [[['code', '=', 'stripe']]])) as number[]
      expect(stripe, 'the Stripe provider').toBeDefined()
      const payment = liveProvider((await call('payment.provider', 'fields_get', [['state', 'is_live']])) as Record<string, unknown>)
      await call('payment.provider', 'write', [
        [stripe],
        { ...payment.live, stripe_publishable_key: 'pk_live_odhive_e2e', stripe_secret_key: 'sk_live_odhive_e2e' },
      ])
      for (const [key, value] of [
        ['web.base.url', PROD_URL],
        ['web.base.url.freeze', 'True'],
        ['database.enterprise_code', SUBSCRIPTION],
      ]) {
        await setParam(call, key, value)
      }
      const customer = (await call('res.partner', 'create', [
        { name: 'Jane Client', email: CUSTOMER_EMAIL, phone: '+1 555 0100', street: '1 Client Road', street2: 'Suite 2' },
      ])) as number
      const uuid = await getParam(call, 'database.uuid')
      expect(uuid).toMatch(/^[0-9a-f-]{36}$/)
      return { run, customer, uuid, stripe, payment }
    })

    await test.step('stop; the production check now warns and start is refused', async () => {
      await service.stop(project, [prod.run.pid])
      const check = await api<ProductionCheck>('GET', `/projects/${PROJECT}/instances/main/production-check`)
      expect(check).toMatchObject({ database: DB, exists: true, neutralized: false, warn: true, base_url: PROD_URL })
      expect(check.mail_servers.map((s) => s.host)).toEqual(['smtp.client.example'])
      expect(check.payment_providers).toEqual(['stripe'])
      expect(check.crons).toBeGreaterThan(1)
      await expect(api('POST', `/projects/${PROJECT}/instances/main/start`)).rejects.toThrow(/409.*production_database/)
      expect((await service.instance(PROJECT))?.status.state ?? 'stopped').toBe('stopped')
    })

    const restored = await test.step('back up, delete, restore the backup at anonymize', async () => {
      const done = await job(await api<Job>('POST', `/projects/${PROJECT}/databases/${DB}/backup`, { format: 'zip' }), 15 * MINUTE)
      if (done.result?.kind !== 'backup_database') throw new Error('backup job without a file')
      const zip = await api<Blob>('GET', `/projects/${PROJECT}/backups/${encodeURIComponent(done.result.backup.file)}`)
      await job(await api<Job>('DELETE', `/projects/${PROJECT}/databases/${DB}`, { confirm: DB }), 5 * MINUTE)

      const restore = await job(await api<Job>('POST', `/projects/${PROJECT}/databases/restore?name=${DB}&safety=anonymize`, zip), 15 * MINUTE)
      if (restore.result?.kind !== 'restore_database') throw new Error('restore job without a database')
      const db = restore.result.database
      expect(db).toMatchObject({ name: DB, neutralized: true, new_uuid: true })
      expect(db.dev_password ?? '').toMatch(/^\S{16}$/)
      expect(db.safety?.level).toBe('anonymize')
      // The job's report and the stored one are the same steps and counts.
      const stored = await api<DatabaseSafety>('GET', `/projects/${PROJECT}/databases/${DB}/safety`)
      expect(stored).toMatchObject({ database: DB, neutralized: true, level: 'anonymize' })
      expect(stored.report?.steps).toEqual(db.safety?.steps)
      const rows = new Map((db.safety?.steps ?? []).map((s) => [s.step, s]))
      for (const step of ['subscription_code', 'database_uuid', 'passwords', 'partner_emails', 'partner_phones', 'partner_streets'] as const) {
        expect(rows.get(step)?.skipped ?? null, step).toBeNull()
        expect(rows.get(step)?.rows ?? 0, step).toBeGreaterThan(0)
      }
      return { password: db.dev_password ?? '' }
    })

    const safe = await test.step('start on the restored database: no warning, the development password logs in', async () => {
      const check = await api<ProductionCheck>('GET', `/projects/${PROJECT}/instances/main/production-check`)
      expect(check).toMatchObject({ neutralized: true, warn: false, mail_servers: [], payment_providers: [] })
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      const run = await running(PROJECT)
      await loginPage(run.port)
      expect(await odooLogin(run.port, DB, 'admin', 'admin')).toBe(false)
      expect(typeof (await odooLogin(run.port, DB, 'admin', restored.password))).toBe('number')
      return run
    })
    const call = odooRpc(safe.port, DB, restored.password)

    await test.step('no subscription link, a new UUID, no production URL', async () => {
      const param = (key: string) => getParam(call, key)
      expect(await param('database.enterprise_code')).toBeFalsy()
      const uuid = await param('database.uuid')
      expect(uuid).toMatch(/^[0-9a-f-]{36}$/)
      expect(uuid).not.toBe(prod.uuid)
      expect(String(await param('web.base.url'))).not.toContain('client.example')
    })

    await test.step('the customer is anonymized, the name kept', async () => {
      const [customer] = (await call('res.partner', 'read', [[prod.customer], ['name', 'email', 'phone', 'street', 'street2']])) as Record<
        string,
        unknown
      >[]
      expect(customer).toEqual({
        id: prod.customer,
        name: 'Jane Client',
        email: `partner-${prod.customer}@example.invalid`,
        phone: false,
        street: false,
        street2: false,
      })
    })

    await test.step('sends no mail: only the dead-end server is active, a mail sent now goes nowhere', async () => {
      const servers = (await call('ir.mail_server', 'search_read', [[['active', '=', true]]], { fields: ['smtp_host'] })) as {
        smtp_host: string
      }[]
      expect(servers.every((s) => s.smtp_host === 'invalid'), JSON.stringify(servers)).toBe(true)
      const mail = (await call('mail.mail', 'create', [
        { subject: 'Your invoice', body_html: '<p>Invoice attached</p>', email_to: CUSTOMER_EMAIL },
      ])) as number
      await call('mail.mail', 'send', [[mail]])
      const [state] = (await call('mail.mail', 'read', [[mail], ['state']])) as { state: string }[]
      expect(state?.state).not.toBe('sent')
      const inbox = await api<MailList>('GET', `/projects/${PROJECT}/mail?q=${encodeURIComponent(CUSTOMER_EMAIL)}`)
      expect(inbox.mails).toEqual([])
    })

    await test.step("runs no cron: only Odoo's clean-up is enabled", async () => {
      const [vacuum] = (await call('ir.model.data', 'search_read', [[['module', '=', 'base'], ['name', '=', 'autovacuum_job']]], {
        fields: ['res_id'],
      })) as { res_id: number }[]
      const active = (await call('ir.cron', 'search', [[['active', '=', true]]])) as number[]
      expect(active).toEqual(vacuum ? [vacuum.res_id] : [])
    })

    await test.step('calls no payment provider: Stripe is disabled', async () => {
      const { field, off, domain } = prod.payment
      const [stripe] = (await call('payment.provider', 'read', [[prod.stripe], [field]])) as Record<string, unknown>[]
      expect(stripe?.[field]).toBe(off)
      const live = (await call('payment.provider', 'search', [domain])) as number[]
      expect(live).toEqual([])
    })

    await test.step('stop: no process left behind', async () => {
      await service.stop(project, [prod.run.pid, safe.pid])
    })
  } finally {
    await service.close()
  }
})
