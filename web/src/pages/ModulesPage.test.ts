import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { ApiClient } from '../lib/api/client'
import { advancedStore, instanceView, live, moduleDetail, moduleList, moduleRow, routedFetch } from '../test-fixtures'
import ModulesPage from './ModulesPage.svelte'

const ROWS = moduleList(
  [
    moduleRow('sale_x', { name: 'Sale X', application: true }),
    moduleRow('stock_y', {
      name: 'Stock Y',
      problems: true,
      states: { shop_main: { state: 'installed', installed_version: '19.0.1.0', needs_update: true } },
    }),
  ],
  { total: 900 },
)

function renderPage(routes: Record<string, [number, unknown?]> = {}, options: { advanced?: boolean } = {}) {
  const { fetcher, calls } = routedFetch({
    'GET /projects/shop/module-index?source=custom': [200, ROWS],
    'GET /projects/shop/module-index': [200, ROWS],
    'GET /projects/shop/module-index/sale_x': [200, moduleDetail('sale_x')],
    ...routes,
  })
  const running = instanceView('main', {
    db: 'shop_main',
    live: { ...live('shop', 'main', { state: 'running', pid: 7 }), http_port: 8070 },
  })
  render(ModulesPage, {
    project: 'shop',
    api: new ApiClient(fetcher),
    advanced: options.advanced ? advancedStore('modules') : advancedStore(),
    instances: [running],
  })
  return { calls }
}

const list = () => screen.getByRole('region', { name: 'Module list' })
const panel = () => screen.getByRole('region', { name: 'Module' })

