// The help bundled with the app: it works offline and is rendered as text
// (see markup.ts). Follow docs/wording.md; name buttons by their exact label.
import type { Problem } from '../errors/friendly'

export const REPO_URL = 'https://github.com/sidc11/odhive'
export const DOCS_URL = `${REPO_URL}#readme`
export const ISSUES_URL = `${REPO_URL}/issues/new/choose`

export const HELP_TOPIC_IDS = [
  'getting-started',
  'start-stop',
  'update-module',
  'modules',
  'reload',
  'tests',
  'features',
  'presets',
  'ai-tools',
  'databases',
  'client-database',
  'mail',
  'postgres-container',
  'odoo-container',
  'logs',
  'settings',
  'troubleshooting',
  'shortcuts',
] as const

export type HelpTopicId = (typeof HELP_TOPIC_IDS)[number]

export function isHelpTopicId(value: string): value is HelpTopicId {
  return (HELP_TOPIC_IDS as readonly string[]).includes(value)
}

/** One piece of a section. Text fields take the inline markup of markup.ts. */
export type Block =
  | { kind: 'p'; text: string }
  /** Numbered steps, done in order. */
  | { kind: 'steps'; items: string[] }
  | { kind: 'list'; items: string[] }
  /** A command to type in a terminal (shown, never run). */
  | { kind: 'command'; command: string }
  | { kind: 'tip'; text: string }
  /** The keyboard shortcut list (shortcuts.svelte.ts). */
  | { kind: 'shortcuts' }
  /**
   * A screenshot bundled in public/help/ as `<name>-light.png` and
   * `<name>-dark.png` (made by e2e/screenshots.spec.ts), shown in the theme
   * of the page. Width and height are the files' own.
   */
  | { kind: 'image'; name: string; alt: string; width: number; height: number }

export interface Section {
  /** Anchor on the page: lowercase letters, digits, - and _. */
  id: string
  heading: string
  blocks: Block[]
}

export type HelpGroup = 'Start here' | 'How to' | 'When something goes wrong' | 'Reference'

export const HELP_GROUPS: HelpGroup[] = ['Start here', 'How to', 'When something goes wrong', 'Reference']

export interface HelpTopic {
  id: HelpTopicId
  group: HelpGroup
  title: string
  /** One line, shown in the topic list. */
  summary: string
  /** More words that find it in the command palette. */
  keywords: string[]
  sections: Section[]
}

const p = (text: string): Block => ({ kind: 'p', text })
const steps = (...items: string[]): Block => ({ kind: 'steps', items })
const list = (...items: string[]): Block => ({ kind: 'list', items })
const command = (text: string): Block => ({ kind: 'command', command: text })
const tip = (text: string): Block => ({ kind: 'tip', text })
/** Every screenshot is taken at this size (e2e/screenshots.spec.ts). */
export const SCREENSHOT_SIZE = { width: 1200, height: 750 } as const
const image = (name: string, alt: string): Block => ({ kind: 'image', name, alt, ...SCREENSHOT_SIZE })

/**
 * The known problems of errors/friendly.ts, in the words of its sentences,
 * with what to do. A `Record` so a new problem can't be left out.
 */
export const PROBLEM_HELP: Record<Problem, Omit<Section, 'id'>> = {
  postgres_down: {
    heading: "PostgreSQL isn't running, or OdHive can't sign in to it",
    blocks: [
      p('Odoo keeps everything in a PostgreSQL database, so nothing works without it.'),
      steps(
        'Open [This machine](/environment). The PostgreSQL check says what is wrong and shows the command that fixes it.',
        'Start PostgreSQL (or create your user in it), then press **Check again**.',
        'Try what you were doing again.',
      ),
      tip('If PostgreSQL asks for a password, OdHive uses the project’s `db_password`, `PGPASSWORD`, or a matching line in `~/.pgpass` (a file only you may read, mode 0600), as Odoo does.'),
    ],
  },
  postgres_tools_missing: {
    heading: "PostgreSQL's command-line tools aren't installed",
    blocks: [
      p('Backups, restores and copies use the PostgreSQL client tools (`pg_dump`, `pg_restore`, `psql`).'),
      steps(
        'Install the PostgreSQL client package of your system. [This machine](/environment) shows the command.',
        'Try again.',
      ),
    ],
  },
  port_taken: {
    heading: 'The ports are in use, so Odoo has nowhere to listen',
    blocks: [
      p(
        'Each Odoo server needs a free port. OdHive picks one by itself, but every port it tries is taken — or the server has its own port set, and another program has it.',
      ),
      list(
        'Stop an Odoo server you don’t need, then start again.',
        'Close another program that listens on those ports (an Odoo started by hand, for example).',
        'Give this Odoo server another port: **Use another port** on the message, or **Port** in its Settings. Leave it empty to let OdHive pick.',
      ),
    ],
  },
  python_missing: {
    heading: "This project's Python isn't set up yet",
    blocks: [
      p('Each project has its own Python with the packages its Odoo needs.'),
      p('Press **Set up Python** where the error shows. It installs Odoo’s requirements, which takes a few minutes.'),
    ],
  },
  python_broken: {
    heading: "This project's Python is broken",
    blocks: [
      p('This happens when the Python it was made from is removed or upgraded.'),
      p('Press **Set up Python again** where the error shows. Your modules and databases are not touched.'),
    ],
  },
  python_package_missing: {
    heading: 'A Python package is missing',
    blocks: [
      p('A module imports a package the project’s Python doesn’t have, so Odoo stops while loading it.'),
      list(
        'Accept the offer to install it when OdHive asks.',
        'Or let OdHive do it every time: in the Odoo server’s **Settings**, set **When a Python package is missing** to **Install it for me**.',
      ),
    ],
  },
  system_library_missing: {
    heading: 'A system library is missing',
    blocks: [
      p('Some Python packages need a library from your system to install (for example the headers of `libpq` or `libldap`).'),
      steps(
        'Install the package the message names, with your system’s package manager. The error shows the command when OdHive knows it.',
        'Try again.',
      ),
    ],
  },
  name_taken: {
    heading: 'Something with that name already exists',
    blocks: [p('A database, backup or restore point already has that name. Press **Choose another name** and pick a new one.')],
  },
  database_in_use: {
    heading: 'An Odoo server is using this database right now',
    blocks: [p('Deleting, restoring or going back to a restore point needs the database to itself. Stop the Odoo servers that use it, then try again.')],
  },
  database_busy: {
    heading: 'OdHive is still working on this database',
    blocks: [
      p('A backup, copy, restore, restore point or delete of the database is running. An Odoo server can’t start on it until that is done (a copy made from a database in use fails). Wait for it on the **Databases** page, then try again.'),
    ],
  },
  source_missing: {
    heading: "The Odoo source folder of this project can't be found",
    blocks: [p('The folder with Odoo’s code was moved or deleted. Put it back where it was, or make a new project with another Odoo source.')],
  },
  git_missing: {
    heading: "Git isn't installed",
    blocks: [
      p('OdHive uses Git to download Odoo. Install it with your system’s package manager, then try again. [This machine](/environment) shows the command.'),
    ],
  },
  engine_unavailable: {
    heading: "OdHive can't reach Docker or Podman",
    blocks: [
      p('A project set to an OdHive PostgreSQL container, or to run Odoo in a container, needs the engine running. The **Docker / Podman** check on [This machine](/environment) says what is wrong:'),
      list(
        '**No Docker or Podman socket found** — Podman (or Docker) isn’t installed, or its socket isn’t started. For rootless Podman: `systemctl --user enable --now podman.socket`.',
        '**The container engine is not running** — start it with the command the check shows, then press **Check again**.',
        '**No permission to use** the socket — it belongs to another user or to root. Use rootless Podman rather than joining the `docker` group.',
      ),
      tip('The project can go back to PostgreSQL on this machine: remove `[postgres]` from its `odhive.toml`. See [PostgreSQL in a container](/help/postgres-container). A project that runs Odoo in a container can go back with **Run on this machine…** on its page; see [Run Odoo in a container](/help/odoo-container).'),
    ],
  },
  unreachable: {
    heading: "OdHive isn't answering",
    blocks: [
      p('The OdHive service in the background may have stopped. Start it again in a terminal, then reload this page:'),
      command('odhive'),
    ],
  },
}

/** The order of the troubleshooting page: the most common first. */
export const PROBLEM_ORDER: Problem[] = [
  'postgres_down',
  'port_taken',
  'python_package_missing',
  'system_library_missing',
  'python_missing',
  'python_broken',
  'postgres_tools_missing',
  'name_taken',
  'database_in_use',
  'database_busy',
  'source_missing',
  'git_missing',
  'engine_unavailable',
  'unreachable',
]

