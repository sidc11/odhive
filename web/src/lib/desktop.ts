// The OdHive desktop app shows these same pages in its window. It marks
// them with `window.odhiveDesktop` (its version, nothing else) and stops
// the window at its own links, such as the one that asks it to check for
// updates. The pages get no other way to talk to the app.

/** The link the desktop app's window stops at to check for updates. */
export const CHECK_FOR_UPDATES_PATH = '/desktop/check-for-updates'

export interface DesktopApp {
  version: string
  /** Asks the app to check for updates; it answers in its own dialog. */
  checkForUpdates: () => void
}

const VERSION = /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]{1,64})?$/

/** The desktop app this page is shown in, or `null` in a browser tab. */
export function desktopApp(
  scope: { odhiveDesktop?: unknown } = globalThis as { odhiveDesktop?: unknown },
  go: (path: string) => void = (path) => window.location.assign(path),
): DesktopApp | null {
  const mark = scope.odhiveDesktop
  if (typeof mark !== 'object' || mark === null) return null
  const version: unknown = (mark as { version?: unknown }).version
  if (typeof version !== 'string' || !VERSION.test(version)) return null
  return { version, checkForUpdates: () => go(CHECK_FOR_UPDATES_PATH) }
}
