// A client-like project on a real Odoo: custom addons in a repository folder
// of their own (outside the project, as a client's git checkout is) next to
// the project's own `addons/`, modules that extend Community apps (Sales,
// Inventory) with fields and views, and the day-to-day loop on them: a Python
// edit (plain restart), a model + view edit (restart with `-u`) and a new
// Python dependency (auto-fix installs it). Environment: see harness.ts.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { expect, test } from '@playwright/test'
import type { components } from '../../src/lib/api/schema'
import { type Job, MINUTE, odooRpc, type Project, requireRealOdoo, series, startService, until } from './harness'

type ModuleList = components['schemas']['ModuleList']
type MailList = components['schemas']['MailList']
type MailMessage = components['schemas']['MailMessage']

const PROJECT = 'acme'
const DB = 'acme_main'

requireRealOdoo()

/** Writes the files whose text differs, as an editor saves only what changed. */
function write(root: string, files: Record<string, string>): void {
  for (const [path, text] of Object.entries(files)) {
    const file = join(root, path)
    if (existsSync(file) && readFileSync(file, 'utf8') === text) continue
    mkdirSync(dirname(file), { recursive: true })
    writeFileSync(file, text)
  }
}

const manifest = (name: string, depends: string[], extra = ''): string =>
  `{'name': '${name}', 'version': '${series}.1.0.0', 'depends': ${JSON.stringify(depends).replaceAll('"', "'")}, 'license': 'LGPL-3',${extra}}\n`

/** `client_base`: a field on sale orders, shown on the order form. */
function clientBase(repo: string, withNote: boolean): void {
  const note = withNote ? "\n    acme_note = fields.Text('Acme note')\n" : '\n'
  const noteField = withNote ? '\n        <field name="acme_note"/>' : ''
  write(join(repo, 'client_base'), {
    '__init__.py': 'from . import models\n',
    '__manifest__.py': manifest('Acme base', ['sale_management', 'stock'], " 'data': ['views/sale_order_views.xml'],"),
    'models/__init__.py': 'from . import sale_order\n',
    'models/sale_order.py': `from odoo import fields, models


class SaleOrder(models.Model):
    _inherit = 'sale.order'

    acme_ref = fields.Char('Acme reference')${note}`,
    'views/sale_order_views.xml': `<?xml version="1.0" encoding="utf-8"?>
<odoo>
  <record id="view_order_form" model="ir.ui.view">
    <field name="name">sale.order.form.acme</field>
    <field name="model">sale.order</field>
    <field name="inherit_id" ref="sale.view_order_form"/>
    <field name="arch" type="xml">
      <field name="partner_id" position="after">
        <field name="acme_ref"/>${noteField}
      </field>
    </field>
  </record>
</odoo>
`,
  })
}

/** `client_sale`: builds on `client_base`; `label` is what its method returns. */
function clientSale(repo: string, label: string): void {
  write(join(repo, 'client_sale'), {
    '__init__.py': 'from . import models\n',
    '__manifest__.py': manifest('Acme sale', ['client_base']),
    'models/__init__.py': 'from . import sale_order\n',
    'models/sale_order.py': `from odoo import api, fields, models


class SaleOrder(models.Model):
    _inherit = 'sale.order'

    acme_priority = fields.Selection([('low', 'Low'), ('high', 'High')], default='low')

    @api.model
    def acme_label(self):
        return '${label}'
`,
  })
}

/** `client_tools` (in the project's own `addons/`): optionally needs `unidecode`. */
function clientTools(addons: string, withUnidecode: boolean): void {
  write(join(addons, 'client_tools'), {
    '__init__.py': 'from . import models\n',
    '__manifest__.py': manifest('Acme tools', ['base'], withUnidecode ? " 'external_dependencies': {'python': ['unidecode']}," : ''),
    'models/__init__.py': 'from . import tools\n',
    'models/tools.py': `${withUnidecode ? 'from unidecode import unidecode\n' : ''}from odoo import api, models


class AcmeTools(models.AbstractModel):
    _name = 'acme.tools'
    _description = 'Acme tools'

    @api.model
    def ascii(self, text):
        return ${withUnidecode ? 'unidecode(text)' : 'text'}
`,
  })
}

