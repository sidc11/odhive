import { describe, expect, it, vi } from 'vitest'
import type { ProjectsState } from '../projects.svelte'
import { featureInfo, featureList, instanceView, live, project } from '../../test-fixtures'
import { buildCommands, fuzzyScore, highlight, MAX_RESULTS, search, type Command } from './commands'

const READY: ProjectsState = {
  status: 'ready',
  projects: [
    project('shop', [
      instanceView('main', { live: live('shop', 'main', { state: 'running', pid: 1 }) }),
      instanceView('test'),
    ]),
    project('crm', [instanceView('main')], { has_venv: false }),
  ],
}

/** The help entries, always last. */
const HELP = [
  'help',
  'help:getting-started',
  'help:start-stop',
  'help:update-module',
  'help:modules',
  'help:reload',
  'help:tests',
  'help:features',
  'help:presets',
  'help:ai-tools',
  'help:databases',
  'help:client-database',
  'help:mail',
  'help:postgres-container',
  'help:odoo-container',
  'help:logs',
  'help:settings',
  'help:troubleshooting',
  'shortcuts',
  'about',
]

function deps() {
  return { navigate: vi.fn(), act: vi.fn(), settings: vi.fn(), shortcuts: vi.fn() }
}

const ids = (commands: { id: string }[]): string[] => commands.map((command) => command.id)

