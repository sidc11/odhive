import { expect, test } from './fixtures'
import { appPages, openPage } from './pages'

const widths = [360, 768, 1440]

for (const width of widths) {
  test(`pages fit ${width}px without sideways scrolling`, async ({ page, signIn }) => {
    await page.setViewportSize({ width, height: 800 })
    await signIn()
    for (const target of appPages) {
      await openPage(page, target)
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)
      expect(overflow, `${target.path} at ${width}px`).toBeLessThanOrEqual(0)
    }

    // Below 768px the sidebar is a drawer behind the menu button.
    const menu = page.getByRole('button', { name: 'Open navigation' })
    if (width < 768) {
      await menu.click()
      await expect(environmentLink()).toBeVisible()
      await page.keyboard.press('Escape')
      await expect(menu).toBeFocused()
    } else {
      await expect(menu).toBeHidden()
      await expect(environmentLink()).toBeVisible()
    }

    function environmentLink() {
      return page.getByRole('link', { name: 'This machine', exact: true }).filter({ visible: true })
    }
  })
}
