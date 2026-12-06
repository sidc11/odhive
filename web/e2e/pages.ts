import { expect, type Page } from '@playwright/test'

/** Every page of the UI, with what shows once it has loaded. */
export interface AppPage {
  name: string
  path: string
  heading: string
  /** Waits until the page has its content (not a loading line). */
  ready?: (page: Page) => Promise<void>
}

export const appPages: AppPage[] = [
  { name: 'dashboard', path: '/', heading: 'Dashboard' },
  { name: 'wizard', path: '/new', heading: 'New project' },
  { name: 'new from preset', path: '/new/preset', heading: 'New project from preset' },
  {
    name: 'this machine',
    path: '/environment',
    heading: 'This machine',
    ready: async (page) => {
      await expect(page.getByText(/^Checking/)).toHaveCount(0)
    },
  },
  { name: 'project page', path: '/projects/shop', heading: 'shop' },
  { name: 'Odoo server page', path: '/projects/shop/instances/main', heading: 'shop — Odoo' },
  {
    name: 'Odoo settings',
    path: '/projects/shop/config',
    heading: 'Odoo settings',
    ready: async (page) => {
      await expect(page.getByText('Loading options…')).toHaveCount(0)
    },
  },
  {
    name: 'databases',
    path: '/projects/shop/databases',
    heading: 'Databases',
    ready: async (page) => {
      await expect(page.getByText('Loading databases…')).toHaveCount(0)
    },
  },
  {
    name: 'mail',
    path: '/projects/shop/mail',
    heading: 'Mail',
    ready: async (page) => {
      await expect(page.getByText('Loading mail…')).toHaveCount(0)
    },
  },
  {
    name: 'modules',
    path: '/projects/shop/modules',
    heading: 'Modules',
    ready: async (page) => {
      await expect(page.getByText('Loading modules…')).toHaveCount(0)
    },
  },
  {
    name: 'tests',
    path: '/projects/shop/tests',
    heading: 'Tests',
    ready: async (page) => {
      await expect(page.getByText('Loading test runs…')).toHaveCount(0)
    },
  },
  { name: 'logs', path: '/logs', heading: 'Logs' },
  { name: 'split logs', path: '/logs/shop/main/shop/main', heading: 'Logs' },
  { name: 'help', path: '/help', heading: 'Help' },
  { name: 'help topic', path: '/help/getting-started', heading: 'Getting started' },
  { name: 'help client database', path: '/help/client-database', heading: 'Working with a client’s database' },
  { name: 'help mail', path: '/help/mail', heading: 'Mail' },
  { name: 'help modules', path: '/help/modules', heading: 'Modules' },
  { name: 'help postgres container', path: '/help/postgres-container', heading: 'PostgreSQL in a container' },
  { name: 'troubleshooting', path: '/help/troubleshooting', heading: 'Troubleshooting' },
  {
    name: 'about',
    path: '/help/about',
    heading: 'About OdHive',
    ready: async (page) => {
      await expect(page.getByTestId('about-version')).not.toHaveText('Checking…')
    },
  },
  { name: 'not found', path: '/no/such/page/here', heading: 'Page not found' },
]

/** Opens `target` and waits for its heading and content. */
export async function openPage(page: Page, target: AppPage) {
  await page.goto(target.path)
  await expect(page.getByRole('heading', { level: 1, name: target.heading, exact: true })).toBeVisible()
  await target.ready?.(page)
}