describe('buildCommands', () => {
  it('always offers the pages, the wizard and the help', () => {
    const commands = buildCommands({ status: 'loading' }, deps())
    expect(ids(commands)).toEqual(['page-dashboard', 'page-environment', 'page-logs', 'new-project', 'new-project-from-preset', ...HELP])
  })

  it('opens Help and its topics', () => {
    const d = deps()
    const commands = buildCommands({ status: 'loading' }, d)
    expect(search(commands, 'faq')[0]?.command.id).toBe('help')
    expect(search(commands, 'snapshot')[0]?.command.id).toBe('help:databases')
    expect(search(commands, 'smtp')[0]?.command.id).toBe('help:mail')
    expect(search(commands, 'uninstall')[0]?.command.id).toBe('help:modules')
    expect(search(commands, 'rootless')[0]?.command.id).toBe('help:postgres-container')
    expect(search(commands, 'rebuild')[0]?.command.id).toBe('help:odoo-container')
    expect(search(commands, 'anonymize')[0]?.command.id).toBe('help:client-database')
    expect(search(commands, 'junit')[0]?.command.id).toBe('help:tests')
    expect(search(commands, 'stash')[0]?.command.id).toBe('help:features')
    expect(search(commands, 'odhive-preset.toml')[0]?.command.id).toBe('help:presets')
    expect(search(commands, 'mcp')[0]?.command.id).toBe('help:ai-tools')
    expect(search(commands, 'disconnect')[0]?.command.id).toBe('help:ai-tools')
    expect(commands.find((command) => command.id === 'help:ai-tools')?.title).toBe('Help: Use OdHive from AI tools')
    const reload = commands.find((command) => command.id === 'help:reload')
    expect(reload).toMatchObject({ group: 'Help', title: 'Help: Reload when you save files' })
    reload?.run()
    expect(d.navigate).toHaveBeenCalledWith('/help/reload')
    commands.find((command) => command.id === 'help')?.run()
    expect(d.navigate).toHaveBeenLastCalledWith('/help')
  })

  it('opens the keyboard shortcuts', () => {
    const d = deps()
    const commands = buildCommands(READY, d)
    expect(commands.find((command) => command.id === 'shortcuts')).toMatchObject({ group: 'Help', title: 'Keyboard shortcuts' })
    expect(search(commands, 'hotkeys')[0]?.command.id).toBe('shortcuts')
    commands.find((command) => command.id === 'shortcuts')?.run()
    expect(d.shortcuts).toHaveBeenCalledOnce()
  })

  it('opens About last', () => {
    const d = deps()
    const commands = buildCommands(READY, d)
    expect(commands[commands.length - 1]).toMatchObject({ id: 'about', group: 'Help', title: 'About OdHive' })
    expect(search(commands, 'version')[0]?.command.id).toBe('about')
    commands[commands.length - 1]?.run()
    expect(d.navigate).toHaveBeenCalledWith('/help/about')
  })

  it('lists projects, instances and the actions each instance allows', () => {
    const commands = buildCommands(READY, deps())
    expect(ids(commands)).toEqual([
      'page-dashboard',
      'page-environment',
      'page-logs',
      'project:shop',
      'project:crm',
      'instance:shop/main',
      'instance:shop/test',
      'instance:crm/main',
      'new-project',
      'new-project-from-preset',
      // Odoo options per project, then per instance. Running: stop and
      // restart, no start. Stopped: start only. Both: update modules.
      // No venv: nothing to run. Settings: always.
      'config:shop',
      'databases:shop',
      'mail:shop',
      'modules:shop',
      'tests:shop',
      'features:shop',
      'stop:shop/main',
      'restart:shop/main',
      'update:shop/main',
      'logs:shop/main',
      'settings:shop/main',
      'start:shop/test',
      'update:shop/test',
      'logs:shop/test',
      'settings:shop/test',
      'config:crm',
      'databases:crm',
      'mail:crm',
      'modules:crm',
      'tests:crm',
      'features:crm',
      'logs:crm/main',
      'settings:crm/main',
      ...HELP,
    ])
    const main = commands.find((command) => command.id === 'instance:shop/main')
    expect(main).toMatchObject({ group: 'Instances', title: 'shop/main', state: 'running', hint: 'Database db_main' })
  })

  it('opens the Odoo settings of a project', () => {
    const d = deps()
    const config = buildCommands(READY, d).find((command) => command.id === 'config:shop')
    expect(config?.title).toBe('Odoo settings of shop')
    config?.run()
    expect(d.navigate).toHaveBeenCalledWith('/projects/shop/config')
  })

  it('opens the Tests page of a project, and re-runs failed tests only when it can', () => {
    const d = deps()
    const tests = buildCommands(READY, d).find((command) => command.id === 'tests:shop')
    expect(tests?.title).toBe('Tests of shop')
    tests?.run()
    expect(d.navigate).toHaveBeenCalledWith('/projects/shop/tests')
    expect(search(buildCommands(READY, d), 'unittest')[0]?.command.id).toBe('tests:shop')
    expect(buildCommands(READY, d).some((command) => command.id.startsWith('retest:'))).toBe(false)

    const retest = vi.fn()
    const commands = buildCommands(READY, { ...d, retest })
    const entry = commands.find((command) => command.id === 'retest:shop')
    expect(entry?.title).toBe('Re-run failed tests of shop')
    entry?.run()
    expect(retest).toHaveBeenCalledWith('shop')
    expect(search(commands, 'rerun failed')[0]?.command.id).toMatch(/^retest:/)
  })

  it('opens the Features page, and offers a switch to each other feature once the list is read', () => {
    const d = deps()
    const page = buildCommands(READY, d).find((command) => command.id === 'features:shop')
    expect(page?.title).toBe('Features of shop')
    page?.run()
    expect(d.navigate).toHaveBeenCalledWith('/projects/shop/features')
    expect(buildCommands(READY, d).some((command) => command.id.startsWith('switch-'))).toBe(false)

    const switchFeature = vi.fn()
    const list = featureList([featureInfo('qr', { current: true }), featureInfo('pos')], { current: 'qr' })
    const features = (name: string) => (name === 'shop' ? list : undefined)
    const commands = buildCommands(READY, { ...d, features, switchFeature })
    const switches = ids(commands).filter((id) => id.startsWith('switch-'))
    expect(switches).toEqual(['switch-feature:shop:pos', 'switch-base:shop'])
    const pos = commands.find((command) => command.id === 'switch-feature:shop:pos')
    expect(pos).toMatchObject({ title: 'Switch shop to feature pos', hint: 'Branch feature/pos, database shop_main_pos' })
    pos?.run()
    expect(switchFeature).toHaveBeenCalledWith('shop', 'pos')
    commands.find((command) => command.id === 'switch-base:shop')?.run()
    expect(switchFeature).toHaveBeenLastCalledWith('shop', null)
    expect(search(commands, 'switch pos')[0]?.command.id).toBe('switch-feature:shop:pos')
    expect(search(commands, 'feature/pos')[0]?.command.id).toBe('switch-feature:shop:pos')
  })

  it('opens the module browser of a project', () => {
    const d = deps()
    const modules = buildCommands(READY, d).find((command) => command.id === 'modules:shop')
    expect(modules?.title).toBe('Modules of shop')
    modules?.run()
    expect(d.navigate).toHaveBeenCalledWith('/projects/shop/modules')
    expect(search(buildCommands(READY, d), 'addons')[0]?.command.id).toBe('modules:shop')
  })

  it('keeps each group together, whatever the number of projects', () => {
    const groups = buildCommands(READY, deps()).map((command) => command.group)
    expect(groups.filter((group, i) => group !== groups[i - 1])).toEqual(['Pages', 'Projects', 'Instances', 'Actions', 'Help'])
  })

  it('a project that failed to load cannot be started', () => {
    const broken: ProjectsState = {
      status: 'ready',
      projects: [project('old', [instanceView('main')], { error: 'bad odhive.toml' })],
    }
    expect(ids(buildCommands(broken, deps())).filter((id) => id.startsWith('start:'))).toEqual([])
  })

  it('runs navigation and actions through its dependencies', () => {
    const d = deps()
    const commands = buildCommands(READY, d)
    const byId = (id: string): Command => commands.find((command) => command.id === id) as Command
    byId('new-project').run()
    byId('project:shop').run()
    byId('instance:shop/test').run()
    byId('start:shop/test').run()
    byId('restart:shop/main').run()
    byId('settings:crm/main').run()
    byId('page-logs').run()
    byId('logs:shop/test').run()
    expect(d.navigate.mock.calls).toEqual([
      ['/new'],
      ['/projects/shop'],
      ['/projects/shop/instances/test'],
      ['/logs'],
      ['/logs/shop/test'],
    ])
    expect(d.act.mock.calls).toEqual([
      ['start', 'shop', 'test'],
      ['restart', 'shop', 'main'],
    ])
    expect(d.settings.mock.calls).toEqual([['crm', 'main']])
    expect(search(commands, 'settings crm')[0]?.command.id).toBe('settings:crm/main')
  })

  it('encodes names in links', () => {
    const d = deps()
    const odd: ProjectsState = { status: 'ready', projects: [project('a b', [instanceView('x%y')])] }
    buildCommands(odd, d)
      .find((command) => command.id === 'instance:a b/x%y')
      ?.run()
    expect(d.navigate).toHaveBeenCalledWith('/projects/a%20b/instances/x%25y')
  })
})

