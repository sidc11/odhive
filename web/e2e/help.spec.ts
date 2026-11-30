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

test('About works with no internet: version, developer credit, safe links', async ({ page, signIn, e2e }) => {
  await signIn()
  const outside: string[] = []
  const origin = new URL(e2e.baseURL).origin
  await page.route(
    (url) => url.origin !== origin,
    async (route) => {
      outside.push(route.request().url())
      await route.abort('internetdisconnected')
    },
  )

  await page.getByRole('button', { name: 'Help', exact: true }).click()
  await page.getByRole('menuitem', { name: 'About OdHive' }).click()
  await expect(page).toHaveURL(/\/help\/about$/)
  await expect(page.getByRole('heading', { level: 1, name: 'About OdHive' })).toBeVisible()
  // The version the service reports.
  const health = await page.request.get(`${e2e.baseURL}/api/v1/health`)
  const { version } = (await health.json()) as { version: string }
  await expect(page.getByTestId('about-version')).toHaveText(version)
  await expect(page.getByTestId('about-credit')).toHaveText(/^Siddharth Chaudhari \(@sidc11/)
  await expect(page.getByRole('link', { name: /^@sidc11/ })).toHaveAttribute('href', 'https://github.com/sidc11')
  await expect(page.getByTestId('about-logo').locator('img:visible')).toHaveJSProperty('complete', true)

  await page.getByTestId('about-crates').locator('summary').click()
  await page.getByRole('searchbox', { name: 'Find a crate or license' }).fill('tokio')
  await expect(page.getByRole('list', { name: 'Rust crates' }).getByRole('link', { name: /^tokio\b/ }).first()).toBeVisible()

  const links = page.locator('main a[href^="https://"]')
  expect(await links.count()).toBeGreaterThan(5)
  for (const link of await links.all()) {
    await expect(link).toHaveAttribute('target', '_blank')
    await expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  }

  // A reload renders from the bundle too.
  await page.reload()
  await expect(page.getByRole('heading', { level: 1, name: 'About OdHive' })).toBeVisible()
  expect(outside).toEqual([])
})

test('the palette opens About', async ({ page, signIn }) => {
  await signIn()
  await page.keyboard.press('Control+K')
  const search = page.getByRole('combobox', { name: 'Search commands' })
  await search.fill('about')
  await expect(page.getByRole('option').first()).toHaveAccessibleName(/^About OdHive/)
  await search.press('Enter')
  await expect(page.getByRole('heading', { level: 1, name: 'About OdHive' })).toBeVisible()
})

test('About in the desktop app asks the app to check for updates', async ({ page, signIn }) => {
  // What the desktop app's window adds to every page.
  await page.addInitScript(() => {
    Object.defineProperty(window, 'odhiveDesktop', { value: Object.freeze({ version: '0.9.0' }) })
  })
  await signIn()
  await page.goto('/help/about')
  await expect(page.getByTestId('about-desktop-version')).toHaveText('0.9.0')
  // The window stops at this link and runs the check; a browser just follows it.
  const asked = page.waitForRequest((request) => new URL(request.url()).pathname === '/desktop/check-for-updates')
  await page.getByRole('button', { name: 'Check for updates' }).click()
  await asked
})