test('a client-like project: custom addons repository, Sales and Inventory, the edit loop, a new dependency', async () => {
  test.setTimeout(90 * MINUTE)

  const python = process.env.ODHIVE_REAL_PYTHON || undefined
  const service = await startService()
  const { api, job, running, mark, logEnd } = service
  const repo = join(service.home, 'clients/acme/addons')

  try {
    const source = await test.step('register the Community source', () => service.source())

    const project = await test.step('create the project with an outside addons folder', async () => {
      clientBase(repo, false)
      clientSale(repo, 'one')
      const created = await api<Project>('POST', '/projects', {
        name: PROJECT,
        community: source.id,
        python,
        addons_paths: [repo],
        catch_mail: true,
      })
      clientTools(join(created.path, 'addons'), false)
      return created
    })
    const addons = join(project.path, 'addons')

    await test.step('the custom modules are listed as custom, Community ones are not', async () => {
      const { modules } = await api<ModuleList>('GET', `/projects/${PROJECT}/modules`)
      const custom = (name: string) => modules.find((m) => m.name === name)?.custom
      expect([custom('client_base'), custom('client_sale'), custom('client_tools')]).toEqual([true, true, true])
      expect([custom('sale_management'), custom('stock')]).toEqual([false, false])
    })

    await test.step('set up the venv and install requirements', async () => {
      await job(await api<Job>('POST', `/projects/${PROJECT}/setup`, { python }), 30 * MINUTE)
    })

    await test.step('create the database with the client modules (Sales and Inventory come along)', async () => {
      const modules = ['client_sale', 'client_tools']
      await job(await api<Job>('POST', `/projects/${PROJECT}/databases`, { name: DB, password: 'admin', modules }), 30 * MINUTE)
    })

    const rpc = (port: number) => odooRpc(port, DB)

    const first = await test.step('start: login page, the client fields, a sale order', async () => {
      await api('POST', `/projects/${PROJECT}/instances/main/start`)
      const run = await running(PROJECT)
      await until('/web/login', 5 * MINUTE, async () => {
        const res = await fetch(`http://127.0.0.1:${run.port}/web/login`, { redirect: 'manual' })
        return res.status === 200 ? true : undefined
      })
      const call = rpc(run.port)
      const fields = (await call('sale.order', 'fields_get', [['acme_ref', 'acme_priority']])) as Record<string, unknown>
      expect(Object.keys(fields).sort()).toEqual(['acme_priority', 'acme_ref'])
      const partner = await call('res.partner', 'create', [{ name: 'Acme Corp' }])
      const order = await call('sale.order', 'create', [{ partner_id: partner, acme_ref: 'PO-1' }])
      expect(typeof order).toBe('number')
      expect(await call('sale.order', 'acme_label', [])).toBe('one')
      return run
    })

    const second = await test.step('a Python edit in the outside repository: plain restart', async () => {
      const from = await logEnd(PROJECT)
      clientSale(repo, 'two')
      const update = await mark(PROJECT, from, 2 * MINUTE, (m) => (m.kind === 'reload' ? m.update : undefined))
      expect(update).toEqual([])
      const run = await running(PROJECT, first.pid)
      await until('the new code', 5 * MINUTE, async () => ((await rpc(run.port)('sale.order', 'acme_label', [])) === 'two' ? true : undefined))
      return run
    })

    const third = await test.step('a new field and its view in one edit: restart with -u', async () => {
      const from = await logEnd(PROJECT)
      clientBase(repo, true)
      const update = await mark(PROJECT, from, 2 * MINUTE, (m) => (m.kind === 'reload' && m.update.length ? m.update : undefined))
      expect(update).toEqual(['client_base'])
      const run = await running(PROJECT, second.pid)
      const call = rpc(run.port)
      const view = await until('the updated form view', 5 * MINUTE, async () => {
        const got = (await call('sale.order', 'get_views', [[[false, 'form']]])) as { views: { form: { arch: string } } }
        return got.views.form.arch.includes('acme_note') ? got : undefined
      })
      expect(view.views.form.arch).toContain('acme_ref')
      const [order] = (await call('sale.order', 'search_read', [[['acme_ref', '=', 'PO-1']]], { fields: ['acme_note'] })) as {
        acme_note: string | false
      }[]
      expect(order?.acme_note).toBe(false)
      return run
    })

    const fourth = await test.step('a new Python dependency: auto-fix installs it and restarts', async () => {
      const from = await logEnd(PROJECT)
      clientTools(addons, true)
      const outcome = await mark(PROJECT, from, 10 * MINUTE, (m) =>
        m.kind === 'installed' || m.kind === 'install_failed' || m.kind === 'install_cancelled' ? m : undefined,
      )
      expect(outcome.kind).toBe('installed')
      expect('package' in outcome && outcome.package.toLowerCase()).toBe('unidecode')
      const run = await running(PROJECT, third.pid)
      await until('the new dependency in use', 5 * MINUTE, async () =>
        (await rpc(run.port)('acme.tools', 'ascii', ['Café Zürich'])) === 'Cafe Zurich' ? true : undefined,
      )
      return run
    })

    await test.step('a password reset mail shows in the inbox, not sent anywhere', async () => {
      const inbox = await api<MailList>('GET', `/projects/${PROJECT}/mail`)
      expect(inbox.catching).toBe(true)
      expect(inbox.port).toBeGreaterThan(0)
      const call = rpc(fourth.port)
      const email = 'reset@acme.example.com'
      // No invitation mail on create: only the reset below is sent.
      const user = await call('res.users', 'create', [{ name: 'Acme Reset', login: 'acme-reset', email }], {
        context: { no_reset_password: true },
      })
      await call('res.users', 'action_reset_password', [[user]])
      const caught = await until('the mail in the inbox', 2 * MINUTE, async () => {
        const list = await api<MailList>('GET', `/projects/${PROJECT}/mail?q=${encodeURIComponent(email)}`)
        return list.mails.find((m) => m.envelope_to.includes(email))
      })
      expect(caught.to.map((m) => m.address)).toContain(email)
      expect(caught.subject).not.toBe('')
      // Decoded by the catcher: the body holds the reset link with its token.
      const detail = await api<MailMessage>('GET', `/projects/${PROJECT}/mail/${caught.id}`)
      expect(`${detail.html ?? ''}\n${detail.text ?? ''}`).toMatch(/\/web\/reset_password\?[^"\s]*token=/)
    })

    await test.step('stop: no process left behind', async () => {
      await service.stop(project, [first.pid, second.pid, third.pid, fourth.pid])
    })
  } finally {
    await service.close()
  }
})
