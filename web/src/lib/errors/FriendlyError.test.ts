import { fireEvent, render, screen } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { ApiRequestError } from '../api/client'
import FriendlyError from './FriendlyError.svelte'

describe('FriendlyError', () => {
  it('says what happened, links the fix and folds the raw message', () => {
    render(FriendlyError, { failure: new ApiRequestError(503, 'postgres_unavailable', 'PostgreSQL: refused'), lead: 'Oops: ' })
    const alert = screen.getByRole('alert')
    expect(alert).toHaveAttribute('data-problem', 'postgres_down')
    expect(alert).toHaveTextContent("Oops: PostgreSQL isn't running, or OdHive can't sign in to it.")
    expect(screen.getByRole('link', { name: 'Check this machine' })).toHaveAttribute('href', '/environment')
    const details = screen.getByText('Details').closest('details')
    expect(details).not.toHaveAttribute('open')
    expect(details).toHaveTextContent('PostgreSQL: refused')
  })

  it('shows commands exactly', () => {
    render(FriendlyError, { failure: 'x\nhint: libpq; install with: sudo apt install libpq-dev' })
    expect(screen.getByText('sudo apt install libpq-dev').tagName).toBe('CODE')
  })

  it('runs Set up Python and shows it is busy', async () => {
    const run = vi.fn()
    const { rerender } = render(FriendlyError, {
      failure: new ApiRequestError(409, 'no_venv', 'no venv'),
      project: 'shop',
      fixes: { run, settingUp: {} },
    })
    await fireEvent.click(screen.getByRole('button', { name: 'Set up Python' }))
    expect(run).toHaveBeenCalledWith({ kind: 'setup', label: 'Set up Python', project: 'shop', recreate: false })
    await rerender({ fixes: { run, settingUp: { shop: true } } })
    expect(screen.getByRole('button', { name: 'Setting up Python…' })).toBeDisabled()
  })

  it('leaves out buttons it cannot run', () => {
    render(FriendlyError, { failure: new ApiRequestError(409, 'database_exists', 'exists'), project: 'shop' })
    expect(screen.getByRole('alert')).toHaveTextContent('Choose another name.')
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('Choose another name calls back', async () => {
    const onrename = vi.fn()
    render(FriendlyError, { failure: new ApiRequestError(409, 'database_exists', 'exists'), onrename })
    await fireEvent.click(screen.getByRole('button', { name: 'Choose another name' }))
    expect(onrename).toHaveBeenCalledOnce()
  })

  it('an unknown problem is its message, with no Details and no help link', () => {
    render(FriendlyError, { failure: 'Something odd' })
    expect(screen.getByRole('alert')).toHaveTextContent('Something odd')
    expect(screen.queryByText('Details')).toBeNull()
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('links a known problem to its Troubleshooting entry', () => {
    render(FriendlyError, { failure: new ApiRequestError(409, 'database_in_use', 'main runs on shop_main') })
    expect(screen.getByRole('link', { name: 'More help with this problem' })).toHaveAttribute(
      'href',
      '/help/troubleshooting#database_in_use',
    )
  })
})
