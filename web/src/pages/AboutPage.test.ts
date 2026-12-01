import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { AUTHOR, CRATES, LICENSE, RELEASES_URL } from '../lib/help/about'
import AboutPage from './AboutPage.svelte'

const healthy = (version = '0.1.0') => ({ health: vi.fn().mockResolvedValue({ version }) })

describe('AboutPage', () => {
  it('shows the version from the service, the developer and the license', async () => {
    render(AboutPage, { api: healthy('0.1.0') })
    expect(screen.getByRole('heading', { level: 1, name: 'About OdHive' })).toBeInTheDocument()
    expect(screen.getByTestId('about-version')).toHaveTextContent('Checking…')
    await vi.waitFor(() => expect(screen.getByTestId('about-version')).toHaveTextContent('0.1.0'))
    expect(screen.getByTestId('about-credit')).toHaveTextContent(`${AUTHOR.name} (@${AUTHOR.handle}`)
    expect(screen.getByRole('link', { name: /^@sidc11/ })).toHaveAttribute('href', 'https://github.com/sidc11')
    expect(screen.getByRole('link', { name: /^Apache-2.0/ })).toHaveAttribute('href', LICENSE.url)
    expect(screen.getByRole('link', { name: /^Releases/ })).toHaveAttribute('href', RELEASES_URL)
  })

  it('says so when the version cannot be read', async () => {
    render(AboutPage, { api: { health: vi.fn().mockRejectedValue(new Error('down')) } })
    await vi.waitFor(() => expect(screen.getByTestId('about-version')).toHaveTextContent("Couldn't read the version"))
  })

  it('in a browser tab, points to the desktop app for updates', () => {
    render(AboutPage, { api: healthy(), desktop: null })
    const button = screen.getByRole('button', { name: 'Check for updates' })
    expect(button).toBeDisabled()
    expect(button).toHaveAccessibleDescription(/desktop app can/)
    expect(screen.queryByTestId('about-desktop-version')).not.toBeInTheDocument()
  })

  it('in the desktop app, shows its version and asks it to check for updates', async () => {
    const checkForUpdates = vi.fn()
    render(AboutPage, { api: healthy(), desktop: { version: '0.2.0', checkForUpdates } })
    expect(screen.getByTestId('about-desktop-version')).toHaveTextContent('0.2.0')
    const button = screen.getByRole('button', { name: 'Check for updates' })
    expect(button).toBeEnabled()
    expect(button).toHaveAccessibleDescription(/nothing is installed until you say so/)
    expect(screen.getByRole('status')).toBeEmptyDOMElement()
    await fireEvent.click(button)
    expect(checkForUpdates).toHaveBeenCalledOnce()
    expect(screen.getByRole('status')).toHaveTextContent('answers in its own window')
  })

  it('opens every outside link in a new tab without the opener or referrer', () => {
    render(AboutPage, { api: healthy() })
    const outside = screen.getAllByRole('link').filter((link) => link.getAttribute('href')?.startsWith('https://'))
    expect(outside.length).toBeGreaterThan(CRATES.length)
    for (const link of outside) {
      expect(link).toHaveAttribute('target', '_blank')
      expect(link).toHaveAttribute('rel', 'noopener noreferrer')
      expect(link).toHaveAccessibleName(/opens in a new tab/)
    }
  })

  it('lists the crates with their licenses and finds one', async () => {
    render(AboutPage, { api: healthy() })
    const crates = screen.getByTestId('about-crates')
    expect(within(crates).getByText(`In the program: ${CRATES.length} Rust crates`, { exact: false })).toBeInTheDocument()
    expect(within(crates).getAllByRole('listitem')).toHaveLength(CRATES.length)
    await fireEvent.input(within(crates).getByRole('searchbox', { name: 'Find a crate or license' }), {
      target: { value: 'axum-core' },
    })
    const items = within(crates).getAllByRole('listitem')
    expect(items.length).toBeGreaterThan(0)
    for (const item of items) expect(item).toHaveTextContent('axum-core')
    await fireEvent.input(within(crates).getByRole('searchbox'), { target: { value: 'no-such-crate' } })
    expect(within(crates).getByText(/No crate matches “no-such-crate”/)).toBeInTheDocument()
  })

  it('lists what the web page bundles', () => {
    render(AboutPage, { api: healthy() })
    const web = screen.getByRole('list', { name: 'Web parts' })
    expect(within(web).getByRole('link', { name: /^Svelte/ })).toBeInTheDocument()
    expect(within(web).getAllByText('OFL-1.1')).toHaveLength(2)
    expect(within(web).getByRole('link', { name: /^Inter typeface/ })).toBeInTheDocument()
  })
})
