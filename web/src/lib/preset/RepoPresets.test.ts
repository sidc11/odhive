import { render, screen } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { RepoPreset } from '../api'
import RepoPresets from './RepoPresets.svelte'

const GOOD: RepoPreset = {
  repo: '/home/bob/OdHive/projects/shop/shop-addons',
  repo_name: 'shop-addons',
  file: '.odhive/preset.toml',
  content: 'format = 1',
  preset_name: '<img src=x onerror=alert(1)>',
  odoo_version: '19.0',
  problem: null,
}

const REFUSED: RepoPreset = {
  repo: '/home/bob/OdHive/projects/shop/linked',
  repo_name: 'linked',
  file: '.odhive/preset.toml',
  content: null,
  preset_name: null,
  odoo_version: null,
  problem: '`.odhive/preset.toml` is a symbolic link; a repository preset must be a plain file',
}

describe('RepoPresets', () => {
  it('offers each repository preset with a link to review it', async () => {
    const repoPresets = vi.fn(() => Promise.resolve([GOOD, REFUSED]))
    render(RepoPresets, { project: 'my shop', api: { repoPresets } })
    const link = await screen.findByRole('link', {
      name: 'New project from this preset…',
    })
    expect(repoPresets).toHaveBeenCalledWith('my shop')
    expect(link).toHaveAttribute('href', '/new/preset/my%20shop/0')
    expect(screen.getByTestId('repo-presets')).toHaveTextContent('Odoo 19.0')
    // Text from the repository is never HTML.
    expect(document.querySelector('img')).toBeNull()
    expect(screen.getByText(/<img src=x/)).toBeInTheDocument()
    // A refused one says why and offers nothing.
    expect(
      screen.getByText(/can't be offered: .*symbolic link/),
    ).toBeInTheDocument()
    expect(screen.getAllByRole('link')).toHaveLength(1)
  })

  it('shows nothing when no repository has a preset or the list fails', async () => {
    const empty = vi.fn(() => Promise.resolve([]))
    const { unmount } = render(RepoPresets, {
      project: 'shop',
      api: { repoPresets: empty },
    })
    await Promise.resolve()
    expect(screen.queryByTestId('repo-presets')).toBeNull()
    unmount()
    const failing = vi.fn(() => Promise.reject(new Error('down')))
    render(RepoPresets, { project: 'shop', api: { repoPresets: failing } })
    await Promise.resolve()
    expect(failing).toHaveBeenCalled()
    expect(screen.queryByTestId('repo-presets')).toBeNull()
  })
})
