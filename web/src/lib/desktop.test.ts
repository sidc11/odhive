import { describe, expect, it, vi } from 'vitest'
import { CHECK_FOR_UPDATES_PATH, desktopApp } from './desktop'

describe('desktopApp', () => {
  it('is null in a browser tab', () => {
    expect(desktopApp({})).toBeNull()
    expect(desktopApp({ odhiveDesktop: null })).toBeNull()
    expect(desktopApp({ odhiveDesktop: 'yes' })).toBeNull()
  })

  it('reads the version the app marks the page with', () => {
    expect(desktopApp({ odhiveDesktop: { version: '0.1.0' } })?.version).toBe('0.1.0')
    expect(desktopApp({ odhiveDesktop: { version: '1.2.3-rc.1' } })?.version).toBe('1.2.3-rc.1')
  })

  it('ignores a mark that is not a plain version', () => {
    for (const version of [undefined, 1, '', 'v1.0.0', '1.0', '1.0.0 <b>x</b>', `1.0.0-${'a'.repeat(65)}`]) {
      expect(desktopApp({ odhiveDesktop: { version } }), String(version)).toBeNull()
    }
  })

  it('asks for a check by following the link the window stops at', () => {
    const go = vi.fn()
    desktopApp({ odhiveDesktop: { version: '0.1.0' } }, go)?.checkForUpdates()
    expect(go).toHaveBeenCalledExactlyOnceWith(CHECK_FOR_UPDATES_PATH)
    expect(CHECK_FOR_UPDATES_PATH).toBe('/desktop/check-for-updates')
  })
})
