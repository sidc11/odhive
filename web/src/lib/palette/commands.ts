// What the command palette offers, and the fuzzy search over it. Pure
// functions: the component only renders and runs the result.
import type { InstanceAction } from '../actions.svelte'
import type { FeatureList } from '../api'
import { HELP_TOPICS } from '../help/topics'
import type { ProjectsState } from '../projects.svelte'
import { routeHref } from '../router.svelte'
import { allowedActions, instanceState, type InstanceState } from '../status'

export type CommandGroup = 'Pages' | 'Projects' | 'Instances' | 'Actions' | 'Help'

export interface Command {
  /** Stable and unique; also the option's DOM id suffix. */
  id: string
  group: CommandGroup
  title: string
  /** Secondary text, e.g. what an entry does. */
  hint?: string
  /** Shown as a status dot. */
  state?: InstanceState
  /** More words that find the command (not highlighted). */
  keywords?: string[]
  run: () => void
}

export interface CommandDeps {
  navigate: (href: string) => void
  /** `update` opens the "Update module" dialog; the others run at once. */
  act: (action: InstanceAction, project: string, instance: string) => void
  settings: (project: string, instance: string) => void
  /** Opens the keyboard shortcuts list. */
  shortcuts: () => void
  /** Re-runs the tests that failed in the project's newest test run; no entry without it. */
  retest?: (project: string) => void
  /** The project's feature list once read; feature switches are offered for it. */
  features?: (project: string) => FeatureList | undefined
  /** Opens the switch dialog (`to` null: back to the base branch). */
  switchFeature?: (project: string, to: string | null) => void
}

const ACTION_TITLE: Record<InstanceAction, string> = {
  start: 'Start',
  stop: 'Stop',
  restart: 'Restart',
  update: 'Update modules of',
}
const ACTION_ORDER: InstanceAction[] = ['start', 'stop', 'restart', 'update']

