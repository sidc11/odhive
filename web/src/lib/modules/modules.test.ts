import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiClient } from '../api/client'
import { moduleDetail, moduleList, moduleRow, routedFetch } from '../../test-fixtures'
import {
  actionFor,
  appsUrl,
  autoInstallText,
  defaultSource,
  manifestPath,
  ModuleBrowser,
  problemText,
  SEARCH_DELAY_MS,
  stateChip,
} from './modules.svelte'

afterEach(() => {
  vi.useRealTimers()
})

describe('module texts', () => {
  it('turns a state in a database into a chip', () => {
    expect(stateChip({ state: 'installed', installed_version: '19.0.1.0', needs_update: false })).toMatchObject({
      label: 'installed',
      tone: 'ok',
      title: 'Installed 19.0.1.0.',
    })
    expect(stateChip({ state: 'installed', installed_version: '19.0.1.0', needs_update: true })).toMatchObject({
      label: 'needs update',
      tone: 'warn',
      title: 'Installed 19.0.1.0; the manifest has a newer version.',
    })
    expect(stateChip({ state: 'uninstalled', needs_update: false }).label).toBe('not installed')
    expect(stateChip({ state: 'to_upgrade', needs_update: false })).toMatchObject({ label: 'to update', tone: 'pending' })
    expect(stateChip({ state: 'uninstallable', needs_update: false }).tone).toBe('bad')
    expect(stateChip({ state: null, needs_update: false }).label).toBe('not listed')
    expect(stateChip({ needs_update: false }).label).toBe('not listed')
    expect(stateChip(undefined).label).toBe('not read')
  })

  it('offers install for a module not installed, update for an installed one', () => {
    expect(actionFor({ state: 'installed', needs_update: false }, true)).toBe('update')
    expect(actionFor({ state: 'uninstalled', needs_update: false }, true)).toBe('install')
    expect(actionFor({ state: null, needs_update: false }, true)).toBe('install')
    expect(actionFor({ state: 'uninstalled', needs_update: false }, false)).toBeNull()
    expect(actionFor({ state: 'to_install', needs_update: false }, true)).toBeNull()
    expect(actionFor(undefined, true)).toBeNull()
  })

  it('words manifest fields and links', () => {
    expect(autoInstallText(false)).toBe('No')
    expect(autoInstallText(true)).toBe('Yes, once its dependencies are installed')
    expect(autoInstallText(['sale', 'stock'])).toBe('Yes, once sale, stock are installed')
    expect(problemText('missing')).toBe('not found in the addons path')
    expect(manifestPath({ path: '/p/addons/sale_x/' })).toBe('/p/addons/sale_x/__manifest__.py')
    expect(appsUrl(8069)).toBe('http://127.0.0.1:8069/odoo/apps')
    expect(defaultSource(false)).toBe('custom')
    expect(defaultSource(true)).toBe('all')
  })
})

