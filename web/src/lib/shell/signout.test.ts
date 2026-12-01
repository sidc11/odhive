import { describe, expect, it, vi } from 'vitest'
import { routedFetch } from '../../test-fixtures'
import { ApiClient } from '../api/client'
import { ToastStore } from '../toasts.svelte'
import { signOut } from './signout'

describe('signOut', () => {
  it('posts the sign-out with the mutation header, then reloads', async () => {
    const { fetcher, calls } = routedFetch({ 'POST /auth/sign-out': [204, undefined] })
    const toasts = new ToastStore()
    const reload = vi.fn()
    expect(await signOut(new ApiClient(fetcher), toasts, reload)).toBe(true)
    expect(calls[0]).toMatchObject({ method: 'POST', headers: { 'X-OdHive': '1' } })
    expect(reload).toHaveBeenCalledOnce()
    expect(toasts.items).toEqual([])
  })

  it('stays on the page and says so when the service refuses', async () => {
    const { fetcher } = routedFetch({
      'POST /auth/sign-out': [500, { error: 'internal', message: 'could not replace the session secret' }],
    })
    const toasts = new ToastStore()
    const reload = vi.fn()
    expect(await signOut(new ApiClient(fetcher), toasts, reload)).toBe(false)
    expect(reload).not.toHaveBeenCalled()
    expect(toasts.items).toHaveLength(1)
    expect(toasts.items[0]).toMatchObject({ kind: 'error', title: 'Signing out failed' })
    expect(toasts.items[0]?.details).toContain('session secret')
  })
})
