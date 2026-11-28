import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { card, expect, seriousViolations, test } from './fixtures'

test('Update module restarts Odoo with -u for the chosen modules, remembered next time', async ({ page, signIn, request, e2e }) => {
  const headers = { Authorization: `Bearer ${e2e.token}`, 'X-OdHive': '1' }
  const project = (await (await request.get(`${e2e.baseURL}/api/v1/projects/shop`, { headers })).json()) as { path: string }
  const module = join(project.path, 'addons', 'e2e_shop')
  mkdirSync(module, { recursive: true })
  writeFileSync(join(module, '__manifest__.py'), "{'name': 'E2E shop'}\n")
  try {
    await signIn()
    const main = card(page, 'shop')
    await expect(main).toHaveAttribute('data-state', 'stopped')

    await main.getByRole('button', { name: 'Update module…' }).click()
    const dialog = page.getByRole('dialog', { name: 'Update modules' })
    const field = dialog.getByRole('textbox', { name: 'Modules to update' })
    await expect(field).toBeFocused()
    await dialog.getByRole('button', { name: 'Add e2e_shop' }).click()
    await expect(field).toHaveValue('e2e_shop, ')
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme })
      expect(await seriousViolations(page), `update dialog, ${scheme}`).toEqual([])
    }
    await dialog.getByRole('button', { name: 'Start and update' }).click()
    await expect(dialog).toBeHidden()
    await expect(main).toHaveAttribute('data-state', 'running', { timeout: 30_000 })
    await expect(main.getByTestId('status-sentence')).toHaveText(/^Running on port \d+$/)

    await main.getByRole('button', { name: 'More for shop / main' }).click()
    await page.getByRole('menuitem', { name: 'Log' }).click()
    await expect(page.getByRole('region', { name: 'Log of shop/main' })).toContainText('Loading module e2e_shop', { timeout: 30_000 })

    // The dialog starts from the last choice.
    await page.goto('/')
    await main.getByRole('button', { name: 'Update module…' }).click()
    await expect(page.getByRole('dialog', { name: 'Update modules' }).getByRole('textbox')).toHaveValue('e2e_shop')
    await page.keyboard.press('Escape')
    await main.getByRole('button', { name: 'Stop' }).click()
    await expect(main).toHaveAttribute('data-state', 'stopped', { timeout: 30_000 })
  } finally {
    await request.post(`${e2e.baseURL}/api/v1/projects/shop/instances/main/stop`, { headers })
    rmSync(module, { recursive: true, force: true })
  }
})

test('the dashboard details are behind a remembered switch', async ({ page, signIn }) => {
  await signIn()
  const shop = page.getByRole('article', { name: 'shop', exact: true })
  await expect(shop.getByTestId('odoo-details')).toHaveCount(0)
  await page.getByRole('switch', { name: 'Show details' }).click()
  await expect(shop.getByTestId('odoo-details')).toBeVisible()
  await page.reload()
  await expect(shop.getByTestId('odoo-details')).toBeVisible()
})
