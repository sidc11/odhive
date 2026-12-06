import { render, screen } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import type { ImportReview } from '../api'
import PresetReview from './PresetReview.svelte'

const REVIEW: ImportReview = {
  name: 'teamshop',
  description: '<img src=x onerror=alert(1)>\nSecond line',
  odoo_version: '19.0',
  edition: 'enterprise',
  odoo_run: 'native',
  postgres_run: 'container',
  fingerprint: 'a'.repeat(64),
  blockers: [],
  steps: [
    {
      kind: 'create_project',
      name: 'teamshop',
      folder: '/home/bob/OdHive/projects/teamshop',
      community: 'odoo-19.0',
      enterprise: 'enterprise-19.0',
    },
    {
      kind: 'clone_repo',
      name: 'web',
      url: 'git@github.com:OCA/web.git',
      branch: '19.0',
      folder: '/home/bob/OdHive/projects/teamshop/repos/web',
    },
    { kind: 'postgres_container', major: 16 },
    { kind: 'python_env', python: '3.12' },
    { kind: 'install_packages' },
    { kind: 'write_options', options: 1, section_entries: 2, sections: ['queue_job'] },
    { kind: 'dev_settings', reload: 'restart', mail_catcher: true },
  ],
}

describe('PresetReview', () => {
  it('lists every step in order', () => {
    render(PresetReview, { review: REVIEW })
    const items = screen.getAllByRole('listitem').map((li) => li.textContent)
    expect(items).toEqual([
      'Create the project teamshop in /home/bob/OdHive/projects/teamshop, using the source odoo-19.0 and the Enterprise source enterprise-19.0',
      'Clone git@github.com:OCA/web.git (branch 19.0) into /home/bob/OdHive/projects/teamshop/repos/web',
      'Create a PostgreSQL 16 container, or use the one you have',
      "Create the project's Python 3.12 environment",
      "Install Odoo's Python packages (the source's requirements.txt) into it",
      'Write 1 Odoo setting and 2 in queue_job to odoo.conf',
      'Smart Reload restarts the server on every change; mail catcher on',
    ])
    expect(screen.getByText(/Odoo 19.0 Enterprise/)).toBeInTheDocument()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows the description as text, never as HTML', () => {
    const { container } = render(PresetReview, { review: REVIEW })
    expect(container.querySelector('img')).toBeNull()
    expect(screen.getByTestId('preset-description').textContent).toBe(REVIEW.description)
  })

  it('names what must be fixed first', () => {
    render(PresetReview, {
      review: { ...REVIEW, blockers: ['register an Odoo 19.0 Community source first (Sources page)'] },
    })
    expect(screen.getByRole('alert')).toHaveTextContent('register an Odoo 19.0 Community source first')
  })
})