export const HELP_TOPICS: HelpTopic[] = [
  {
    id: 'getting-started',
    group: 'Start here',
    title: 'Getting started',
    summary: 'Your first project in three steps, from nothing to Odoo in the browser.',
    keywords: ['first', 'begin', 'new project', 'wizard', 'tutorial', 'setup'],
    sections: [
      {
        id: 'before',
        heading: 'Before you start',
        blocks: [
          p('Odoo needs PostgreSQL, Python and a few tools on this computer. Open [This machine](/environment): when every check is green, you’re ready.'),
          tip('Each check that isn’t green shows the command that fixes it. Run it in a terminal, then press **Check again**.'),
        ],
      },
      {
        id: 'three-steps',
        heading: 'Make your first project',
        blocks: [
          p('Press **New project** (the + next to Projects in the side bar, or on the [Dashboard](/)). The wizard has three steps:'),
          steps(
            '**Odoo** — pick the Odoo you want. **Download** gets Odoo Community 19 or 20 from GitHub (about 1 GB), or **Use this folder** takes one you already have. Add Odoo Enterprise here if you have it.',
            '**Your modules** — add the folders with your own modules. You can skip this step.',
            '**Name & create** — give the project a name and press **Create project**. OdHive sets up Python, installs what Odoo needs and picks a free port and a database name.',
          ),
          image('new-project-odoo', 'Step 1 of the New project wizard: a list of Odoo versions to choose from, with Download and Use this folder below it.'),
          image('new-project-create', 'Step 3 of the New project wizard: the project name filled in, a summary of the defaults, and the Create project button.'),
          tip('Want another Python, port or database name? Turn on **Change these defaults** on the last step.'),
        ],
      },
      {
        id: 'run',
        heading: 'Run it',
        blocks: [
          p('Back on the Dashboard, your project has a card. Press **Start**, wait for “Running on port …”, then press **Open Odoo**. Odoo asks you to create its first database the first time.'),
          image('dashboard-running', 'The Dashboard with a project card that says Running on port, and its Stop, Open Odoo and Update module buttons.'),
          tip('Mail Odoo sends — a password reset, an invitation — stays on this computer: open **Mail** on the project page to read it. See [Mail](/help/mail).'),
          p('Next: [Start and stop Odoo](/help/start-stop) and [Update a module](/help/update-module).'),
        ],
      },
    ],
  },
  {
    id: 'start-stop',
    group: 'How to',
    title: 'Start and stop Odoo',
    summary: 'Start, stop and restart, open Odoo, and read what the status means.',
    keywords: ['run', 'restart', 'open', 'status', 'debug mode', 'browser'],
    sections: [
      {
        id: 'buttons',
        heading: 'The buttons',
        blocks: [
          list(
            '**Start** / **Stop** — on each project card and on the Odoo server’s page.',
            '**Open Odoo** — opens Odoo in a new browser tab.',
            '**More** → **Restart**, **Debug mode** (Odoo with its developer tools on), **Log**, **Databases**, **Odoo settings** and **Settings**.',
          ),
          p('The [command palette](/help/shortcuts) does the same: press Ctrl+K and type “start”.'),
        ],
      },
      {
        id: 'status',
        heading: 'What the status says',
        blocks: [
          list(
            '**Running on port 8069** — Odoo is up; **Open Odoo** works.',
            '**Starting…** — Odoo is loading; this takes a few seconds, longer the first time.',
            '**Stopped** — you stopped it, or it was never started.',
            '**Stopped unexpectedly — see why** / **Couldn’t start — see why** — the link opens the log at the problem. See [Troubleshooting](/help/troubleshooting).',
            '**Running outside OdHive** — an Odoo started another way uses this server’s port.',
          ),
          tip('Turn on **Show details** to see the port, database, branch, uptime, CPU and memory of each Odoo server.'),
        ],
      },
      {
        id: 'closing',
        heading: 'When you close the browser',
        blocks: [
          p('OdHive keeps running in the background, and so do your Odoo servers. To stop everything, run:'),
          command('odhive quit'),
          p('To sign this browser out, choose **Sign out** in the Help menu at the top. Every browser tab is signed out; run `odhive` to get a new sign-in link. To replace the API token itself (the CLI and the desktop app read the new one by themselves), run:'),
          command('odhive token rotate'),
        ],
      },
    ],
  },
  {
    id: 'update-module',
    group: 'How to',
    title: 'Update a module',
    summary: 'Load your changed fields, views and data into the database.',
    keywords: ['upgrade', '-u', 'module', 'install', 'views', 'xml', 'fields'],
    sections: [
      {
        id: 'how',
        heading: 'How to update',
        blocks: [
          steps(
            'Press **Update module…** on the project card (or on the Odoo server’s page).',
            'Type the module names, separated by commas. Suggestions come from your module folders first; `all` updates every module.',
            'Press **Update and restart** (or **Start and update** when Odoo is stopped).',
          ),
          p('Odoo restarts once with the update (the same as `odoo-bin -u my_module`). The next restarts don’t repeat it. The dialog remembers your last choice.'),
        ],
      },
      {
        id: 'when',
        heading: 'When you need it',
        blocks: [
          p('Python code only needs a restart. Changed fields, views, menus, security rules and data files need an update. With **Reload Odoo for me** on, OdHive does this for you when you save — see [Reload when you save files](/help/reload).'),
          tip('To see which modules need an update, open **Modules** on the project page and choose **Needs update** — see [Modules](/help/modules).'),
        ],
      },
    ],
  },
  {
    id: 'modules',
    group: 'How to',
    title: 'Modules',
    summary: 'See every module the project can load, its state in each database and what it depends on.',
    keywords: ['module', 'modules', 'addon', 'addons', 'apps', 'manifest', 'depends', 'dependency', 'install', 'uninstall', 'state'],
    sections: [
      {
        id: 'page',
        heading: 'The Modules page',
        blocks: [
          p('Open **Modules** on the project page, or type “modules” in the [command palette](/help/shortcuts). It lists every module the project’s Odoo can load — from your module folders, Odoo and Enterprise — and how each database stands with it. Odoo doesn’t need to run: OdHive reads the manifests and the databases itself.'),
          image('modules', 'The Modules page: three of the project’s own modules with their state in database shop_main (installed, not installed, needs update), and Shop Sales open beside the list with an Update button and its manifest.'),
          p('Search by technical name, name or summary, or narrow the list by **Source**, **State**, **Category** and, when the project’s Odoo servers use more than one database, **Database**. **Clear filters** shows everything again; **Reload** reads the folders and databases again, for example after an install.'),
          tip('Pages start simple: the list shows your own modules first. Switch on **Show Odoo and Enterprise modules by default** to start with all sources. The **Source** filter changes it either way.'),
        ],
      },
      {
        id: 'states',
        heading: 'States in each database',
        blocks: [
          p('Each module shows a chip per database (with the database’s name when there are several):'),
          list(
            '**installed** — installed and up to date.',
            '**needs update** — installed, but its manifest has a newer version: update it to load the changes.',
            '**not installed** — Odoo knows it but it isn’t installed.',
            '**to install**, **to update**, **to remove** — Odoo does this at its next module update.',
            '**not installable** — Odoo marked it as not installable.',
            '**not listed** — the database doesn’t know it yet (added after Odoo’s last Update Apps List). Installing it lists it.',
          ),
          p('**manifest error**, **dependency problem** and **cycle** mark modules Odoo can’t load: a manifest it can’t read, a dependency that is missing or not installable, or modules that depend on each other in a circle. **App** marks applications.'),
          tip('A database that can’t be read — missing, or PostgreSQL not running — shows a note instead of chips.'),
        ],
      },
      {
        id: 'detail',
        heading: 'A module’s details',
        blocks: [
          p('Choose a module to see its manifest (version, category, license, whether it installs itself), its folder, and the copies Odoo doesn’t load when two folders hold a module with the same name — the folder Odoo reads first wins.'),
          p('**Dependencies** shows the tree of what it depends on, with missing or broken modules marked, and **Used by** the modules that depend on it; choose one to open it. **Open manifest in the editor** opens `__manifest__.py` in your editor; **Copy folder path** copies the folder.'),
          tip('OdHive reads manifests as plain text and never runs them, so a manifest with code in it is safe to list.'),
        ],
      },
      {
        id: 'install',
        heading: 'Install, update and uninstall',
        blocks: [
          p('Under **In each database**, **Install** or **Update** restarts that Odoo server once with the module (the same as `odoo-bin -i` or `-u`). Press **Reload** when it is running again to see the new state.'),
          p('OdHive doesn’t uninstall modules: Odoo has no command for it, and removing a module deletes its data. When the module is installed and Odoo runs, **Uninstall in Odoo** opens Odoo’s Apps page, where you uninstall it.'),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive modules list shop'),
          command('odhive modules show shop sale'),
          command('odhive install shop#main my_module'),
          p('`list` shows your own modules; `--all` adds Odoo and Enterprise. It takes `-s` to search, `-c` for a category, `--state` (`installed`, `not-installed`, `needs-update`, `pending` or `problems`) and `-d` for one database. `show` prints the manifest, the state in each database and the dependency tree. To install, use the page; `odhive update shop sale` updates. `odhive install` restarts that Odoo server once with `-i`, like **Install** here; `odhive update` does the same with `-u`.'),
        ],
      },
    ],
  },
  {
    id: 'reload',
    group: 'How to',
    title: 'Reload when you save files',
    summary: 'Let OdHive restart or update Odoo by itself while you code.',
    keywords: ['smart reload', 'watch', 'auto', 'save', 'restart', 'live'],
    sections: [
      {
        id: 'choices',
        heading: 'The choices',
        blocks: [
          p('Open the Odoo server’s **More** → **Settings**. Under **When you save a file**:'),
          list(
            '**Reload Odoo for me** — Python changes restart Odoo, changed views and data update their module. CSS and JavaScript changes need no restart: refresh the Odoo page yourself (OdHive can’t reach into Odoo’s browser tab).',
            '**Only restart** — code and data changes restart Odoo without updating modules.',
            '**Do nothing** — saved files are not watched.',
          ),
          p('Only your module folders are watched, not Odoo’s own code.'),
        ],
      },
      {
        id: 'new-module',
        heading: 'A new module',
        blocks: [
          p('When a new module folder appears in your module folders, OdHive asks whether to install it. **Install** restarts Odoo once with that module installed into its database; **Not now** leaves it for later (Odoo’s Apps menu, after **Update Apps List**).'),
        ],
      },
      {
        id: 'packages',
        heading: 'Missing Python packages',
        blocks: [
          p('In the same Settings, **When a Python package is missing** says what happens when a module needs a package the project doesn’t have: **Install it for me**, **Ask me first** or **Only tell me**.'),
        ],
      },
    ],
  },
  {
    id: 'tests',
    group: 'How to',
    title: 'Running tests',
    summary: 'Run your modules’ Odoo tests on a throwaway database and re-run only what failed.',
    keywords: ['test', 'tests', 'unittest', 'test-tags', 'failed', 'changed', 'feature', 'junit', 'ci', 'tour', 'chrome', 'watch'],
    sections: [
      {
        id: 'run',
        heading: 'Run tests',
        blocks: [
          p('Open a project and press **Tests** next to Databases and Modules. OdHive runs Odoo’s own tests (`--test-enable`) of your modules on a throwaway database — never on your own databases.'),
          steps(
            'Under **What to test**, choose **One module**, **Several modules**, **Tag spec** or **Changed on this feature**.',
            'Press **Run tests**. The progress shows the step, the module being loaded and how many tests started, failed or raised an error so far. **Cancel** stops the run.',
            'When it ends, the run opens under **Results**.',
          ),
          p('A tag spec is Odoo’s `--test-tags`, for example `/my_module:TestSale.test_confirm` for one test or `/my_module,-at_install` to leave some out. It reaches Odoo’s own modules too.'),
          p('**Changed on this feature** tests the modules whose files changed on the feature checked out since it left its base branch — commits, uncommitted and new files alike. It needs a feature checked out through OdHive.'),
          tip('Ctrl+K finds **Tests of shop** and **Re-run failed tests of shop**.'),
        ],
      },
      {
        id: 'database',
        heading: 'The test database',
        blocks: [
          p('The first run builds a template database with the dependencies of the tested modules installed, with demo data. Each run copies it, installs your modules with their tests on the copy and drops the copy at the end. Later runs skip the slow part, so a run takes about as long as your own tests.'),
          p('Check **Fresh base** to build the template again — after a dependency’s code changed. Test databases never show up in the database list.'),
        ],
      },
      {
        id: 'results',
        heading: 'Read the results',
        blocks: [
          image('tests', 'The Tests page: a run history with one failed and two passed runs, and the failed run open as a tree, with the failing test’s assertion, a link to its line and its traceback.'),
          list(
            'Tests are grouped by module and class; a group with a failure or an error is open. **Only failures and errors** hides the rest.',
            'Each failure shows its message and traceback. **Open in editor** opens the line in your test that failed; each `file:line` in the traceback opens too.',
            'Skipped tests show why. When Odoo’s own count differs from the tests listed, its summary is shown as well.',
            '**Odoo output** opens the whole log of the run.',
            'The run history keeps the last 20 runs with their time and counts.',
          ),
        ],
      },
      {
        id: 'rerun',
        heading: 'Re-run what failed',
        blocks: [
          p('**Re-run failed** runs only the tests that failed, raised an error or didn’t finish in that run — handy while you fix them one by one.'),
        ],
      },
      {
        id: 'watch',
        heading: 'Watch mode',
        blocks: [
          p('Turn on **Watch mode** on the Tests page, and after each [Smart Reload](/help/reload) of a module OdHive runs that module’s tests on a test database of its own, kept between runs so it only needs an update. Never on the database your Odoo server uses. It is off by default.'),
        ],
      },
      {
        id: 'browser',
        heading: 'Browser (tour) tests',
        blocks: [
          p('Tours and other browser tests need Chrome or Chromium on this machine. Without it, Odoo skips them and the run says so. A project that [runs Odoo in a container](/help/odoo-container) always skips them: the image has no Chrome.'),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal and CI',
        blocks: [
          command('odhive test shop --module my_module'),
          command('odhive test shop --tags /my_module:TestSale'),
          command('odhive test shop --failed'),
          command('odhive test shop --changed'),
          command('odhive test shop --module my_module --junit report.xml'),
          command('odhive test-watch shop on'),
          p('`--module` can be given more than once. `--json` prints a report for other tools, `--junit` writes JUnit XML that CI can read; `--fresh-base` and `--timeout` (seconds) work as on the page. The exit code is 0 when every test passed, 1 when tests failed and 2 when the run couldn’t run.'),
        ],
      },
    ],
  },
  {
    id: 'features',
    group: 'How to',
    title: 'Working on features',
    summary: 'Give each feature its own git branch and its own database, and switch between them without losing work.',
    keywords: ['feature', 'features', 'branch', 'git', 'switch', 'stash', 'checkout', 'merge', 'finish', 'uncommitted'],
    sections: [
      {
        id: 'what',
        heading: 'What a feature is',
        blocks: [
          p('A feature is a git branch of the project’s addons repository together with a database of its own. Switching to a feature switches the branch and the database together, and updates only the modules whose files changed, so each feature keeps its own data and nothing from one leaks into another.'),
          image('features', 'The Features page: the current feature invoice-qr with one uncommitted file, and two more features, one with stashed work and one already merged, each with Switch and Finish.'),
          p('Your addons must be in a git repository. OdHive runs the `git` program on this computer for you; it never commits, never pushes or fetches, and never throws away changes.'),
          p('Open a project and press **Features** to see them. The project page shows the feature and branch you are on; with features made, a list beside it switches between them.'),
        ],
      },
      {
        id: 'new',
        heading: 'Start a feature',
        blocks: [
          steps(
            'On the Features page, press **New feature**.',
            'Type a **Name** such as `invoice-qr`: lower-case letters, digits, `-` and `_`.',
            '**Starts from** is the branch it begins at and will be merged into, such as `19.0` or `main`. **Branch** is `feature/invoice-qr` unless you type another.',
            'With several instances or addons repositories, pick the one under **Runs on** and the **Repositories that get the branch**.',
            'Under **Its database**, choose **Copy shop** (the instance’s database), or **Empty** to create it later from the Databases page under the name shown. The database is named after the instance’s, here `shop_invoice-qr`.',
            'Check **Switch to it once it is made** if you want to start on it now, then press **Make feature**.',
          ),
          p('A copy is always neutralized, and never less safe than the database it copies: a copy of a [client’s database](/help/client-database) keeps at least its level. A running instance on that database is stopped while it is copied when you check **Stop the instances on shop while it is copied**; without it the copy is refused.'),
        ],
      },
      {
        id: 'switch',
        heading: 'Switch features',
        blocks: [
          p('Press **Switch** next to a feature, pick it in the project page’s list, or press **Back to the base branch**. The dialog shows the branch and database you will be on and the modules that will be updated, before anything happens.'),
          steps(
            'Every running instance of the project stops.',
            'The database you leave stays as it is. Check **Take a snapshot of shop_invoice-qr first** to keep a copy you can restore from the Databases page.',
            'The branches switch, in every repository of the feature together.',
            'The instances start again, the feature’s instance on the feature’s database, with `-u` for the modules whose files differ between the two branches.',
          ),
          p('If a step fails, OdHive puts the previous branch and database back and starts what was running before. Nothing you made is lost.'),
          tip('Ctrl+K finds **Features of shop**, **Switch shop to feature invoice-qr** and **Switch shop back to the base branch**.'),
        ],
      },
      {
        id: 'uncommitted',
        heading: 'Uncommitted changes',
        blocks: [
          p('When a repository has changes you haven’t committed, the switch dialog lists the files and asks what to do with them:'),
          list(
            '**Stash it** puts the work aside with git stash, new files included, and applies it again when you come back to that branch. The stash is dropped only once it applied.',
            '**Commit first**: commit in your editor or terminal, with your own hooks and signing, then press **Check again**.',
            '**Cancel** leaves everything as it is.',
          ),
          p('Each branch keeps its own stashed work, so work left on one feature never shows up on another. The Features page marks a feature that has **stashed work**.'),
        ],
      },
      {
        id: 'list',
        heading: 'The feature list',
        blocks: [
          p('Each feature shows its **Branch**, **Database**, when it was **Last used**, its **Repositories** and whether the branch is **Merged** into the branch it started from, **Not merged** or already gone. The feature you are on is marked **current**.'),
        ],
      },
      {
        id: 'tests',
        heading: 'Test what changed',
        blocks: [
          p('On the [Tests](/help/tests) page, **Changed on this feature** tests the modules whose files changed since the feature left its base branch: commits, uncommitted and new files alike.'),
        ],
      },
      {
        id: 'finish',
        heading: 'Finish a feature',
        blocks: [
          p('Once its branch is merged, press **Finish**. OdHive deletes the branch only where it is merged into the branch the feature started from, and removes the feature from `odhive.toml`. It refuses a branch that isn’t merged, the feature you are on, and a feature whose stashed work is still waiting: switch to it to get that work back first.'),
          p('The database is kept unless you check **Also delete its database shop_invoice-qr** and type its name.'),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive feature list shop'),
          command('odhive feature new shop invoice-qr --base 19.0 --switch'),
          command('odhive feature switch shop invoice-qr --stash'),
          command('odhive feature switch shop --base'),
          command('odhive feature finish shop invoice-qr'),
          command('odhive test shop --changed'),
          p('`new` takes `--branch`, `--instance`, `--repo` (once per repository), `--empty` or `--safety`, and `--stop-instances`. Without `--stash`, `switch` refuses uncommitted work before anything stops; `--snapshot` keeps a copy of the database you leave. `finish --drop-database` asks for the database’s name (`--yes` skips that).'),
        ],
      },
    ],
  },
  {
    id: 'presets',
    group: 'How to',
    title: 'Sharing a project setup',
    summary: 'Export a project’s setup as one preset file a teammate can start the same project from, with no passwords and no folders of your computer in it.',
    keywords: ['preset', 'presets', 'share', 'export', 'import', 'teammate', 'team', 'setup', 'odhive-preset.toml', 'template'],
    sections: [
      {
        id: 'what',
        heading: 'What a preset holds',
        blocks: [
          p('A preset is one small text file, `odhive-preset.toml`. A teammate who imports it gets a project like yours:'),
          list(
            'the Odoo version (19 or 20) and edition, Community or Enterprise — never the Enterprise source itself',
            'your addons repositories, as their git address (`https` or `ssh`) and branch',
            'the Python version, and whether Odoo runs on the computer or in a container',
            'where PostgreSQL runs: on the computer, or in a container of a given version',
            'the Odoo settings of `odoo.conf`, and Smart Reload and the mail catcher',
          ),
          p('What never goes in: passwords, tokens and `admin_passwd`, user names and passwords in git addresses, folders of your computer, PostgreSQL’s address and login, where Odoo listens (`http_interface`) or sends its logs and reports (`log_db`, `publisher_warranty_url`), environment variables, and anything from a database.'),
        ],
      },
      {
        id: 'export',
        heading: 'Export a preset',
        blocks: [
          steps(
            'Open the project. Under **Share this setup**, press **Export preset**.',
            'Press **Save odhive-preset.toml**, or open **Show the file** to read it first.',
            'Send the file to your teammate, or commit it to an addons repository (below).',
          ),
          p('**Left out** lists what didn’t go in and why: an addons folder that isn’t a git repository with an address to clone from, or a setting that holds a password or a folder. Settings are named there, never their values.'),
        ],
      },
      {
        id: 'import',
        heading: 'Start a project from a preset',
        blocks: [
          image('preset-review', 'The review of a preset before import: Odoo 19.0 Community, and the six steps the import will do, from creating the project and cloning its addons repository to the Odoo settings, with Import and Back buttons.'),
          steps(
            'On the New project page, press **New project from preset…** (also in Ctrl+K).',
            '**Choose the file**, or paste it under **Or paste it**. Type a **Project name**, or leave it empty to use the name the preset suggests.',
            'Press **Review**. OdHive lists everything the import will do on this computer, in order: the project it creates, each repository it clones, the containers, the Python environment and packages, the settings it writes. Nothing has run yet.',
            'If the review shows **Fix these first** — no Odoo source of that version registered, a project with that name already there — fix it and review again.',
            'Press **Import**. Clear **Set up Python and install Odoo’s packages at the end** to do that later from the project page.',
          ),
          p('**Cancel import** stops it while it runs: repositories cloned so far are removed and no project is made. If setting up Python fails or is cancelled after the project was made, the project stays; set it up again from its page. Once it is done, press **Open project**.'),
          tip('An Enterprise preset needs your own Enterprise source: register it first. A preset never carries it.'),
        ],
      },
      {
        id: 'safety',
        heading: 'A preset from someone else',
        blocks: [
          p('Treat a preset like any file someone sends you. OdHive checks every line of it and refuses the whole file when one is wrong, naming the line:'),
          list(
            'git addresses must be `https://` or `ssh://` (or `user@host:path`); `file://`, folders of the computer, this computer’s own address (`localhost`, `127.0.0.1` in any spelling) and addresses with a password in them are refused',
            'branch and folder names that could be read as an option or leave the project folder are refused',
            'a setting must be one Odoo 19 or 20 knows, and never a password, a folder, or one that opens Odoo to other computers or sends its data elsewhere',
            'a file bigger than 64 KiB, an unknown key, or a newer preset format is refused',
          ),
          p('A preset can’t run anything: it has no scripts and no hooks, and git runs no hooks while cloning. Nothing is cloned, installed or created until you press **Import**, and what is imported is exactly what you reviewed.'),
        ],
      },
      {
        id: 'repository',
        heading: 'A preset in an addons repository',
        blocks: [
          p('Commit the file as `.odhive/preset.toml` in an addons repository. Anyone whose project uses that repository sees, under **Share this setup** on the project page, that the repository shares a setup, and can press **New project from this preset…**. It opens the same review: nothing runs until **Import**.'),
          p('OdHive reads only that one file. A link in its place is not followed, and nothing else in `.odhive/` is read or run.'),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive preset export shop -o odhive-preset.toml'),
          command('odhive project create --preset odhive-preset.toml'),
          command('odhive project create --preset odhive-preset.toml shop2 --no-setup'),
          p('`export` never replaces a file that exists, and `-o -` prints the preset. `create --preset` prints the review, stops when something must be fixed first, and asks before it imports; `--yes` skips the question, `--no-setup` leaves Python for later. A preset in a repository is a file like any other: `odhive project create --preset ~/src/team-addons/.odhive/preset.toml`.'),
        ],
      },
    ],
  },
  {
    id: 'ai-tools',
    group: 'How to',
    title: 'Use OdHive from AI tools',
    summary: 'Let Claude Code, Cursor, VS Code or another MCP client use OdHive, within the permissions you choose.',
    keywords: [
      'ai',
      'mcp',
      'claude',
      'claude code',
      'cursor',
      'vscode',
      'copilot',
      'windsurf',
      'codex',
      'gemini',
      'agent',
      'assistant',
      'connect an ai tool',
      'ai activity',
      'disconnect',
      'permission',
      'level',
      'json',
    ],
    sections: [
      {
        id: 'how',
        heading: 'How it works',
        blocks: [
          p('Your AI tool starts `odhive mcp` itself and talks to it over its input and output. `odhive mcp` uses the OdHive that is running, with your own sign-in; it never starts OdHive and opens no network port.'),
          p('By default an AI tool can only read: status, logs, tests, modules and mail. Raise the level in `[mcp]` of OdHive’s `config.toml` to let it start and stop servers or change databases; from `change` up it asks you first, and deleting always asks. Every call shows on the [AI activity](/ai-activity) page, where **Disconnect all** turns AI access off at once.'),
          tip('OdHive never changes another tool’s settings. It shows the command to run or the snippet to paste, and you do it.'),
        ],
      },
      {
        id: 'steps',
        heading: 'Connect it',
        blocks: [
          steps(
            'Start OdHive.',
            'Open [AI activity](/ai-activity). Under **Connect an AI tool**, choose your tool.',
            'Press **Copy** next to the command and run it in a terminal, or copy the snippet into the file named above it. If that file already lists other servers, add only the `odhive` entry.',
            'Restart the AI tool, or reload its MCP servers. It lists `odhive` once it is connected.',
          ),
          p('The same steps in a terminal:'),
          command('odhive mcp install --client claude-code'),
        ],
      },
      {
        id: 'clients',
        heading: 'Each tool',
        blocks: [
          list(
            '**Claude Code**: run `claude mcp add --scope user odhive -- odhive mcp`, or put the snippet in `.mcp.json` at a project’s root. `/mcp` lists it.',
            '**Cursor**: paste the snippet in `~/.cursor/mcp.json`, or `.cursor/mcp.json` for one project.',
            '**VS Code** (Copilot agent mode): run the `code --add-mcp` command, or put the snippet in `.vscode/mcp.json`.',
            '**Windsurf**: paste the snippet in `~/.codeium/windsurf/mcp_config.json`, then refresh the MCP servers.',
            '**Codex CLI**: run `codex mcp add odhive -- odhive mcp`, or add the snippet to `~/.codex/config.toml`.',
            '**Gemini CLI**: run `gemini mcp add --scope user odhive odhive mcp`, or add the snippet to `~/.gemini/settings.json`.',
            '**Another MCP client**: add a stdio server named `odhive` that runs `odhive mcp`, with no URL and no environment.',
          ),
          p('If `odhive` isn’t on the AI tool’s `PATH`, the command and snippet OdHive shows use its full path instead.'),
          command('odhive mcp install --client cursor'),
        ],
      },
      {
        id: 'tools',
        heading: 'What an AI tool can do',
        blocks: [
          p('Each tool does one thing you could do in OdHive yourself, on a project, server, database or module by its name. An AI tool sees only the tools your level allows.'),
          list(
            '**read** (the default): `list_projects`, `project_status`, `read_logs`, `test_results`, `job_status`, `list_databases`, `list_modules`, `module_info`, `list_mail`, `read_mail`, `env_check`.',
            '**run** adds: `start_instance`, `stop_instance`, `restart_instance`, `update_modules`, `install_modules`, `run_tests`, `snapshot`.',
            '**change** adds: `restore_snapshot`, `duplicate_database`, `make_safe`, `switch_feature`.',
            '**delete** adds: `delete_database`, `delete_snapshot`.',
          ),
          p('It can also read a project’s `odoo.conf` (passwords masked), a module’s manifest and a server’s recent tracebacks, and it offers a **Fix the last traceback** prompt (`fix_last_traceback`) that hands the AI tool the last traceback to work on.'),
          tip('Tools that start work, like `run_tests` or an update, give back a job. The AI tool follows it with `job_status`, the same job you see in OdHive.'),
        ],
      },
      {
        id: 'level',
        heading: 'Choose what it may do',
        blocks: [
          p('Set the level in `[mcp]` of OdHive’s `config.toml` (`~/.config/odhive/`). The [AI activity](/ai-activity) page shows the level in use. A change applies to the next call; there is no need to restart anything.'),
          command("[mcp]\nlevel = \"run\"\nconfirm_from = \"change\""),
          list(
            '`level`: `read`, `run`, `change` or `delete`. Each one allows the tools of the levels before it too.',
            '`confirm_from`: from this level up, the AI tool asks you before it acts. The default is `change`. Set `run` to be asked before every start, stop or test run too.',
            'Deleting a database or a restore point always asks, whatever you set.',
          ),
          tip('Start with `run`: the AI tool can start servers, update modules and run tests, but can’t restore, copy, switch or delete anything without you.'),
        ],
      },
      {
        id: 'confirm',
        heading: 'When it asks you',
        blocks: [
          p('If your AI tool can ask questions itself, the question shows in the AI tool. Otherwise OdHive shows it: a window on top of any OdHive page and, in the desktop app, a notification.'),
          list(
            'The question names the AI tool, what it wants to do and the values it gave. The values come from the AI tool: check them before you allow it.',
            '**Allow** runs it once. **Deny**, Escape, or no answer within 2 minutes refuses it, and nothing is done.',
            'The AI tool can’t answer for you: the typed confirmation that deleting a database needs is filled in only after you press **Allow**.',
          ),
        ],
      },
      {
        id: 'safety',
        heading: 'What keeps it safe',
        blocks: [
          list(
            'No network port: an AI tool reaches OdHive only through `odhive mcp`, which it starts itself and which uses your own sign-in. The token is never given to the AI tool.',
            'No commands, SQL, Python or file paths: every tool is one action OdHive already has, and its values are checked like everywhere else in OdHive.',
            'Logs, mail, module files and tracebacks are given back marked as data, so text an outsider wrote there isn’t taken as instructions. Characters you couldn’t see in OdHive (invisible Unicode tags, zero-width and direction marks) are given as visible escapes, so the AI tool reads nothing you can’t. Mail is given as text only, never HTML or attachments.',
            'Passwords and tokens are masked in every answer and on the AI activity page.',
            'When a database still looks live (mail servers, payments or a production address left on), an AI tool can’t start Odoo on it anyway, not even by installing or updating a module or by restoring a snapshot. Only you can.',
            'The development password a client-safe copy sets is shown to you in OdHive only; an AI tool gets it masked.',
          ),
        ],
      },
      {
        id: 'activity',
        heading: 'See what it did, or stop it',
        blocks: [
          p('[AI activity](/ai-activity) lists every call AI tools made since OdHive started: the AI tool’s name, the tool, its values (secrets masked), whether you were asked, and how it ended.'),
          image('ai-activity', 'The AI activity page: six calls from claude-code, newest first; start_instance was not allowed at level read, the others are done.'),
          p('**Disconnect all** turns AI access off at once: every call is refused, and every question still waiting is denied. **Turn AI access back on** keeps the level you had.'),
        ],
      },
      {
        id: 'terminal',
        heading: 'For AI tools that only run commands',
        blocks: [
          p('Commands that print data take `--json` and print the same fields OdHive’s API gives, so a script or AI tool can read them. OdHive’s `docs/llms.txt` lists them for AI tools. With or without `--json`, characters a terminal could act on or you couldn’t see (escape codes, invisible Unicode tags, zero-width and direction marks) are printed as visible escapes such as `\\u{200B}`, so a log line or mail can’t rewrite your screen or hide text from you.'),
          command('odhive status --json'),
          command('odhive test shop -m my_module --json'),
        ],
      },
    ],
  },
  {
    id: 'databases',
    group: 'How to',
    title: 'Databases, backups and restore points',
    summary: 'Make, copy, back up and restore databases; go back in seconds.',
    keywords: ['database', 'db', 'backup', 'restore', 'snapshot', 'copy', 'duplicate', 'delete', 'zip', 'dump'],
    sections: [
      {
        id: 'page',
        heading: 'The Databases page',
        blocks: [
          p('Open it from the project page, or from **More** → **Databases**. It lists the databases this project can use, with:'),
          list(
            '**New database…** — an empty Odoo database.',
            '**Restore a backup…** — bring in an Odoo backup, for example from another computer.',
            '**Make a copy** — try something risky on a copy first.',
            '**Delete** — removes the database and its attachments (filestore).',
          ),
        ],
      },
      {
        id: 'backups',
        heading: 'Backups',
        blocks: [
          p('**Back up now** saves an Odoo backup (.zip, with attachments) right away, with no questions. Download it from the row when it’s done, or later from **Backups** further down the page.'),
          p('With Advanced on, **Back up…** also offers **Database only (.dump)**.'),
          p('Backups pile up. **Keep** under **Backups** sets how many of each database stay: with “the newest 5”, each new backup deletes the older ones past five. Files you put in the folder yourself are never deleted. It is off (every backup kept) until you choose.'),
          tip('While a backup, copy or restore runs, the Odoo servers on that database can’t be started.'),
        ],
      },
      {
        id: 'restore-points',
        heading: 'Restore points',
        blocks: [
          p('**Save restore point** keeps the database as it is now, with its attachments. **Go back to it** under **Restore points** returns to that moment in seconds — handy before you test a migration or a big import.'),
          tip('Going back replaces the database, so stop the Odoo servers that use it first.'),
        ],
      },
      {
        id: 'copies',
        heading: 'Copies and restored backups',
        blocks: [
          p('A restored backup has its links to the outside cut by default: outgoing mail servers and scheduled actions are switched off, so a copy of a live database can’t send mail to real customers.'),
          p('Both dialogs have **Make it client-safe**: Neutralize (the restore default), + dev logins (one development password for every active user, shown once) or + anonymize (partner emails, phones, street lines and bank account numbers replaced). **Make a copy** keeps the links of the database it copies unless you pick a level; a restore offers to keep them only with Advanced on, which also lists each step.'),
          p('A database made client-safe has a **Client-safe** badge on the Databases page; click it for the report of each step, or to make it safe again at another level (a restore point is saved first).'),
          tip('Bringing in a client’s production database? See [Working with a client’s database](/help/client-database).'),
        ],
      },
    ],
  },
  {
    id: 'client-database',
    group: 'How to',
    title: 'Working with a client’s database',
    summary: 'Restore a copy of a live database so it can’t email customers, charge cards or reach the client’s systems.',
    keywords: ['client', 'production', 'neutralize', 'client-safe', 'safety', 'anonymize', 'dev password', 'make safe', 'gdpr', 'personal data'],
    sections: [
      {
        id: 'why',
        heading: 'Why it matters',
        blocks: [
          p('A backup of a client’s live database still holds everything that talks to the outside: outgoing mail servers, payment providers, scheduled actions, webhooks, the subscription code and the real website address. Started as it is, Odoo on your computer can email real customers, charge real cards or update the client’s other systems.'),
          p('OdHive cuts those links when the database comes in, and tells you exactly what it changed.'),
        ],
      },
      {
        id: 'levels',
        heading: 'Choose how safe',
        blocks: [
          p('**Restore a backup…** and **Make a copy** on the [Databases page](/help/databases) both have **Make it client-safe**. Each level does everything the one above it does:'),
          image('client-safe-restore', 'The Restore a backup dialog: a database name, and Make it client-safe with Neutralize + dev logins chosen between Neutralize and Neutralize + dev logins + anonymize.'),
          list(
            '**Neutralize** — Odoo’s own neutralize (mail servers, scheduled actions, payment providers, delivery carriers and other connectors switched off), then OdHive clears the subscription code, gives the database a new UUID, switches off the remaining mail servers and webhook rules, and points `web.base.url` at this computer. The restore default.',
            '**Neutralize + dev logins** — also gives every active user one development password, turns two-factor off and removes API keys, so you can log in as anyone to reproduce a problem.',
            '**Neutralize + dev logins + anonymize** — also replaces partner emails with `partner-<id>@example.invalid`, clears phones and street lines and replaces bank account numbers. Names are kept, so the data still makes sense.',
          ),
          tip('Pick the highest level you can work with. With Advanced on, the dialog lists every step of the chosen level.'),
          p('All of OdHive’s steps run in one go: if one fails, none of them is kept and the new database is removed, so you never get a half-safe database marked as safe.'),
        ],
      },
      {
        id: 'password',
        heading: 'The development password',
        blocks: [
          p('With dev logins, the finished job shows a **Development password** under it. Every active user now logs in with their own login and that password. Use **Show** or **Copy** and note it: OdHive keeps no copy, and it isn’t shown again once the job is gone.'),
          p('Lost it? Make the database safe again at a dev logins level (below): that sets a new one.'),
        ],
      },
      {
        id: 'report',
        heading: 'What changed: the report',
        blocks: [
          p('When the job is done it lists each step and how many rows it changed. A step for a module the database doesn’t have is skipped, and the report says why.'),
          p('The report is kept inside the database itself. On the Databases page, a database made client-safe has a **Client-safe** badge; click it to read the report again. A database only Odoo neutralized shows **Neutralized**.'),
        ],
      },
      {
        id: 'start-check',
        heading: 'The check before Odoo starts',
        blocks: [
          p('Before an Odoo server starts on a database that hasn’t been neutralized, OdHive looks for what still reaches the outside: mail servers that aren’t on this computer, live payment providers and a `web.base.url` that isn’t local. If it finds any, it lists them and asks first:'),
          list(
            '**Make safe now** — saves a restore point, makes the database safe, then starts the server.',
            '**Start anyway** — starts it as it is. Only for a database you know is not a client’s.',
            '**Cancel** — starts nothing. Nothing in the database has changed.',
          ),
          p('From the terminal, `odhive start` and `odhive restart` stop with the same list; `--anyway` starts regardless.'),
          p('Installing or updating modules on a stopped server checks the same way; start it first to go on. A server stopped for a snapshot restore starts again only if the restored database passes the check; the job says when it didn’t.'),
        ],
      },
      {
        id: 'make-safe',
        heading: 'Make an existing database safe',
        blocks: [
          p('For a database OdHive already has, click its **Client-safe** badge, or use **Make safe…** on its row with Advanced on, choose a level and press **Make safe**. OdHive saves a restore point first: go back to it under **Restore points** to undo.'),
          tip('Making a database safe also switches its scheduled actions off again. Its Odoo servers must be stopped; tick **Stop Odoo servers using it** to have OdHive stop and restart them.'),
        ],
      },
      {
        id: 'not-touched',
        heading: 'What OdHive doesn’t change',
        blocks: [
          list(
            'Message bodies, notes and attachments: they may still hold personal data.',
            'Names, user logins and VAT numbers, and the passwords of inactive users.',
            'Custom or community modules that talk to other systems and ship no neutralize step of their own, such as job queues or connectors. Check their settings before you start.',
          ),
          p('Mail a client-safe database tries to send goes nowhere: Odoo’s neutralize leaves a placeholder mail server that can’t deliver.'),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive db restore shop client.zip --name shop_client --safety dev-logins'),
          command('odhive db duplicate shop shop_client shop_test --safety anonymize'),
          command('odhive db make-safe shop shop_client --safety anonymize'),
          p('`--safety` takes `neutralize`, `dev-logins` or `anonymize`. The report and any development password are printed when the job ends. `make-safe` takes `--stop-instances`.'),
        ],
      },
    ],
  },
  {
    id: 'mail',
    group: 'How to',
    title: 'Mail',
    summary: 'Catch the mail Odoo sends and read it in OdHive, so nothing reaches real people.',
    keywords: ['mail', 'email', 'smtp', 'catcher', 'inbox', 'outgoing', 'password reset', 'notification'],
    sections: [
      {
        id: 'catch',
        heading: 'Catch the mail',
        blocks: [
          p('With the mail catcher on, every mail the project’s Odoo sends lands in OdHive instead of going out: password resets, invitations, quotations, notifications. Nothing ever leaves this computer.'),
          p('New projects have it on (the wizard’s **Change these defaults** can turn it off). For a project, open **Mail** on its project page, or type “mail” in the [command palette](/help/shortcuts), and use **Catch this project\'s mail**.'),
          tip('Odoo reads where to send mail when it starts: restart running Odoo servers after you switch the catcher on or off.'),
          p('While it’s on, OdHive writes the mail settings into `odoo.conf` itself. [Odoo settings](/help/settings) marks them “set by OdHive while the mail catcher is on”; your own values come back when you switch it off.'),
        ],
      },
      {
        id: 'inbox',
        heading: 'The inbox',
        blocks: [
          image('mail-inbox', 'The Mail page of project shop: the mail catcher on and listening on 127.0.0.1, three caught mails in a list, and a password reset mail open as text beside it.'),
          list(
            'Newest mail first; search by subject, sender or recipient.',
            'A message opens as text. **HTML** shows it as designed, with scripts, forms and outside images blocked.',
            'Attachments and **Download .eml** save files; nothing is opened for you.',
            '**Delete** removes one message, **Delete all…** every message of the project.',
          ),
          p('New mail puts a count next to **Mail** on the project page and in the side bar. Turn on **Desktop notification on new mail** to hear about it while OdHive is in the background.'),
        ],
      },
      {
        id: 'outgoing-servers',
        heading: 'When mail still goes out',
        blocks: [
          p('Odoo prefers the outgoing mail servers saved in its database over `odoo.conf`. When OdHive finds one switched on, it warns “mail goes past the mail catcher”. Switch them off in Odoo under Settings → Technical → Outgoing Mail Servers.'),
          tip('Restored backups have these servers switched off already — see [Copies and restored backups](/help/databases#copies).'),
        ],
      },
      {
        id: 'container',
        heading: 'Odoo in a container',
        blocks: [
          p('Odoo in a container sends its mail to `host.containers.internal`. With rootful Docker or rootful Podman, the catcher then also listens on the engine’s bridge address (for Docker’s default bridge `172.17.0.1`), on the same port, and answers only the container networks there. It never listens on your network address or on every address.'),
          p('With a rootless engine (rootless Podman, the default), `host.containers.internal` is your network address, so the catcher is never put there. It listens on a socket file in the project’s data folder instead (`data/odhive-mail.sock`, which only you can open and only the project’s own containers have mounted), and a small relay in each instance container passes Odoo’s mail from the container’s own `127.0.0.1:8025` to it. The container’s `odoo.conf` says `smtp_server = 127.0.0.1` and `smtp_port = 8025` then; `odhive start` names the socket. Database tools that run Odoo in the project’s tool container (create, duplicate, restore) have no relay: mail sent there fails, and nothing leaves this computer.'),
        ],
      },
      {
        id: 'limits',
        heading: 'How much is kept',
        blocks: [
          p('Each project keeps its newest 500 messages, 200 MB at most, and refuses a message over 10 MB; the oldest go first. To change this, edit `[mail]` in the project’s `odhive.toml`: `keep`, `max_total_mb`, `max_message_mb`, `max_age_days` (drop mail older than that many days) and `port` (the catcher listens on 2525 or the next free port).'),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive mail list shop'),
          command('odhive mail show shop'),
          command('odhive mail clear shop'),
          p('`list` takes `-s` to search, `show` takes a message id from the list (the newest without one) and `--html`, `--headers` or `--raw`.'),
        ],
      },
    ],
  },
  {
    id: 'postgres-container',
    group: 'How to',
    title: 'PostgreSQL in a container',
    summary: 'Let OdHive run PostgreSQL in Docker or Podman, so you don’t need it installed here.',
    keywords: ['docker', 'podman', 'container', 'postgres', 'postgresql', 'database server', 'rootless', 'socket', 'pg'],
    sections: [
      {
        id: 'turn-on',
        heading: 'Turn it on',
        blocks: [
          p('OdHive can run PostgreSQL for your projects in Docker or Podman. Odoo itself runs on this machine, unless a project [runs Odoo in a container](/help/odoo-container) too. The feature is off until you turn it on: until then OdHive doesn’t touch Docker or Podman at all.'),
          image('containers', 'This machine with containers on: Podman 5.3.1 rootless, a running PostgreSQL 17 container used by two projects, a stopped PostgreSQL 16 one, and below it a project running Odoo 20 in a container.'),
          steps(
            'Install Podman and start its socket for your user — the **Docker / Podman** check on [This machine](/environment) shows the commands.',
            'On [This machine](/environment), under **PostgreSQL in a container**, press **Turn on**.',
            'Press **Check again**: the **Docker / Podman** check shows the engine, its version and whether it runs rootless.',
          ),
          command('systemctl --user enable --now podman.socket'),
          tip('Rootless Podman is preferred. Whoever can use Docker’s socket can do anything root can, so OdHive never asks you to join the `docker` group; a rootful engine works, with a warning.'),
          p('OdHive looks for rootless Podman first, then Docker. To pick one or point at another socket, set `engine` (`auto`, `podman` or `docker`) or `socket` under `[containers]` in OdHive’s `config.toml` (`~/.config/odhive/`). Only sockets on this computer are used, never a network address.'),
        ],
      },
      {
        id: 'create',
        heading: 'Create a container',
        blocks: [
          p('Under **PostgreSQL in a container**, type a name under **New container**, choose a **Version** and press **Create**. The first time, OdHive downloads the official PostgreSQL image, which can take a few minutes.'),
          list(
            'Only the official `postgres` images OdHive lists can be used, each pinned to an exact build and updated with OdHive.',
            'PostgreSQL’s port is published on `127.0.0.1` only, so nothing outside this computer can reach it.',
            'The data lives in a volume of its own, so removing the container can keep it.',
            'The password is made up by OdHive and kept in a file only you can read (`~/.local/share/odhive/containers/<name>/password`). It is masked like every other secret.',
          ),
          p('Each container shows its state, PostgreSQL version, port, size and the projects using it, with **Start**, **Stop** and **Remove…**.'),
        ],
      },
      {
        id: 'project',
        heading: 'Use it for a project',
        blocks: [
          p('While the feature is on, the last step of **New project** asks **Where should PostgreSQL run?**: **On this machine**, or one of your OdHive containers.'),
          p('For a project you already have, add `container = "pg17"` (the container’s name) under `[postgres]` in its `odhive.toml`.'),
          p('OdHive writes the connection — `db_host`, `db_port`, `db_user` and `db_password` — into `odoo.conf` itself, so the project must not set them. Starting Odoo, or a database action like a backup, starts a stopped container and waits until PostgreSQL is ready.'),
          tip('Databases work as usual: create, copy, back up, restore and restore points. OdHive uses this machine’s PostgreSQL tools when they are as new as the server, otherwise the ones in the container. Odoo’s zip backup needs `pg_dump` on this machine; without it, choose the dump format. The PostgreSQL log on the Logs page shows the container’s log.'),
        ],
      },
      {
        id: 'remove',
        heading: 'Stop and remove',
        blocks: [
          p('**Stop** and **Remove…** wait until the Odoo servers of the projects using the container are stopped.'),
          p('**Remove…** keeps the data by default (**Keep the data**): create a container with the same name and PostgreSQL version later and your databases are back. To delete the data too, clear **Keep the data** and type the container’s name. Every database in it is gone for good, so back up what you need first — the dialog links each project’s Databases page.'),
        ],
      },
      {
        id: 'safety',
        heading: 'What OdHive touches',
        blocks: [
          list(
            'Only containers and volumes it made, marked with OdHive’s labels. Others are never listed, started, stopped or removed, even with a matching name.',
            'A container of OdHive’s that publishes its port beyond `127.0.0.1` isn’t started.',
            'Commands in a container run with a list of arguments, never through a shell.',
          ),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive pg list'),
          command('odhive pg create pg17 --version 17'),
          command('odhive pg stop pg17'),
          command('odhive pg remove pg17'),
          p('`create` takes `--version` and `--port`; `start` and `stop` take the name. `remove` keeps the data; `--delete-data` deletes it after you type the name (`--yes` skips that). Turning the feature on or off stays on [This machine](/environment).'),
        ],
      },
    ],
  },
  {
    id: 'odoo-container',
    group: 'How to',
    title: 'Run Odoo in a container',
    summary: 'When this machine’s Python can’t run your Odoo, run it in a container with the right Python.',
    keywords: ['docker', 'podman', 'container', 'python', 'image', 'venv', 'rebuild', 'wkhtmltopdf', 'too old', 'odoo-container'],
    sections: [
      {
        id: 'when',
        heading: 'When to use it',
        blocks: [
          p('Odoo 19 and 20 need a recent Python and some system libraries. When this machine’s Python is too old or missing pieces, a project can run its Odoo in a container instead: OdHive builds an image with the right Python, Odoo’s system libraries and `wkhtmltopdf` (for PDF reports). Then only Docker or Podman is needed on this machine — no Python, no build headers, and with an OdHive [PostgreSQL container](/help/postgres-container) no PostgreSQL either.'),
          p('Everything else works as for a project on this machine: Smart Reload, logs, installing a missing Python package, tracebacks that open in your editor, databases and module updates.'),
          tip('It is off by default and chosen per project. The **Python** check on [This machine](/environment) suggests it when no Python here can run your Odoo and containers are on.'),
        ],
      },
      {
        id: 'turn-on',
        heading: 'Turn containers on',
        blocks: [
          p('Running Odoo in a container uses the same switch as PostgreSQL in a container. Until it is on, OdHive doesn’t touch Docker or Podman at all.'),
          steps(
            'Install Podman and start its socket for your user — the **Docker / Podman** check on [This machine](/environment) shows the commands.',
            'On [This machine](/environment), under **PostgreSQL in a container**, press **Turn on**.',
          ),
          command('systemctl --user enable --now podman.socket'),
          tip('Rootless Podman is preferred. Whoever can use Docker’s socket can do anything root can, so OdHive never asks you to join the `docker` group.'),
        ],
      },
      {
        id: 'new-project',
        heading: 'A new project',
        blocks: [
          p('In **New project**, under **Run Odoo**, choose **In a container**. The choice names the Python the container gets: 3.12 for Odoo 19, 3.13 for Odoo 20.'),
          p('The first setup builds the image, which takes a few minutes and needs the network. Odoo’s Python packages and your modules’ requirements are then installed in a container volume of the project; the project gets no `.venv` here. Projects on the same Odoo version share the image.'),
        ],
      },
      {
        id: 'switch',
        heading: 'Switch an existing project',
        blocks: [
          p('On the project page, under **Run Odoo**, press **Run in a container…** (or **Run on this machine…** to go back). Stop the project’s Odoo servers first.'),
          p('Going back to this machine removes the project’s Odoo containers and their Python packages; going into a container leaves the project’s `.venv` alone. With **Set it up now** checked, OdHive installs the packages for the new place straight away. Your databases, modules and settings stay.'),
        ],
      },
      {
        id: 'postgres',
        heading: 'Reaching PostgreSQL',
        blocks: [
          list(
            'With an OdHive PostgreSQL container, Odoo’s container joins its network: nothing more to set up.',
            'With PostgreSQL on this machine, Odoo reaches it through the engine’s gateway (`host.containers.internal`), so PostgreSQL must listen on more than `localhost`. Add the gateway’s address to `listen_addresses` in `postgresql.conf` (for Docker’s default bridge: `listen_addresses = \'localhost,172.17.0.1\'`), allow only the container network in `pg_hba.conf` with a `scram-sha-256` host line (for example `172.17.0.0/16`), then restart PostgreSQL. Don’t use `listen_addresses = \'*\'` with a wide `pg_hba.conf` rule: other machines on your network could then log in. OdHive checks this before starting and never changes PostgreSQL’s settings.',

          ),
        ],
      },
      {
        id: 'differences',
        heading: 'What is different',
        blocks: [
          list(
            'Each Odoo server runs in its own container, on the same port as before, published on `127.0.0.1` only. A rootful Docker older than 28.0 still lets other machines on your network reach such ports; the environment check warns about it, and rootless Podman or Docker 28 avoids it.',
            'Tracebacks show paths like `/odhive/addons/…`; OdHive maps them back, so a `file:line` link still opens the file on this machine.',
            'Odoo’s zip backup needs `pg_dump` next to Odoo, which the image doesn’t have: back up with the **Database only (.dump)** format instead.',
            'CPU and memory come from Docker or Podman.',
            'The mail catcher is reached through the engine’s bridge address with rootful Docker or Podman, and through a relay in the instance container with a rootless engine — see [Mail](/help/mail#container).',
          ),
        ],
      },
      {
        id: 'manage',
        heading: 'Rebuild and remove',
        blocks: [
          p('[This machine](/environment) lists each project’s Odoo containers and their Python packages under **Odoo in a container**.'),
          list(
            '**Rebuild…** builds the image again from scratch and installs the packages again. Use it when packages got into a bad state.',
            '**Remove…** removes the project’s containers and packages. The project’s next setup installs them again.',
          ),
          p('Both wait until the project’s Odoo servers are stopped.'),
        ],
      },
      {
        id: 'safety',
        heading: 'What OdHive touches',
        blocks: [
          list(
            'Odoo runs as you, so files it writes in your module folders stay yours.',
            'Odoo’s source is mounted read-only; only your module folders and the project’s data folder can be written.',
            'No privileged mode, no extra capabilities, a read-only system, and never the Docker or Podman socket inside.',
            'Only containers and volumes carrying OdHive’s labels are listed, started, stopped or removed. A container published beyond `127.0.0.1` isn’t started.',
            'The image is built from the official `python` image pinned to an exact build; `wkhtmltopdf` is checked against a fixed checksum. Commands run with a list of arguments, never through a shell.',
          ),
        ],
      },
      {
        id: 'terminal',
        heading: 'From the terminal',
        blocks: [
          command('odhive project add shop --source odoo-19.0 --odoo-in-container'),
          command('odhive project run-odoo shop container'),
          command('odhive odoo-container list'),
          command('odhive odoo-container rebuild shop'),
          command('odhive odoo-container remove shop'),
          p('`run-odoo` takes `machine` or `container`, asks first (`--yes` skips that) and sets the project up again (`--no-setup` leaves that for later). `rebuild` and `remove` ask first too.'),
        ],
      },
    ],
  },
  {
    id: 'logs',
    group: 'How to',
    title: 'Logs',
    summary: 'Read what Odoo says, find errors and follow several servers at once.',
    keywords: ['log', 'error', 'traceback', 'search', 'filter', 'split', 'export'],
    sections: [
      {
        id: 'read',
        heading: 'Reading the log',
        blocks: [
          p('Each Odoo server’s page shows its log live. Open [Logs](/logs) in the side bar to pick one.'),
          list(
            '**Search** finds text in the log (Ctrl+F). Enter goes to the next match.',
            '**Errors only** shows only errors.',
            '**Filter** opens more choices: levels, sources and the logger name.',
            'Long errors (tracebacks) are folded; open them to see each line. A `file:line` in a traceback opens that file in your editor.',
            'Copy or export the log to share it.',
          ),
        ],
      },
      {
        id: 'split',
        heading: 'Several logs side by side',
        blocks: [p('Press **Split view** on an Odoo server’s page, then add up to four logs to follow them next to each other.')],
      },
    ],
  },
  {
    id: 'settings',
    group: 'How to',
    title: 'Settings',
    summary: 'Odoo settings (odoo.conf) and the settings of each Odoo server.',
    keywords: ['config', 'odoo.conf', 'options', 'workers', 'admin password', 'arguments', 'environment', 'advanced', 'port', 'instance', 'add server'],
    sections: [
      {
        id: 'odoo-settings',
        heading: 'Odoo settings',
        blocks: [
          p('**Odoo settings** (from the project page or **More**) are the options Odoo reads from its settings file, `odoo.conf`. The page starts with the common ones — admin password, workers, memory and time limits, log level and more — with plain names.'),
          p('Turn on **Show all options** for every option Odoo has. The page can also show, download and import the settings file.'),
        ],
      },
      {
        id: 'server-settings',
        heading: 'Settings of an Odoo server',
        blocks: [
          p('**More** → **Settings** opens what OdHive does for that server: [what happens when you save a file](/help/reload), when a Python package is missing, and its **Port**. Leave the port empty and OdHive uses 8069, or the next free port, at each start.'),
          p('With Advanced on: **Live chat port (gevent)**, **Show database queries in the log**, **Extra Odoo command-line arguments** and **Environment variables**.'),
        ],
      },
      {
        id: 'more-servers',
        heading: 'More than one Odoo server',
        blocks: [
          p('A project can run several Odoo servers, for example a test copy next to your main one. On the project page, **Add Odoo server** asks for a name, and optionally a database and a port. The new server uses the project’s Odoo, Python and modules with its own database.'),
        ],
      },
      {
        id: 'advanced',
        heading: 'Advanced',
        blocks: [
          p('Pages start simple. Where you see a switch like **Show all options**, **Change these defaults** or **Show details**, it shows the full set of choices. OdHive remembers each switch.'),
        ],
      },
    ],
  },
  {
    id: 'troubleshooting',
    group: 'When something goes wrong',
    title: 'Troubleshooting',
    summary: 'The problems OdHive knows about and how to fix each one.',
    keywords: ['error', 'problem', 'faq', 'fix', 'postgresql', 'port', 'python', 'package', 'not working'],
    sections: [
      ...PROBLEM_ORDER.map((problem) => ({ id: problem, ...PROBLEM_HELP[problem] })),
      {
        id: 'other',
        heading: 'Something else',
        blocks: [
          p('Open the Odoo server’s log: the first error usually says what is wrong. Behind **Details** under any error is the exact message OdHive got.'),
          p('Still stuck? Make a **debug bundle** on the project page (passwords, tokens and keys are masked) and attach it to a [report on GitHub](' + ISSUES_URL + ').'),
        ],
      },
    ],
  },
  {
    id: 'shortcuts',
    group: 'Reference',
    title: 'Keyboard shortcuts',
    summary: 'Every key OdHive answers to. Press ? anywhere to see them.',
    keywords: ['keys', 'keyboard', 'hotkeys', 'palette', 'ctrl+k'],
    sections: [
      {
        id: 'keys',
        heading: 'Keys',
        blocks: [p('Press `?` anywhere (outside a text field) to see this list in a dialog.'), { kind: 'shortcuts' }],
      },
    ],
  },
]

export function helpTopic(id: HelpTopicId): HelpTopic {
  const topic = HELP_TOPICS.find((entry) => entry.id === id)
  if (!topic) throw new Error(`no help topic ${id}`)
  return topic
}
