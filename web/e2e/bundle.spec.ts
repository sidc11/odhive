import { expect, test } from './fixtures'

test('the project page downloads a debug bundle with the chosen parts', async ({ page, signIn }) => {
  await signIn()
  await page.goto('/projects/shop')
  await expect(page.getByRole('heading', { level: 1, name: 'shop' })).toBeVisible()

  await page.getByRole('checkbox', { name: 'PostgreSQL server log' }).uncheck()
  const link = page.getByRole('link', { name: 'Download debug bundle' })
  await expect(link).toHaveAttribute('href', '/api/v1/projects/shop/debug-bundle?instances=main&sql=false&postgres=false')

  const [download] = await Promise.all([page.waitForEvent('download'), link.click()])
  expect(download.suggestedFilename()).toMatch(/^odhive-debug-shop-\d{8}-\d{6}\.zip$/)
  expect(await download.failure()).toBeNull()
})
