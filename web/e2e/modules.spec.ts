import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, seriousViolations, test } from './fixtures'

test('the module browser lists custom modules, shows one and opens its manifest in the editor', async ({
  page,
  signIn,
  request,
  e2e,
}) => {
  const headers = { Authorization: `Bearer ${e2e.token}`, 'X-OdHive': '1' }
  const project = (await (await request.get(`${e2e.baseURL}/api/v1/projects/shop`, { headers })).json()) as { path: string }
  const module = join(project.path, 'addons', 'e2e_browse')
  const user = join(project.path, 'addons', 'e2e_browse_user')
  mkdirSync(module, { recursive: true })
  mkdirSync(user, { recursive: true })
  writeFileSync(
    join(module, '__manifest__.py'),
    "{'name': 'E2E Browse', 'summary': 'Browsed in e2e', 'category': 'Tools', 'license': 'LGPL-3', 'depends': ['gone_dep']}\n",
  )
  writeFileSync(join(user, '__manifest__.py'), "{'name': 'E2E Browse User', 'depends': ['e2e_browse']}\n")
  rmSync(e2e.editorLog, { force: true })
  try {
    await signIn()
    await page.goto('/projects/shop')
    await page.getByRole('link', { name: 'Modules' }).click()
    await expect(page.getByRole('heading', { level: 1, name: 'Modules' })).toBeVisible()
    // Simple mode: custom modules only.
    await expect(page.getByRole('combobox', { name: 'Source' })).toHaveValue('custom')
    const list = page.getByRole('region', { name: 'Module list' })
    await page.getByRole('searchbox', { name: 'Search modules' }).fill('e2e_browse')
    const row = list.getByRole('button', { name: /^E2E Browse e2e_browse/ })
    await expect(row).toBeVisible()
    await expect(row).toContainText('dependency problem')

    await row.click()
    const panel = page.getByRole('region', { name: 'Module', exact: true })
    await expect(panel.getByRole('heading', { name: 'E2E Browse' })).toBeVisible()
    await expect(panel).toContainText('gone_dep: not found in the addons path')
    await expect(panel.getByRole('list', { name: 'Used by' })).toContainText('e2e_browse_user')
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme })
      expect(await seriousViolations(page), `module browser, ${scheme}`).toEqual([])
    }

    await panel.getByRole('button', { name: 'Open manifest in the editor' }).click()
    await expect
      .poll(() => (existsSync(e2e.editorLog) ? readFileSync(e2e.editorLog, 'utf8') : ''))
      .toBe(`${join(module, '__manifest__.py')}:1\n`)
  } finally {
    rmSync(e2e.editorLog, { force: true })
    rmSync(module, { recursive: true, force: true })
    rmSync(user, { recursive: true, force: true })
  }
})
