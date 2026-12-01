// Signing out replaces the service's session secret: every browser tab's
// cookie stops working, not only this one's. The CLI and the desktop app
// keep working (they use the API token). Signing in again takes a new link
// from `odhive`.

import type { ApiClient } from '../api/client'
import { ApiRequestError } from '../api/client'
import type { ToastStore } from '../toasts.svelte'

/** Shown on the menu item. */
export const SIGN_OUT_HINT = 'Signs out every browser tab. Run odhive in a terminal to sign in again.'

/** Signs out, then reloads the page (which then asks to sign in). */
export async function signOut(
  api: Pick<ApiClient, 'signOut'>,
  toasts: Pick<ToastStore, 'push'>,
  reload: () => void = () => window.location.reload(),
): Promise<boolean> {
  try {
    await api.signOut()
  } catch (error) {
    toasts.push({
      kind: 'error',
      title: 'Signing out failed',
      body: 'You are still signed in.',
      details: error instanceof ApiRequestError ? error.message : String(error),
    })
    return false
  }
  reload()
  return true
}
