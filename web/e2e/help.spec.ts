import { expect, test } from './fixtures'

test('Help works with no internet and links out safely', async ({ page, signIn, e2e }) => {
  await signIn()
  // Anything not served by OdHive itself is cut off and remembered.
  const outside: string[] = []
  const origin = new URL(e2e.baseURL).origin
  await page.route(
    (url) => url.origin !== origin,
    async (route) => {
      outside.push(route.request().url())
      await route.abort('internetdisconnected')
    },
  )

  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Help' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Help' })).toBeVisible()
  await page.getByRole('link', { name: /^Getting started/ }).click()
  await expect(page).toHaveURL(/\/help\/getting-started$/)
  await expect(page.getByRole('heading', { level: 2, name: 'Make your first project' })).toBeVisible()
  // The screenshots come from the bundle too, in the page's theme.
  const shot = page.getByRole('img', { name: /^Step 1 of the New project wizard/ })
  await shot.scrollIntoViewIfNeeded()
  await expect(shot).toHaveAttribute('src', /-light\.png$/)
  await expect.poll(() => shot.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth)).toBe(1200)

  // A reload of a deep link renders from the bundle too.
  await page.goto('/help/troubleshooting#port_taken')
  await expect(page.getByRole('heading', { level: 1, name: 'Troubleshooting' })).toBeVisible()
  await expect(page.getByRole('heading', { level: 2, name: /^The ports are in use/ })).toBeInViewport()

  const links = page.locator('main a[href^="https://"]')
  expect(await links.count()).toBeGreaterThan(0)
  for (const link of await links.all()) {
    await expect(link).toHaveAttribute('target', '_blank')
    await expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  }
  expect(outside).toEqual([])
})

test('the palette and the top bar lead to Help', async ({ page, signIn }) => {
  await signIn()
  await page.keyboard.press('Control+K')
  const search = page.getByRole('combobox', { name: 'Search commands' })
  await search.fill('update a module')
  await expect(page.getByRole('option').first()).toHaveAccessibleName(/^Help: Update a module/)
  await search.press('Enter')
  await expect(page.getByRole('heading', { level: 1, name: 'Update a module' })).toBeVisible()

  await page.getByRole('button', { name: 'Help', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Help topics' }).click()
  await expect(page).toHaveURL(/\/help$/)
  await expect(page.getByRole('heading', { level: 1, name: 'Help' })).toBeVisible()
})
