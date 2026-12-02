import type { Page } from '@playwright/test'
import { card, expect, test } from './fixtures'

/**
 * Clicks Next until step `step` shows. Choosing an Odoo source re-renders the
 * Enterprise list above the button, so a click can land where the button was
 * a moment ago (WebKit, once on CI 2026-12-01); Next is clicked again only
 * while the step hasn't changed, so it never skips one.
 */
async function nextTo(page: Page, step: number): Promise<void> {
  const heading = page.getByRole('heading', { name: new RegExp(`Step ${step} of 3`) })
  await expect(async () => {
    if (!(await heading.isVisible())) await page.getByRole('button', { name: 'Next' }).click()
    await expect(heading).toBeVisible({ timeout: 2_000 })
  }).toPass({ timeout: 20_000 })
}

test('sign in, create a project with the wizard, start it and stop it', async ({ page, signIn }) => {
  test.setTimeout(180_000)
  // Unique, so a repeated run against the same service gets a new project.
  const name = `wiz-${Date.now().toString(36)}`
  await signIn()

  await page.getByRole('link', { name: 'New project' }).first().click()
  await expect(page).toHaveURL(/\/new$/)
  await expect(page.getByRole('heading', { level: 1, name: 'New project' })).toBeVisible()

  // Step 1: the registered fake Odoo 19 source; Enterprise stays "Community only".
  await page.getByRole('radio', { name: /Odoo 19\.0 · odoo-19\.0/ }).check()
  await expect(page.getByRole('radio', { name: /Community only/ })).toBeChecked()
  await nextTo(page, 2)
  // Step 2: no module folders of our own.
  await nextTo(page, 3)
  // Step 3: only the name; Python, port and database keep their defaults.
  await page.getByLabel('Project name').fill(name)
  await expect(page.getByTestId('wizard-summary')).toContainText(`${name}_main`)
  await expect(page.getByRole('switch', { name: 'Change these defaults' })).toHaveAttribute('aria-checked', 'false')
  const create = page.getByRole('button', { name: 'Create project' })
  await create.click()

  // Project created, then its setup (a real venv) followed live.
  await expect(page.getByRole('heading', { name: `${name} is ready` })).toBeVisible({ timeout: 120_000 })
  await page.getByRole('region', { name: `${name} is ready` }).getByRole('link', { name: 'Dashboard' }).click()
  await expect(page).toHaveURL(/\/$/)

  const project = card(page, name)
  await expect(project).toHaveAttribute('data-state', 'stopped')
  await project.getByRole('button', { name: 'Start' }).click()
  await expect(project).toHaveAttribute('data-state', 'running', { timeout: 30_000 })
  // The status says the port; no Advanced switch was needed for any of this.
  await expect(project.getByTestId('status-sentence')).toHaveText(/^Running on port \d{4,5}$/)
  await expect(page.getByRole('switch', { name: 'Show details' })).toHaveAttribute('aria-checked', 'false')
  await expect(project.getByRole('link', { name: /^Open Odoo/ })).toHaveAttribute(
    'href',
    /^http:\/\/127\.0\.0\.1:\d+\/web$/,
  )

  await project.getByRole('button', { name: 'Stop' }).click()
  await expect(project).toHaveAttribute('data-state', 'stopped', { timeout: 30_000 })
})
