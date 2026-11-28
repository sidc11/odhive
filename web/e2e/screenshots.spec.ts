// Makes the screenshots of the Help pages (public/help/*.png) from the real
// app. Not part of the normal run: `pnpm help:screenshots` after
// `pnpm build && cargo build -p odhive`, then rebuild so the UI embeds them.
import { mkdirSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import type { Page } from '@playwright/test'
import { SCREENSHOT_SIZE } from '../src/lib/help/topics'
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
      node.textContent = (node.textContent ?? '').replace(/\/\S*odhive-e2e-[^/\s]+\/odoo-src/g, '/home/you/src/odoo-19.0')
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
