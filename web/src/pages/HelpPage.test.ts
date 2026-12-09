import { render, screen, within } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { HELP_TOPICS, ISSUES_URL, PROBLEM_HELP } from '../lib/help/topics'
import finishDialog from '../lib/features/FinishFeatureDialog.svelte?raw'
import newDialog from '../lib/features/NewFeatureDialog.svelte?raw'
import switchDialog from '../lib/features/SwitchFeatureDialog.svelte?raw'
import presetExport from '../lib/preset/PresetExport.svelte?raw'
import presetReview from '../lib/preset/PresetReview.svelte?raw'
import repoPresets from '../lib/preset/RepoPresets.svelte?raw'
import { PICKER_KINDS } from '../lib/tests/tests.svelte'
import featuresPage from './FeaturesPage.svelte?raw'
import HelpPage from './HelpPage.svelte'
import newFromPreset from './NewFromPreset.svelte?raw'
import newProject from './NewProject.svelte?raw'


describe('HelpPage', () => {
  it('lists every topic by group, with the online links', () => {
    render(HelpPage, { topic: null })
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
    render(HelpPage, { topic: null })
    const outside = screen.getAllByRole('link').filter((link) => link.getAttribute('href')?.startsWith('https://'))
    expect(outside).toHaveLength(3)
    for (const link of outside) {
      expect(link).toHaveAttribute('target', '_blank')
      expect(link).toHaveAttribute('rel', 'noopener noreferrer')
      expect(link).toHaveAccessibleName(/opens in a new tab/)
    }
  })

  it('shows a topic with its sections, steps and the next topic', () => {
    render(HelpPage, { topic: 'getting-started' })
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
    const { container } = render(HelpPage, { topic: 'getting-started' })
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

  it('explains the mail catcher and points to it from Getting started', () => {
    const { unmount } = render(HelpPage, { topic: 'getting-started' })
    const run = screen.getByRole('region', { name: 'Run it' })
    expect(within(run).getByRole('link', { name: 'Mail' })).toHaveAttribute('href', '/help/mail')
    unmount()
    render(HelpPage, { topic: 'mail' })
    expect(screen.getByRole('heading', { level: 1, name: 'Mail' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    expect(within(contents).getByRole('link', { name: 'When mail still goes out' })).toHaveAttribute('href', '#outgoing-servers')
    expect(screen.getByText("Catch this project's mail", { selector: 'strong' })).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Copies and restored backups' })).toHaveAttribute('href', '/help/databases#copies')
    for (const command of ['list', 'show', 'clear']) {
      expect(screen.getByText(`odhive mail ${command} shop`, { selector: 'code' })).toBeInTheDocument()
    }
  })

  it('explains the module browser and points to it from Update a module', () => {
    const { unmount } = render(HelpPage, { topic: 'update-module' })
    const when = screen.getByRole('region', { name: 'When you need it' })
    expect(within(when).getByRole('link', { name: 'Modules' })).toHaveAttribute('href', '/help/modules')
    unmount()
    render(HelpPage, { topic: 'modules' })
    expect(screen.getByRole('heading', { level: 1, name: 'Modules' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    expect(within(contents).getByRole('link', { name: 'States in each database' })).toHaveAttribute('href', '#states')
    expect(within(contents).getByRole('link', { name: 'Install, update and uninstall' })).toHaveAttribute('href', '#install')
    for (const chip of ['needs update', 'not listed', 'to install']) {
      expect(screen.getByText(chip, { selector: 'strong' })).toBeInTheDocument()
    }
    expect(screen.getByText('Show Odoo and Enterprise modules by default', { selector: 'strong' })).toBeInTheDocument()
    expect(screen.getByText('Uninstall in Odoo', { selector: 'strong' })).toBeInTheDocument()
    for (const command of ['list shop', 'show shop sale']) {
      expect(screen.getByText(`odhive modules ${command}`, { selector: 'code' })).toBeInTheDocument()
    }
  })

  it('explains PostgreSQL in a container: turning it on, projects, removal and the terminal', () => {
    render(HelpPage, { topic: 'postgres-container' })
    expect(screen.getByRole('heading', { level: 1, name: 'PostgreSQL in a container' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    expect(within(contents).getByRole('link', { name: 'Turn it on' })).toHaveAttribute('href', '#turn-on')
    expect(within(contents).getByRole('link', { name: 'Stop and remove' })).toHaveAttribute('href', '#remove')
    for (const label of ['Turn on', 'Create', 'Remove…', 'Keep the data', 'Where should PostgreSQL run?']) {
      expect(screen.getAllByText(label, { selector: 'strong' }).length).toBeGreaterThan(0)
    }
    expect(screen.getByText('systemctl --user enable --now podman.socket', { selector: 'code' })).toBeInTheDocument()
    for (const command of ['list', 'create pg17 --version 17', 'stop pg17', 'remove pg17']) {
      expect(screen.getByText(`odhive pg ${command}`, { selector: 'code' })).toBeInTheDocument()
    }
    const turnOn = screen.getByRole('region', { name: 'Turn it on' })
    expect(within(turnOn).getAllByRole('link', { name: 'This machine' })[0]).toHaveAttribute('href', '/environment')
    expect(within(turnOn).getByRole('link', { name: 'runs Odoo in a container' })).toHaveAttribute('href', '/help/odoo-container')
  })

  it('explains running Odoo in a container: choosing it, switching, PostgreSQL, rebuild and the terminal', () => {
    render(HelpPage, { topic: 'odoo-container' })
    expect(screen.getByRole('heading', { level: 1, name: 'Run Odoo in a container' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    for (const [name, href] of [
      ['When to use it', '#when'],
      ['Switch an existing project', '#switch'],
      ['Reaching PostgreSQL', '#postgres'],
      ['Rebuild and remove', '#manage'],
      ['From the terminal', '#terminal'],
    ]) {
      expect(within(contents).getByRole('link', { name })).toHaveAttribute('href', href)
    }
    // The exact labels of the wizard, the project page, This machine and the backup dialog.
    for (const label of [
      'Turn on',
      'Run Odoo',
      'In a container',
      'Run in a container…',
      'Run on this machine…',
      'Set it up now',
      'Odoo in a container',
      'Rebuild…',
      'Remove…',
      'Database only (.dump)',
    ]) {
      expect(screen.getAllByText(label, { selector: 'strong' }).length, label).toBeGreaterThan(0)
    }
    for (const command of [
      'odhive project add shop --source odoo-19.0 --odoo-in-container',
      'odhive project run-odoo shop container',
      'odhive odoo-container list',
      'odhive odoo-container rebuild shop',
      'odhive odoo-container remove shop',
    ]) {
      expect(screen.getByText(command, { selector: 'code' })).toBeInTheDocument()
    }
    const when = screen.getByRole('region', { name: 'When to use it' })
    expect(within(when).getByText(/only Docker or Podman is needed/)).toBeInTheDocument()
    expect(within(when).getByRole('link', { name: 'PostgreSQL container' })).toHaveAttribute('href', '/help/postgres-container')
    const postgres = screen.getByRole('region', { name: 'Reaching PostgreSQL' })
    expect(within(postgres).getByText("listen_addresses = 'localhost,172.17.0.1'", { selector: 'code' })).toBeInTheDocument()
    expect(within(postgres).getByText(/other machines on your network could then log in/)).toBeInTheDocument()
    expect(within(postgres).queryByText('10.0.0.0/8')).toBeNull()
  })

  it('explains working on features: new, switch, uncommitted work, the list, tests, finish and the terminal', () => {
    render(HelpPage, { topic: 'features' })
    expect(screen.getByRole('heading', { level: 1, name: 'Working on features' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    for (const [name, href] of [
      ['What a feature is', '#what'],
      ['Start a feature', '#new'],
      ['Switch features', '#switch'],
      ['Uncommitted changes', '#uncommitted'],
      ['The feature list', '#list'],
      ['Test what changed', '#tests'],
      ['Finish a feature', '#finish'],
      ['From the terminal', '#terminal'],
    ]) {
      expect(within(contents).getByRole('link', { name })).toHaveAttribute('href', href)
    }
    // Every label the topic names in bold, and where it is written, so a
    // renamed button fails here. `shop` / `shop_invoice-qr` stand for the
    // project and the feature's database the dialogs show.
    const sources = [newDialog, switchDialog, finishDialog, featuresPage].join('\n')
    for (const [label, written] of [
      ['Features', '>Features<'],
      ['New feature', 'New feature'],
      ['Name', '>Name<'],
      ['Starts from', '>Starts from<'],
      ['Branch', '>Branch<'],
      ['Runs on', '>Runs on<'],
      ['Repositories that get the branch', '>Repositories that get the branch<'],
      ['Its database', '>Its database'],
      ['Copy shop', '>Copy {source'],
      ['Empty', '>Empty<'],
      ['Stop the instances on shop while it is copied', '>Stop the instances on {source} while it is copied<'],
      ['Switch to it once it is made', '>Switch to it once it is made<'],
      ['Make feature', "'Make feature'"],
      ['Switch', '>Switch</'],
      ['Back to the base branch', '>Back to the base branch</'],
      ['Take a snapshot of shop_invoice-qr first', '>Take a snapshot of {preview.left_database} first<'],
      ['Stash it', '>Stash it<'],
      ['Commit first', '>Commit first<'],
      ['Check again', '>Check again<'],
      ['Cancel', '>Cancel<'],
      ['stashed work', 'stashed work'],
      ['Last used', '>Last used<'],
      ['Repositories', '>Repositories<'],
      ['Merged', "'Merged'"],
      ['Not merged', "'Not merged'"],
      ['current', '>current<'],
      ['Finish', '>Finish</'],
      ['Also delete its database shop_invoice-qr', '>Also delete its database {feature.database}<'],
    ] as [string, string][]) {
      expect(screen.getAllByText(label, { selector: 'strong' }).length, label).toBeGreaterThan(0)
      if (label !== 'Merged' && label !== 'Not merged') expect(sources, label).toContain(written)
    }
    expect(screen.getAllByText('Changed on this feature', { selector: 'strong' }).length).toBeGreaterThan(0)
    expect(PICKER_KINDS.map((kind) => kind.label)).toContain('Changed on this feature')
    for (const label of ['Features of shop', 'Switch shop to feature invoice-qr', 'Switch shop back to the base branch']) {
      expect(screen.getByText(label, { selector: 'strong' })).toBeInTheDocument()
    }
    for (const command of [
      'odhive feature list shop',
      'odhive feature new shop invoice-qr --base 19.0 --switch',
      'odhive feature switch shop invoice-qr --stash',
      'odhive feature switch shop --base',
      'odhive feature finish shop invoice-qr',
      'odhive test shop --changed',
    ]) {
      expect(screen.getByText(command, { selector: 'code' })).toBeInTheDocument()
    }
    const what = screen.getByRole('region', { name: 'What a feature is' })
    expect(within(what).getByText(/never commits, never pushes or fetches, and never throws away changes/)).toBeInTheDocument()
    const start = screen.getByRole('region', { name: 'Start a feature' })
    expect(within(start).getByRole('link', { name: 'client’s database' })).toHaveAttribute('href', '/help/client-database')
    const tests = screen.getByRole('region', { name: 'Test what changed' })
    expect(within(tests).getByRole('link', { name: 'Tests' })).toHaveAttribute('href', '/help/tests')
    const finish = screen.getByRole('region', { name: 'Finish a feature' })
    expect(within(finish).getByText(/refuses a branch that isn’t merged/)).toBeInTheDocument()
  })

  it('explains sharing a project setup: what goes in, export, import, safety, repository presets and the terminal', () => {
    render(HelpPage, { topic: 'presets' })
    expect(screen.getByRole('heading', { level: 1, name: 'Sharing a project setup' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    for (const [name, href] of [
      ['What a preset holds', '#what'],
      ['Export a preset', '#export'],
      ['Start a project from a preset', '#import'],
      ['A preset from someone else', '#safety'],
      ['A preset in an addons repository', '#repository'],
      ['From the terminal', '#terminal'],
    ]) {
      expect(within(contents).getByRole('link', { name })).toHaveAttribute('href', href)
    }
    // Every label the topic names in bold, and where it is written, so a
    // renamed button fails here instead of leaving the help wrong.
    const sources = [presetExport, repoPresets, presetReview, newFromPreset, newProject].join('\n')
    for (const [label, written] of [
      ['Share this setup', '>Share this setup<'],
      ['Export preset', "'Export preset'"],
      ['Save odhive-preset.toml', '>Save {exported.file_name}<'],
      ['Show the file', '>Show the file<'],
      ['Left out', '>Left out<'],
      ['New project from preset…', '>New project from preset…<'],
      ['Choose the file', '>Choose the file<'],
      ['Or paste it', '>Or paste it<'],
      ['Project name', '>Project name<'],
      ['Review', "'Review'"],
      ['Fix these first', '>Fix these first<'],
      ['Import', "'Import'"],
      ['Set up Python and install Odoo’s packages at the end', "Set up Python and install Odoo's packages at the end"],
      ['Cancel import', '>Cancel import<'],
      ['Open project', '>Open project<'],
      ['New project from this preset…', '>New project from this preset…<'],
    ] as [string, string][]) {
      expect(screen.getAllByText(label, { selector: 'strong' }).length, label).toBeGreaterThan(0)
      expect(sources, label).toContain(written)
    }
    expect(presetReview).toContain('Nothing runs until you confirm')
    for (const command of [
      'odhive preset export shop -o odhive-preset.toml',
      'odhive project create --preset odhive-preset.toml',
      'odhive project create --preset odhive-preset.toml shop2 --no-setup',
    ]) {
      expect(screen.getByText(command, { selector: 'code' })).toBeInTheDocument()
    }
    const what = screen.getByRole('region', { name: 'What a preset holds' })
    expect(within(what).getByText(/What never goes in: passwords, tokens and/)).toBeInTheDocument()
    const safety = screen.getByRole('region', { name: 'A preset from someone else' })
    expect(within(safety).getByText(/A preset can’t run anything/)).toBeInTheDocument()
    expect(within(safety).getByText('file://', { selector: 'code' })).toBeInTheDocument()
    const repository = screen.getByRole('region', { name: 'A preset in an addons repository' })
    expect(within(repository).getByText('.odhive/preset.toml', { selector: 'code' })).toBeInTheDocument()
  })

  it('explains running tests: scopes, the test database, results, re-run, watch, Chrome and the terminal', () => {
    render(HelpPage, { topic: 'tests' })
    expect(screen.getByRole('heading', { level: 1, name: 'Running tests' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    for (const [name, href] of [
      ['Run tests', '#run'],
      ['The test database', '#database'],
      ['Read the results', '#results'],
      ['Re-run what failed', '#rerun'],
      ['Watch mode', '#watch'],
      ['Browser (tour) tests', '#browser'],
      ['From the terminal and CI', '#terminal'],
    ]) {
      expect(within(contents).getByRole('link', { name })).toHaveAttribute('href', href)
    }
    // The exact labels of the project page, the Tests page and Ctrl+K.
    for (const label of [
      'Tests',
      'What to test',
      ...PICKER_KINDS.map((kind) => kind.label),
      'Run tests',
      'Cancel',
      'Fresh base',
      'Results',
      'Only failures and errors',
      'Open in editor',
      'Odoo output',
      'Re-run failed',
      'Watch mode',
      'Tests of shop',
      'Re-run failed tests of shop',
    ]) {
      expect(screen.getAllByText(label, { selector: 'strong' }).length, label).toBeGreaterThan(0)
    }
    for (const command of [
      'odhive test shop --module my_module',
      'odhive test shop --tags /my_module:TestSale',
      'odhive test shop --failed',
      'odhive test shop --changed',
      'odhive test shop --module my_module --junit report.xml',
      'odhive test-watch shop on',
    ]) {
      expect(screen.getByText(command, { selector: 'code' })).toBeInTheDocument()
    }
    const run = screen.getByRole('region', { name: 'Run tests' })
    expect(within(run).getByText(/never on your own databases/)).toBeInTheDocument()
    const watch = screen.getByRole('region', { name: 'Watch mode' })
    expect(within(watch).getByRole('link', { name: 'Smart Reload' })).toHaveAttribute('href', '/help/reload')
    const browser = screen.getByRole('region', { name: 'Browser (tour) tests' })
    expect(within(browser).getByRole('link', { name: 'runs Odoo in a container' })).toHaveAttribute('href', '/help/odoo-container')
    const terminal = screen.getByRole('region', { name: 'From the terminal and CI' })
    expect(within(terminal).getByText(/0 when every test passed, 1 when tests failed and 2 when the run couldn’t run/)).toBeInTheDocument()
  })

  it("explains working with a client's database: levels, password, report, start check and the terminal", () => {
    render(HelpPage, { topic: 'client-database' })
    expect(screen.getByRole('heading', { level: 1, name: 'Working with a client’s database' })).toBeInTheDocument()
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    expect(within(contents).getByRole('link', { name: 'Choose how safe' })).toHaveAttribute('href', '#levels')
    expect(within(contents).getByRole('link', { name: 'The check before Odoo starts' })).toHaveAttribute('href', '#start-check')
    for (const label of [
      'Make it client-safe',
      'Neutralize',
      'Neutralize + dev logins',
      'Neutralize + dev logins + anonymize',
      'Development password',
      'Client-safe',
      'Make safe now',
      'Start anyway',
      'Make safe…',
    ]) {
      expect(screen.getAllByText(label, { selector: 'strong' }).length, label).toBeGreaterThan(0)
    }
    for (const command of [
      'db restore shop client.zip --name shop_client --safety dev-logins',
      'db make-safe shop shop_client --safety anonymize',
    ]) {
      expect(screen.getByText(`odhive ${command}`, { selector: 'code' })).toBeInTheDocument()
    }
    const levels = screen.getByRole('region', { name: 'Choose how safe' })
    expect(within(levels).getByRole('link', { name: 'Databases page' })).toHaveAttribute('href', '/help/databases')
    // Module installs / updates and snapshot restores don't get around it.
    const check = screen.getByRole('region', { name: 'The check before Odoo starts' })
    expect(within(check).getByText(/Installing or updating modules on a stopped server checks the same way/)).toBeInTheDocument()
    expect(within(check).getByText(/starts again only if the restored database passes the check/)).toBeInTheDocument()
  })

  it('the databases topic links the client database topic', () => {
    render(HelpPage, { topic: 'databases' })
    const copies = screen.getByRole('region', { name: 'Copies and restored backups' })
    expect(within(copies).getByRole('link', { name: 'Working with a client’s database' })).toHaveAttribute(
      'href',
      '/help/client-database',
    )
  })

  it('troubleshooting explains an unreachable engine and links the container topic', () => {
    render(HelpPage, { topic: 'troubleshooting' })
    const entry = screen.getByRole('region', { name: "OdHive can't reach Docker or Podman" })
    expect(within(entry).getByRole('link', { name: 'PostgreSQL in a container' })).toHaveAttribute('href', '/help/postgres-container')
    expect(within(entry).getByRole('link', { name: 'Run Odoo in a container' })).toHaveAttribute('href', '/help/odoo-container')
    expect(within(entry).getByText('Run on this machine…', { selector: 'strong' })).toBeInTheDocument()
    expect(within(entry).getByText('No Docker or Podman socket found', { selector: 'strong' })).toBeInTheDocument()
  })

  it('lists the known problems with a table of contents', () => {
    render(HelpPage, { topic: 'troubleshooting' })
    const contents = screen.getByRole('navigation', { name: 'On this page' })
    const first = within(contents).getByRole('link', { name: PROBLEM_HELP.postgres_down.heading })
    expect(first).toHaveAttribute('href', '#postgres_down')
    expect(document.getElementById('postgres_down')).toHaveAccessibleName(PROBLEM_HELP.postgres_down.heading)
    expect(screen.getByText('odhive', { selector: 'code' })).toBeInTheDocument()
  })

  it('shows the keyboard shortcuts', () => {
    render(HelpPage, { topic: 'shortcuts' })
    expect(screen.getByRole('heading', { level: 3, name: 'Command palette' })).toBeInTheDocument()
    expect(screen.getAllByText('Ctrl').length).toBeGreaterThan(0)
    // The last topic leads back to the list.
    expect(screen.getAllByRole('link', { name: 'All help' }).length).toBeGreaterThan(0)
  })
})