describe('ModuleBrowser', () => {
  it('lists with the filters as query parameters, blanks left out', async () => {
    const { fetcher, calls } = routedFetch({
      'GET /projects/shop/module-index?source=custom': [200, moduleList([moduleRow('sale_x')])],
      'GET /projects/shop/module-index?source=custom&state=needs_update': [200, moduleList([])],
      'GET /projects/shop/module-index?source=custom&category=Sales&state=needs_update&database=shop_main': [
        200,
        moduleList([]),
      ],
      'GET /projects/shop/module-index': [200, moduleList([moduleRow('sale_x'), moduleRow('sale', { source: 'odoo' })])],
    })
    const browser = new ModuleBrowser(new ApiClient(fetcher), 'shop', { source: 'custom' })
    await browser.load()
    expect(browser.modules.map((m) => m.technical_name)).toEqual(['sale_x'])
    await browser.setState('needs_update')
    await browser.setCategory('Sales')
    await browser.setDatabase('shop_main')
    expect(browser.filtered).toBe(true)
    await browser.clearFilters()
    expect(browser.filtered).toBe(false)
    expect(browser.modules).toHaveLength(2)
    expect(calls.map((c) => c.path)).toEqual([
      '/projects/shop/module-index?source=custom',
      '/projects/shop/module-index?source=custom&state=needs_update',
      '/projects/shop/module-index?source=custom&category=Sales&state=needs_update',
      '/projects/shop/module-index?source=custom&category=Sales&state=needs_update&database=shop_main',
      '/projects/shop/module-index',
    ])
  })

  it('searches after a pause in typing, trimmed', async () => {
    vi.useFakeTimers()
    const moduleIndex = vi.fn().mockResolvedValue(moduleList([]))
    const browser = new ModuleBrowser({ moduleIndex } as never, 'shop')
    browser.search('sa')
    browser.search(' sale ')
    expect(moduleIndex).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(SEARCH_DELAY_MS)
    expect(moduleIndex).toHaveBeenCalledTimes(1)
    expect(moduleIndex).toHaveBeenCalledWith('shop', { q: 'sale' })
    browser.search('x')
    browser.dispose()
    await vi.advanceTimersByTimeAsync(SEARCH_DELAY_MS)
    expect(moduleIndex).toHaveBeenCalledTimes(1)
  })

  it('keeps only the answer to the last request', async () => {
    let first: (value: unknown) => void = () => {}
    const moduleIndex = vi
      .fn()
      .mockReturnValueOnce(new Promise((resolve) => (first = resolve)))
      .mockResolvedValueOnce(moduleList([moduleRow('new')]))
    const browser = new ModuleBrowser({ moduleIndex } as never, 'shop')
    const slow = browser.load()
    await browser.load()
    first(moduleList([moduleRow('old')]))
    await slow
    expect(browser.modules.map((m) => m.technical_name)).toEqual(['new'])
  })

  it('shows a list error', async () => {
    const { fetcher } = routedFetch({
      'GET /projects/shop/module-index': [400, { error: 'unknown_database', message: 'no database x' }],
    })
    const browser = new ModuleBrowser(new ApiClient(fetcher), 'shop')
    await browser.load()
    expect(browser.list).toEqual({ status: 'error', message: 'no database x' })
  })

  it('reads one module, opens its manifest and installs it through a restart', async () => {
    const { fetcher, calls } = routedFetch({
      'GET /projects/shop/module-index/sale_x': [200, moduleDetail('sale_x')],
      'POST /projects/shop/open-file': [204],
      'POST /projects/shop/instances/main/modules': [200, {}],
    })
    const browser = new ModuleBrowser(new ApiClient(fetcher), 'shop')
    await browser.select('sale_x')
    expect(browser.detail).toMatchObject({ status: 'ready', value: { module: { technical_name: 'sale_x' } } })
    await browser.openManifest({ path: '/home/me/OdHive/projects/shop/addons/sale_x' })
    await browser.act('main', 'install', 'sale_x')
    expect(browser.notice).toMatch(/^Restarting main to install sale_x/)
    await browser.act('main', 'update', 'sale_x')
    expect(calls.slice(1).map((c) => [c.path, c.body])).toEqual([
      ['/projects/shop/open-file', { path: '/home/me/OdHive/projects/shop/addons/sale_x/__manifest__.py', line: 1 }],
      ['/projects/shop/instances/main/modules', { install: ['sale_x'] }],
      ['/projects/shop/instances/main/modules', { update: ['sale_x'] }],
    ])
    browser.close()
    expect(browser.selected).toBeNull()
    expect(browser.detail).toBeNull()
  })

  it('reports an editor or action failure', async () => {
    const { fetcher } = routedFetch({
      'POST /projects/shop/open-file': [409, { error: 'no_editor', message: 'no editor found' }],
      'POST /projects/shop/instances/main/modules': [400, { error: 'unloadable_module', message: 'sale_x needs missing_y' }],
    })
    const browser = new ModuleBrowser(new ApiClient(fetcher), 'shop')
    await browser.openManifest({ path: '/x' })
    expect(browser.error).toBe('no editor found')
    await browser.act('main', 'install', 'sale_x')
    expect(browser.error).toBe('sale_x needs missing_y')
    expect(browser.notice).toBeNull()
    expect(browser.busy).toBeNull()
  })
})