describe('ModulesPage', () => {
  it('shows custom modules only by default in Simple mode, with a state chip per database', async () => {
    const { calls } = renderPage()
    expect(await within(list()).findByText('Sale X')).toBeInTheDocument()
    expect(calls[0]?.path).toBe('/projects/shop/module-index?source=custom')
    expect(screen.getByRole('combobox', { name: 'Source' })).toHaveValue('custom')
    expect(screen.getByTestId('module-count')).toHaveTextContent('2 of 900 modules')
    const stock = within(list()).getByRole('button', { name: /Stock Y/ })
    expect(within(stock).getByText('needs update')).toBeInTheDocument()
    expect(within(stock).getByText('dependency problem')).toBeInTheDocument()
    expect(within(within(list()).getByRole('button', { name: /Sale X/ })).getByText('App')).toBeInTheDocument()
  })

  it('shows every source by default in Advanced mode', async () => {
    const { calls } = renderPage({}, { advanced: true })
    await within(list()).findByText('Sale X')
    expect(calls[0]?.path).toBe('/projects/shop/module-index')
    expect(screen.getByRole('combobox', { name: 'Source' })).toHaveValue('all')
  })

  it('filters by state and category on the server', async () => {
    const { calls } = renderPage({
      'GET /projects/shop/module-index?source=custom&state=needs_update': [200, moduleList(ROWS.modules.slice(1))],
      'GET /projects/shop/module-index?source=custom&category=Sales%2FCRM&state=needs_update': [200, moduleList([], { total: 2 })],
    })
    await within(list()).findByText('Sale X')
    await fireEvent.change(screen.getByRole('combobox', { name: 'State' }), { target: { value: 'needs_update' } })
    expect(await within(list()).findByText('1 of 1 module')).toBeInTheDocument()
    await fireEvent.change(screen.getByRole('combobox', { name: 'Category' }), { target: { value: 'Sales/CRM' } })
    expect(await within(list()).findByText('No module matches.')).toBeInTheDocument()
    expect(calls.map((c) => c.path).at(-1)).toBe('/projects/shop/module-index?source=custom&category=Sales%2FCRM&state=needs_update')
  })

  it('shows a module: manifest, tree, used by, state and its install button', async () => {
    const { calls } = renderPage({
      'POST /projects/shop/instances/main/modules': [200, {}],
      'POST /projects/shop/open-file': [204],
    })
    expect(within(panel()).getByText(/Choose a module/)).toBeInTheDocument()
    await fireEvent.click(await within(list()).findByRole('button', { name: /Sale X/ }))
    expect(await within(panel()).findByRole('heading', { name: 'Sale X' })).toBeInTheDocument()
    expect(within(panel()).getByText('LGPL-3')).toBeInTheDocument()
    expect(within(panel()).getByText('/home/me/OdHive/projects/shop/addons/sale_x')).toBeInTheDocument()
    const tree = within(panel()).getByRole('list', { name: 'Dependency tree' })
    expect(within(tree).getByText('sale')).toBeInTheDocument()
    expect(within(tree).getByText('base')).toBeInTheDocument()
    expect(within(panel()).getByRole('button', { name: 'sale_y' })).toBeInTheDocument()
    expect(within(panel()).getByText('2 modules depend on it, directly or not.')).toBeInTheDocument()
    expect(within(panel()).getByText('not installed')).toBeInTheDocument()
    // Not installed: no uninstall link.
    expect(within(panel()).queryByRole('link', { name: /Uninstall/ })).toBeNull()

    await fireEvent.click(within(panel()).getByRole('button', { name: 'Open manifest in the editor' }))
    await fireEvent.click(within(panel()).getByRole('button', { name: 'Install' }))
    expect(await within(panel()).findByRole('status')).toHaveTextContent('Restarting main to install sale_x')
    expect(calls.slice(-2).map((c) => [c.path, c.body])).toEqual([
      ['/projects/shop/open-file', { path: '/home/me/OdHive/projects/shop/addons/sale_x/__manifest__.py', line: 1 }],
      ['/projects/shop/instances/main/modules', { install: ['sale_x'] }],
    ])
  })

  it('offers update and an uninstall link to Odoo Apps for an installed module', async () => {
    renderPage({
      'GET /projects/shop/module-index/sale_x': [
        200,
        moduleDetail('sale_x', { states: { shop_main: { state: 'installed', installed_version: '19.0.1.0', needs_update: false } } }),
      ],
    })
    await fireEvent.click(await within(list()).findByRole('button', { name: /Sale X/ }))
    expect(await within(panel()).findByRole('button', { name: 'Update' })).toBeInTheDocument()
    const link = within(panel()).getByRole('link', { name: 'Uninstall in Odoo' })
    expect(link).toHaveAttribute('href', 'http://127.0.0.1:8070/odoo/apps')
    expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  })

  it('reports problems, cycles and unreadable databases', async () => {
    renderPage({
      'GET /projects/shop/module-index?source=custom': [
        200,
        moduleList(ROWS.modules, {
          cycles: [['a_mod', 'b_mod']],
          databases: [{ name: 'shop_main', instances: ['main'], series: null, error: 'database "shop_main" does not exist' }],
        }),
      ],
      'GET /projects/shop/module-index/sale_x': [
        200,
        moduleDetail('sale_x', {
          dependencies: { depends: ['gone'], used_by: [], used_by_all: [], problems: { gone: 'missing' }, in_cycle: true },
          tree: { root: { name: 'sale_x', depends: [{ name: 'gone', problem: 'missing' }] }, truncated: true },
        }),
      ],
    })
    expect(await screen.findByText(/Dependency cycle: a_mod → b_mod/)).toBeInTheDocument()
    expect(screen.getByText(/does not exist/)).toBeInTheDocument()
    // The unreadable database gets no chip in the list.
    expect(within(list()).queryByText('installed')).toBeNull()
    await fireEvent.click(within(list()).getByRole('button', { name: /Sale X/ }))
    expect(await within(panel()).findByText(/in a dependency cycle/)).toBeInTheDocument()
    expect(within(panel()).getAllByText(/not found in the addons path/)).toHaveLength(2)
    expect(within(panel()).getByText(/cut short/)).toBeInTheDocument()
    expect(within(panel()).getByText('No module depends on it.')).toBeInTheDocument()
  })

  it('says when there are no custom modules yet', async () => {
    renderPage({ 'GET /projects/shop/module-index?source=custom': [200, moduleList([], { total: 900 })] })
    expect(await within(list()).findByText(/No custom module yet/)).toBeInTheDocument()
  })
})