export function buildCommands(state: ProjectsState, deps: CommandDeps): Command[] {
  const { navigate, act, settings, shortcuts, retest, features, switchFeature } = deps
  const commands: Command[] = [
    {
      id: 'page-dashboard',
      group: 'Pages',
      title: 'Dashboard',
      keywords: ['home', 'instances'],
      run: () => navigate(routeHref({ name: 'dashboard' })),
    },
    {
      id: 'page-environment',
      group: 'Pages',
      title: 'This machine',
      hint: 'PostgreSQL, Python, wkhtmltopdf, git, uv, Docker / Podman',
      keywords: ['check', 'postgresql', 'python', 'wkhtmltopdf', 'git', 'uv', 'docker', 'podman', 'container'],
      run: () => navigate(routeHref({ name: 'environment' })),
    },
    {
      id: 'page-logs',
      group: 'Pages',
      title: 'Logs',
      hint: 'Up to 4 instance logs side by side',
      keywords: ['split', 'log', 'compare', 'side'],
      run: () => navigate(routeHref({ name: 'logs', panes: [] })),
    },
  ]
  // Groups stay together: pages, projects, instances, actions, then help.
  const actionCommands: Command[] = [
    {
      id: 'new-project',
      group: 'Actions',
      title: 'New project',
      hint: 'Open the project wizard',
      keywords: ['create', 'add', 'wizard'],
      run: () => navigate(routeHref({ name: 'new_project' })),
    },
    {
      id: 'new-project-from-preset',
      group: 'Actions',
      title: 'New project from preset',
      hint: "Start from a teammate's preset file",
      keywords: ['import', 'preset', 'share', 'teammate'],
      run: () => navigate(routeHref({ name: 'new_from_preset' })),
    },
  ]
  const helpCommands: Command[] = [
    {
      id: 'help',
      group: 'Help',
      title: 'Help',
      hint: 'Guides and troubleshooting',
      keywords: ['docs', 'guide', 'how', 'faq', 'manual'],
      run: () => navigate(routeHref({ name: 'help', topic: null })),
    },
    ...HELP_TOPICS.filter((topic) => topic.id !== 'shortcuts').map(
      (topic): Command => ({
        id: `help:${topic.id}`,
        group: 'Help',
        title: `Help: ${topic.title}`,
        hint: topic.summary,
        keywords: topic.keywords,
        run: () => navigate(routeHref({ name: 'help', topic: topic.id })),
      }),
    ),
    {
      id: 'shortcuts',
      group: 'Help',
      title: 'Keyboard shortcuts',
      hint: 'Press ? anywhere',
      keywords: ['keys', 'keyboard', 'help', 'hotkeys'],
      run: shortcuts,
    },
    {
      id: 'about',
      group: 'Help',
      title: 'About OdHive',
      hint: 'Version, license and credits',
      keywords: ['version', 'license', 'credits', 'author', 'updates'],
      run: () => navigate(routeHref({ name: 'about' })),
    },
  ]
  if (state.status !== 'ready') return [...commands, ...actionCommands, ...helpCommands]

  const instanceCommands: Command[] = []
  for (const project of state.projects) {
    commands.push({
      id: `project:${project.name}`,
      group: 'Projects',
      title: project.name,
      hint: project.odoo_version ? `Odoo ${project.odoo_version}` : 'Project',
      run: () => navigate(routeHref({ name: 'project', project: project.name })),
    })
    actionCommands.push({
      id: `config:${project.name}`,
      group: 'Actions',
      title: `Odoo settings of ${project.name}`,
      hint: 'Edit odoo.conf',
      keywords: ['config', 'conf', 'odoo.conf', 'settings', 'options'],
      run: () => navigate(routeHref({ name: 'config', project: project.name })),
    })
    actionCommands.push({
      id: `databases:${project.name}`,
      group: 'Actions',
      title: `Databases of ${project.name}`,
      hint: 'Create, restore, back up, snapshot',
      keywords: ['database', 'db', 'backup', 'restore', 'snapshot', 'duplicate'],
      run: () => navigate(routeHref({ name: 'databases', project: project.name })),
    })
    actionCommands.push({
      id: `mail:${project.name}`,
      group: 'Actions',
      title: `Mail of ${project.name}`,
      hint: 'Mail caught from Odoo',
      keywords: ['mail', 'email', 'inbox', 'smtp', 'catcher'],
      run: () => navigate(routeHref({ name: 'mail', project: project.name })),
    })
    actionCommands.push({
      id: `modules:${project.name}`,
      group: 'Actions',
      title: `Modules of ${project.name}`,
      hint: 'Browse, install and update modules',
      keywords: ['module', 'modules', 'addon', 'addons', 'apps', 'install', 'manifest', 'depends'],
      run: () => navigate(routeHref({ name: 'modules', project: project.name })),
    })
    actionCommands.push({
      id: `tests:${project.name}`,
      group: 'Actions',
      title: `Tests of ${project.name}`,
      hint: "Run Odoo's tests of a module on a throwaway database",
      keywords: ['test', 'tests', 'run', 'unittest', 'tour', 'failing', 'test-tags'],
      run: () => navigate(routeHref({ name: 'tests', project: project.name })),
    })
    if (retest) {
      actionCommands.push({
        id: `retest:${project.name}`,
        group: 'Actions',
        title: `Re-run failed tests of ${project.name}`,
        hint: 'Only the tests that failed in the last run',
        keywords: ['test', 'tests', 'rerun', 'failed', 'again'],
        run: () => retest(project.name),
      })
    }
    actionCommands.push({
      id: `features:${project.name}`,
      group: 'Actions',
      title: `Features of ${project.name}`,
      hint: 'Git branches with their own database',
      keywords: ['feature', 'features', 'branch', 'git', 'new feature', 'finish', 'merge'],
      run: () => navigate(routeHref({ name: 'features', project: project.name })),
    })
    const list = features?.(project.name)
    if (list && switchFeature) {
      for (const feature of list.features) {
        if (feature.name === list.current) continue
        actionCommands.push({
          id: `switch-feature:${project.name}:${feature.name}`,
          group: 'Actions',
          title: `Switch ${project.name} to feature ${feature.name}`,
          hint: `Branch ${feature.branch}, database ${feature.database}`,
          keywords: ['feature', 'switch', 'branch', 'checkout', 'git', feature.branch],
          run: () => switchFeature(project.name, feature.name),
        })
      }
      const current = list.current == null ? undefined : list.features.find((feature) => feature.name === list.current)
      if (current) {
        actionCommands.push({
          id: `switch-base:${project.name}`,
          group: 'Actions',
          title: `Switch ${project.name} back to the base branch`,
          hint: `Leaves feature ${current.name} for ${current.base}`,
          keywords: ['feature', 'switch', 'branch', 'base', 'git', current.base],
          run: () => switchFeature(project.name, null),
        })
      }
    }
    for (const view of project.instances) {
      const name = `${project.name}/${view.id}`
      const status = instanceState(view)
      instanceCommands.push({
        id: `instance:${name}`,
        group: 'Instances',
        title: name,
        hint: view.db ? `Database ${view.db}` : undefined,
        state: status,
        keywords: view.db ? [view.db] : undefined,
        run: () => navigate(routeHref({ name: 'instance', project: project.name, instance: view.id })),
      })
      const allowed = allowedActions(project, view)
      for (const action of ACTION_ORDER) {
        if (!allowed[action]) continue
        actionCommands.push({
          id: `${action}:${name}`,
          group: 'Actions',
          title: `${ACTION_TITLE[action]} ${name}`,
          state: status,
          run: () => act(action, project.name, view.id),
        })
      }
      actionCommands.push({
        id: `logs:${name}`,
        group: 'Actions',
        title: `Split log view with ${name}`,
        hint: 'Follow this log next to others',
        keywords: ['split', 'logs', 'side'],
        run: () => navigate(routeHref({ name: 'logs', panes: [{ project: project.name, instance: view.id }] })),
      })
      actionCommands.push({
        id: `settings:${name}`,
        group: 'Actions',
        title: `Settings of ${name}`,
        hint: 'Reload, auto-fix, arguments, environment',
        keywords: ['configure', 'options', 'env', 'arguments', 'reload', 'autofix'],
        run: () => settings(project.name, view.id),
      })
    }
  }
  return [...commands, ...instanceCommands, ...actionCommands, ...helpCommands]
}