describe('fuzzyScore', () => {
  it('matches a subsequence, case-insensitively', () => {
    expect(fuzzyScore('shmn', 'shop/main')?.positions).toEqual([0, 1, 5, 8])
    expect(fuzzyScore('SHOP'.toLowerCase(), 'Shop')?.positions).toEqual([0, 1, 2, 3])
    expect(fuzzyScore('xyz', 'shop/main')).toBeNull()
    expect(fuzzyScore('niam', 'main')).toBeNull()
  })

  it('prefers word starts over letters inside words', () => {
    // "m" of "main", not the "m" inside "demo".
    expect(fuzzyScore('dm', 'demo/main')?.positions).toEqual([0, 5])
    // Both runs start words; the tighter one wins.
    expect(fuzzyScore('sm', 'start shop/main')?.positions).toEqual([6, 11])
    expect(fuzzyScore('sm', 'stash/main')?.positions).toEqual([0, 6])
  })

  it('does not skip ahead to a word start it cannot finish from', () => {
    // Taking the "s" of "shop" would leave no "t" after it.
    expect(fuzzyScore('rstshmain', 'restart shop/main')?.positions).toEqual([0, 2, 3, 8, 9, 13, 14, 15, 16])
  })

  it('finds the best start, not only the first', () => {
    // The first "m" is inside "demo"; starting at "main" scores better.
    expect(fuzzyScore('main', 'demo/main')?.positions).toEqual([5, 6, 7, 8])
  })

  it('scores consecutive and word-start matches higher', () => {
    const tight = fuzzyScore('shop', 'shop/main')?.score ?? 0
    const loose = fuzzyScore('shop', 'stash hoop')?.score ?? 0
    expect(tight).toBeGreaterThan(loose)
  })
})

describe('search', () => {
  const commands = buildCommands(READY, deps())

  it('returns everything in list order for an empty query', () => {
    expect(ids(search(commands, '  ').map((match) => match.command))).toEqual(ids(commands).slice(0, MAX_RESULTS))
  })

  it('ranks the closest title first and ignores spaces in the query', () => {
    const results = search(commands, 'restart shop main').map((match) => match.command.id)
    expect(results[0]).toBe('restart:shop/main')
    expect(search(commands, 'stop')[0]?.command.id).toBe('stop:shop/main')
    expect(search(commands, 'crm')[0]?.command.id).toBe('project:crm')
    expect(search(commands, 'crm main')[0]?.command.id).toBe('instance:crm/main')
  })

  it('finds commands by keyword and hint, below title matches', () => {
    expect(search(commands, 'postgres').map((match) => match.command.id)).toEqual([
      'help:postgres-container',
      'page-environment',
      'help:troubleshooting',
      'help:client-database',
    ])
    const create = search(commands, 'wizard')
    expect(create[0]?.command.id).toBe('new-project')
    expect(create[0]?.positions).toEqual([])
    // "db_test" is the keyword of shop/test.
    expect(search(commands, 'db_test')[0]?.command.id).toBe('instance:shop/test')
  })

  it('caps the number of results', () => {
    const many: Command[] = Array.from({ length: MAX_RESULTS + 10 }, (_, i) => ({
      id: `c${i}`,
      group: 'Pages',
      title: `Command ${i}`,
      run: () => {},
    }))
    expect(search(many, 'command')).toHaveLength(MAX_RESULTS)
  })
})

describe('highlight', () => {
  it('splits the title into marked runs', () => {
    expect(highlight('shop/main', [0, 1, 5])).toEqual([
      { text: 'sh', mark: true },
      { text: 'op/', mark: false },
      { text: 'm', mark: true },
      { text: 'ain', mark: false },
    ])
    expect(highlight('abc', [])).toEqual([{ text: 'abc', mark: false }])
  })
})
