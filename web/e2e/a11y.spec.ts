import { expect, seriousViolations, test } from './fixtures'
import { appPages, openPage } from './pages'

const looks = [
  { scheme: 'light', width: 1440 },
  { scheme: 'dark', width: 1440 },
  { scheme: 'light', width: 360 },
] as const

for (const { scheme, width } of looks) {
  for (const target of appPages) {
    test(`${target.name} has no serious accessibility violations (${scheme}, ${width}px)`, async ({ page, signIn }) => {
      await page.setViewportSize({ width, height: 800 })
      await page.emulateMedia({ colorScheme: scheme })
      await signIn()
      await openPage(page, target)
      await expect(page.locator('html')).toHaveAttribute('data-theme', scheme)

      expect(await seriousViolations(page)).toEqual([])
    })
  }
}

for (const scheme of ['light', 'dark'] as const) {
  test(`keyboard shortcuts dialog has no serious accessibility violations (${scheme})`, async ({ page, signIn }) => {
    await page.emulateMedia({ colorScheme: scheme })
    await signIn()
    await page.keyboard.press('?')
    await expect(page.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible()

    expect(await seriousViolations(page)).toEqual([])
  })
}
