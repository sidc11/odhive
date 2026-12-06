import { fireEvent, render, screen } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import { ApiRequestError } from '../api/client'
import PresetExport from './PresetExport.svelte'

const CONTENT = 'format = 1\nname = "shop"\n\n[odoo]\nversion = "19.0"\nedition = "community"\n'

function setup(answer: () => Promise<unknown>) {
  const exportPreset = vi.fn(answer)
  render(PresetExport, { project: 'shop', api: { exportPreset, repoPresets: () => Promise.resolve([]) } as never })
  return exportPreset
}

describe('PresetExport', () => {
  it('reads nothing until asked', () => {
    const exportPreset = setup(() => Promise.resolve({}))
    expect(exportPreset).not.toHaveBeenCalled()
    expect(screen.queryByRole('link', { name: /Save/ })).toBeNull()
  })

  it('offers the file and lists what stayed out', async () => {
    const exportPreset = setup(() =>
      Promise.resolve({
        file_name: 'odhive-preset.toml',
        content: CONTENT,
        left_out: [
          { item: 'option admin_passwd', reason: 'looks like a secret; presets never carry secrets' },
          { item: 'addons path addons', reason: 'not a git repository; a teammate would get no copy' },
        ],
      }),
    )
    await fireEvent.click(screen.getByRole('button', { name: 'Export preset' }))
    expect(exportPreset).toHaveBeenCalledWith('shop')
    const link = await screen.findByRole('link', { name: 'Save odhive-preset.toml' })
    expect(link.getAttribute('download')).toBe('odhive-preset.toml')
    expect(decodeURIComponent(link.getAttribute('href') ?? '')).toBe(`data:application/toml;charset=utf-8,${CONTENT}`)
    expect(screen.getByText('option admin_passwd')).toBeInTheDocument()
    expect(screen.getByText('addons path addons')).toBeInTheDocument()
    expect(screen.getByText(/version = "19.0"/)).toBeInTheDocument()
  })

  it('says when nothing was left out', async () => {
    setup(() => Promise.resolve({ file_name: 'odhive-preset.toml', content: CONTENT, left_out: [] }))
    await fireEvent.click(screen.getByRole('button', { name: 'Export preset' }))
    expect(await screen.findByText('Nothing was left out.')).toBeInTheDocument()
  })

  it('shows a failure in plain words', async () => {
    setup(() => Promise.reject(new ApiRequestError(409, 'preset_refused', 'options: at most 400 options')))
    await fireEvent.click(screen.getByRole('button', { name: 'Export preset' }))
    expect(await screen.findByText(/Couldn't export the preset/)).toBeInTheDocument()
    expect(screen.queryByRole('link', { name: /Save/ })).toBeNull()
  })
})
