import type { APIRequestContext } from '@playwright/test'
import type { E2eState } from './env'
import { expect, seriousViolations, test } from './fixtures'

function api(request: APIRequestContext, e2e: E2eState) {
  const headers = { Authorization: `Bearer ${e2e.token}`, 'X-OdHive': '1' }
  return {
    get: (path: string) => request.get(`${e2e.baseURL}${path}`, { headers }),
    post: (path: string, data?: unknown) => request.post(`${e2e.baseURL}${path}`, { headers, data }),
    delete: (path: string) => request.delete(`${e2e.baseURL}${path}`, { headers }),
  }
}

test('an Odoo server is added to a project and its port set in Settings', async ({ page, signIn, request, e2e }) => {
  const client = api(request, e2e)
  const name = `extra${Date.now().toString(36)}`
  const created = await client.post('/api/v1/projects', { name, community: 'odoo-19.0' })
  expect(created.status(), await created.text()).toBe(201)

  try {
    await signIn()
    await page.goto(`/projects/${name}`)
    await page.getByRole('button', { name: 'Add Odoo server' }).click()
    const dialog = page.getByRole('dialog', { name: 'Add an Odoo server' })
    await dialog.getByRole('textbox', { name: 'Name' }).fill('main')
    await expect(dialog.getByRole('textbox', { name: 'Name' })).toHaveAccessibleDescription(/named “main” already/)
    await dialog.getByRole('textbox', { name: 'Name' }).fill('test')
    await expect(dialog.getByRole('textbox', { name: 'Database' })).toHaveAttribute('placeholder', `${name}_test`)
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme })
      expect(await seriousViolations(page), `add server, ${scheme}`).toEqual([])
    }
    await dialog.getByRole('button', { name: 'Add server' }).click()
    await expect(dialog).toHaveCount(0)
    await expect(page.getByRole('heading', { name: 'Odoo servers' })).toBeVisible()
    await expect(page.getByRole('group', { name: `Actions for ${name} / test` })).toBeVisible()

    await page.getByRole('button', { name: `More for ${name} / test` }).click()
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click()
    const drawer = page.getByRole('dialog', { name: 'Settings' })
    await drawer.getByRole('textbox', { name: 'Port' }).fill('39871')
    await drawer.getByRole('button', { name: 'Save' }).click()
    await expect(drawer.getByText(/^Saved\./)).toBeVisible()
    const project = (await (await client.get(`/api/v1/projects/${name}`)).json()) as {
      instances: { id: string; db: string; http_port: number | null }[]
    }
    expect(project.instances.map((i) => [i.id, i.db, i.http_port])).toEqual([
      ['main', `${name}_main`, null],
      ['test', `${name}_test`, 39871],
    ])
  } finally {
    await client.delete(`/api/v1/projects/${name}`)
  }
})
