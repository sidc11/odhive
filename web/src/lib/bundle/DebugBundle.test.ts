import { fireEvent, render, screen } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { ApiClient } from '../api/client'
import DebugBundle from './DebugBundle.svelte'

function renderBundle(instances = ['main', 'test']) {
  render(DebugBundle, { project: 'shop', instances, api: new ApiClient() })
  return () => screen.getByRole('link', { name: 'Download debug bundle' }).getAttribute('href')
}

describe('DebugBundle', () => {
  it('links every instance log and the PostgreSQL log, without SQL lines, by default', () => {
    const href = renderBundle()
    expect(href()).toBe('/api/v1/projects/shop/debug-bundle?instances=main%2Ctest&sql=false&postgres=true')
    expect(screen.queryByText(/SQL lines can hold/)).toBeNull()
  })

  it('follows the choices', async () => {
    const href = renderBundle()
    await fireEvent.click(screen.getByRole('checkbox', { name: 'Log of main' }))
    await fireEvent.click(screen.getByRole('checkbox', { name: 'PostgreSQL server log' }))
    await fireEvent.click(screen.getByRole('checkbox', { name: 'SQL query lines' }))
    expect(href()).toBe('/api/v1/projects/shop/debug-bundle?instances=test&sql=true&postgres=false')
    expect(screen.getByText(/SQL lines can hold/)).toBeInTheDocument()
    await fireEvent.click(screen.getByRole('checkbox', { name: 'Log of test' }))
    expect(href()).toBe('/api/v1/projects/shop/debug-bundle?instances=&sql=true&postgres=false')
  })
})