export interface Match {
  command: Command
  /** Indices in `command.title` to highlight. */
  positions: number[]
  score: number
}

/** Most results shown at once. */
export const MAX_RESULTS = 50

function isBoundary(text: string, index: number): boolean {
  if (index === 0) return true
  return /[\s/_.\-:]/.test(text[index - 1] ?? '')
}

/** Longest title or keyword scored; longer text is cut (titles are short). */
const MAX_TEXT = 200

/**
 * Scores `needle` (lower case, no spaces) as a subsequence of `haystack`,
 * choosing the best alignment: each matched character counts, word starts
 * and runs of consecutive characters more; gaps, a late start and extra
 * length less.
 */
export function fuzzyScore(needle: string, haystack: string): { score: number; positions: number[] } | null {
  if (needle === '') return { score: 0, positions: [] }
  const text = haystack.slice(0, MAX_TEXT).toLowerCase()
  const n = needle.length
  const m = text.length
  if (n > m) return null
  // best[i][j]: best score with needle[i] matched at text[j]; from[i][j]: where needle[i-1] was.
  const best: number[][] = []
  const from: number[][] = []
  for (let i = 0; i < n; i += 1) {
    const row = new Array<number>(m).fill(-Infinity)
    const back = new Array<number>(m).fill(-1)
    for (let j = i; j < m; j += 1) {
      if (text[j] !== needle[i]) continue
      const own = 1 + (isBoundary(text, j) ? 4 : 0)
      if (i === 0) {
        row[j] = own - j * 0.05
        continue
      }
      const previous = best[i - 1] ?? []
      for (let k = i - 1; k < j; k += 1) {
        const base = previous[k] ?? -Infinity
        if (base === -Infinity) continue
        const link = k === j - 1 ? 4 : -Math.min(j - k - 1, 10) * 0.1
        if (base + own + link > (row[j] ?? -Infinity)) {
          row[j] = base + own + link
          back[j] = k
        }
      }
    }
    best.push(row)
    from.push(back)
  }
  const last = best[n - 1] ?? []
  let end = -1
  for (let j = 0; j < m; j += 1) if ((last[j] ?? -Infinity) > (last[end] ?? -Infinity)) end = j
  if (end === -1) return null
  const positions: number[] = []
  for (let i = n - 1, j = end; i >= 0; i -= 1) {
    positions.push(j)
    j = from[i]?.[j] ?? -1
  }
  // Of equal matches, the shorter text is the closer one.
  return { score: (last[end] ?? 0) - (m - n) * 0.02, positions: positions.reverse() }
}

/** Commands matching `query`, best first (ties keep the list order). */
export function search(commands: Command[], query: string): Match[] {
  const needle = query.toLowerCase().replace(/\s+/g, '')
  const matches: (Match & { order: number })[] = []
  commands.forEach((command, order) => {
    const inTitle = fuzzyScore(needle, command.title)
    if (inTitle) {
      matches.push({ command, positions: inTitle.positions, score: inTitle.score, order })
      return
    }
    // Keywords and the hint find a command too, ranked below title hits.
    let other: number | null = null
    for (const text of [...(command.keywords ?? []), command.hint ?? '']) {
      const found = fuzzyScore(needle, text)
      if (found && (other === null || found.score > other)) other = found.score
    }
    if (other !== null) matches.push({ command, positions: [], score: other / 2, order })
  })
  if (needle !== '') matches.sort((a, b) => b.score - a.score || a.order - b.order)
  return matches.slice(0, MAX_RESULTS).map(({ command, positions, score }) => ({ command, positions, score }))
}

/** `title` cut into plain and highlighted parts (rendered as text, never HTML). */
export function highlight(title: string, positions: number[]): { text: string; mark: boolean }[] {
  const marked = new Set(positions)
  const parts: { text: string; mark: boolean }[] = []
  for (let i = 0; i < title.length; i += 1) {
    const mark = marked.has(i)
    const last = parts[parts.length - 1]
    if (last && last.mark === mark) last.text += title[i]
    else parts.push({ text: title[i] ?? '', mark })
  }
  return parts
}
