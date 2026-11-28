import { render, screen, within } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { HELP_TOPICS, ISSUES_URL, PROBLEM_HELP } from '../lib/help/topics'
import HelpPage from './HelpPage.svelte'

const linux = 'Mozilla/5.0 (X11; Linux x86_64)'

describe('HelpPage', () => {
  it('lists every topic by group, with the online links', () => {
    render(HelpPage, { topic: null, platform: linux })
    expect(screen.getByRole('heading', { level: 1, name: 'Help' })).toBeInTheDocument()
    for (const group of ['Start here', 'How to', 'When something goes wrong', 'Reference', 'Online']) {
      expect(screen.getByRole('heading', { level: 2, name: group })).toBeInTheDocument()
    }
    for (const topic of HELP_TOPICS) {
      expect(screen.getByRole('link', { name: new RegExp(`^${topic.title}`) })).toHaveAttribute('href', `/help/${topic.id}`)
    }
    const report = screen.getByRole('link', { name: /^Report a problem/ })
    expect(report).toHaveAttribute('href', ISSUES_URL)
  })

  it('opens every outside link in a new tab without the opener or referrer', () => {
    render(HelpPage, { topic: null, platform: linux })
    const outside = screen.getAllByRole('link').filter((link) => link.getAttribute('href')?.startsWith('https://'))
    expect(outside).toHaveLength(3)
    for (const link of outside) {
      expect(link).toHaveAttribute('target', '_blank')
      expect(link).toHaveAttribute('rel', 'noopener noreferrer')
      expect(link).toHaveAccessibleName(/opens in a new tab/)
    }
  })

  it('shows a topic with its sections, steps and the next topic', () => {
    render(HelpPage, { topic: 'getting-started', platform: linux })
    expect(screen.getByRole('heading', { level: 1, name: 'Getting started' })).toBeInTheDocument()
    const steps = screen.getByRole('region', { name: 'Make your first project' })
    const items = within(steps).getAllByRole('listitem')
    expect(items).toHaveLength(3)
    expect(within(items[0] as HTMLElement).getByText('Odoo', { selector: 'strong' })).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'This machine' })).toHaveAttribute('href', '/environment')
    expect(screen.getByRole('link', { name: 'Next: Start and stop Odoo →' })).toHaveAttribute('href', '/help/start-stop')
    // The side list marks where you are.
    const nav = screen.getByRole('navigation', { name: 'Help topics' })
    expect(within(nav).getByRole('link', { name: 'Getting started' })).toHaveAttribute('aria-current', 'page')
  })

  it('shows each screenshot once in the light theme, the dark one hidden', () => {
    const { container } = render(HelpPage, { topic: 'getting-started', platform: linux })
    const figures = container.querySelectorAll('[data-testid="help-image"]')
    expect(figures).toHaveLength(3)
    const [light, dark] = Array.from(figures[0]?.querySelectorAll('img') ?? [])
    expect(light).toHaveAttribute('src', '/help/new-project-odoo-light.png')
    expect(light).toHaveClass('dark:hidden')
    expect(dark).toHaveAttribute('src', '/help/new-project-odoo-dark.png')
    expect(dark).toHaveClass('hidden', 'dark:block')
    expect(light?.getAttribute('alt')).toMatch(/^Step 1 of the New project wizard/)
    expect(light).toHaveAttribute('width', '1200')
    expect(light).toHaveAttribute('loading', 'lazy')
  })

  it('lists the known problems with a table of contents', () => {
    render(HelpPage, { topic: 'troubleshooting', platform: linux })
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    const first = within(contents).getByRole('link', { name: PROBLEM_HELP.postgres_down.heading })
    expect(first).toHaveAttribute('href', '#postgres_down')
    expect(document.getElementById('postgres_down')).toHaveAccessibleName(PROBLEM_HELP.postgres_down.heading)
    expect(screen.getByText('odhive', { selector: 'code' })).toBeInTheDocument()
  })

  it('shows the keyboard shortcuts of this machine', () => {
    render(HelpPage, { topic: 'shortcuts', platform: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)' })
    expect(screen.getByRole('heading', { level: 3, name: 'Command palette' })).toBeInTheDocument()
    expect(screen.getAllByText('⌘').length).toBeGreaterThan(0)
    // The last topic leads back to the list.
    expect(screen.getAllByRole('link', { name: 'All help' }).length).toBeGreaterThan(0)
  })
})
