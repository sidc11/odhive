# Changelog

All notable changes to OdHive are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/). Each version's section becomes the
notes of its GitHub release and of the desktop app's update dialog.

## [Unreleased]

### Fixed

- **The install script installs the desktop app too.** `install.sh` installed
  only the `odhive` command, so OdHive opened in the browser and no app was
  in the applications menu. On x86_64 it now also installs the release's
  AppImage as `~/.local/bin/OdHive.AppImage` (checked against `SHA256SUMS`;
  it updates itself), its icon and an OdHive menu entry, for your user and
  without `sudo`. `ODHIVE_NO_DESKTOP=1` keeps the CLI and service only; on
  arm64, where there is no desktop build, the script says so. Releases now
  publish the icon as `odhive.png`.
- **Mail from Odoo in a container reaches the mail catcher.** Odoo in a
  container sent its mail to `host.containers.internal`, but the catcher
  listened on `127.0.0.1` only, so sending failed. With rootful Docker and
  Podman the catcher now also listens on the engine's bridge address (for
  Docker's default bridge `172.17.0.1`) on the same port and answers only
  the container networks there. With a rootless engine, where that address
  is your network address, the catcher listens on a socket file in the
  project's data folder instead (only you can open it), and a small relay
  in each instance container passes Odoo's mail from the container's own
  `127.0.0.1:8025` to it. The catcher never listens on every address or on
  your network address.
- **`odhive start` no longer ends with success after a crash.** When the
  last instance crashed, `odhive start` could, rarely and on a busy machine,
  exit with code 0 without printing "crashed". An instance's final status
  and its event are now published as one step.
- **Database tools in a rootless Podman container report how they ended.**
  When a tool there ended its output early (the backup's `pg_restore --list`
  check stops after the table of contents), Podman could still call it
  running when OdHive asked, and the step failed without an exit code.
  OdHive now asks again for a few seconds.

## [0.2.0] - 2026-12-09

The second release, and the first one published: 0.1.0 was withdrawn and
0.1.1 was never released, so this section lists everything since 0.1.0. New
are the mail catcher, the module browser, PostgreSQL and Odoo in a container,
client-safe restore, the test runner, feature branches, project presets and
the connection for AI tools. OdHive is now Linux only.

### Added

- **Help: "Use OdHive from AI tools".** The Help topic that connected an AI
  tool now also lists every MCP tool by level, how to set `level` and
  `confirm_from` in `[mcp]`, how and when it asks you, what keeps it safe and
  the AI activity page. The README gains an AI tools feature line, a
  "Using OdHive from AI tools" section and an AI tools line in the security
  model.

- **`job_status` for AI tools.** The `odhive mcp` read tool that follows a
  job a run, change or delete tool started, so an AI tool can tell when a
  test run is done and read its results. When `odhive mcp` can't sign in to
  the running service (its API token file missing or readable by others) it
  now says so instead of "OdHive is not running".

- **`--json` for scripts and AI tools.** Every `odhive` command that prints
  data (`project list`, `source list`, `status`, `db list`, `db snapshot
  list`, `modules list` / `show`, `mail list` / `show`, `test`, `test-watch`,
  `feature list`, `pg list`, `odoo-container list`) takes `--json` and prints
  the service API's answer, with characters a terminal could act on
  escaped. `docs/llms.txt` tells AI tools how to use OdHive safely.

- **Project presets.** **Share this setup** on a project page exports its
  setup as `odhive-preset.toml`: Odoo version and edition, addons
  repositories and branches, Python, where Odoo and PostgreSQL run,
  `odoo.conf` settings, Smart Reload and the mail catcher. Passwords,
  tokens, credentials in git addresses, folders of this computer and
  environment variables stay out, and what was left out is listed. **New
  project from preset…** checks the file strictly, lists everything the
  import will do and runs nothing until you press **Import**; git clones run
  with hooks and submodules off, and a preset never runs scripts. A preset
  committed as `.odhive/preset.toml` in an addons repository is offered on
  the project page. `odhive preset export` and `odhive project create
  --preset` do the same from the terminal. New Help topic "Sharing a project
  setup".

- **Feature branches.** A project's **Features** page gives each feature a
  git branch of its addons repositories and a database of its own (a
  neutralized copy of the instance's database, never less safe than it, or
  empty). Switching stops the running servers, switches the branches, and
  starts them on the feature's database with `-u` of only the modules that
  changed; uncommitted work is stashed per branch and comes back when you
  return, and a failed switch puts the previous branch and database back.
  **Finish** deletes a branch only when it is merged and keeps the database
  unless you type its name. The project header shows the current feature
  with a switcher (also in Ctrl+K), the Tests page gains **Changed on this
  feature**, and `odhive feature list | new | switch | finish` and
  `odhive test --changed` do the same from the terminal. New Help topic
  "Working on features".

- **Test runner.** A project's **Tests** page runs its modules' Odoo tests
  (one module, several, or a `--test-tags` spec) on a throwaway copy of a
  template database that has the dependencies installed once, so a run
  takes about as long as the tests themselves; your own databases are never
  touched. Live progress and **Cancel**, results per module, class and test
  with tracebacks that open in your editor, the last 20 runs, **Re-run
  failed**, and an opt-in watch mode that tests a module on its own database
  after each Smart Reload. Works for projects that run Odoo in a container.
  `odhive test PROJECT (--module | --tags | --failed | --changed)` exits 0, 1 or 2 and
  writes a JSON report (`--json`) or JUnit XML (`--junit FILE`);
  `odhive test-watch` turns watch mode on or off. New Help topic "Running
  tests".

- **Client-safe restores and copies.** After Odoo's neutralization,
  a restored or copied database now also loses its subscription code, gets a
  new database UUID, has its remaining outgoing and incoming mail servers and
  webhook automation rules switched off, and points `web.base.url` at
  `localhost`. Two higher levels can be chosen under **Make it client-safe**
  in the restore and copy dialogs, or with `--safety` / the API's `safety`:
  `dev-logins` (one development password for every active user, shown once
  under the job and never kept by OdHive; two-factor off; API keys removed)
  and `anonymize` (partner emails, phones, street lines and bank account
  numbers replaced or cleared; names kept). All steps run in one
  transaction: if one fails, nothing is changed and the new database is
  removed. The report of each step is stored in the database and shown from
  its **Client-safe** badge. Before an Odoo server starts on a database that
  isn't neutralized and still has live mail servers, payment providers or a
  production URL, OdHive lists them and offers **Make safe now** (restore
  point first), **Start anyway** or **Cancel** (`odhive start --anyway` from
  the terminal). `odhive db make-safe` and **Make safe…** do the same for a
  database OdHive already has. New Help topic "Working with a client's
  database".

- **Create databases and install modules from the terminal.** `odhive db
  create PROJECT NAME` makes an Odoo database like the web UI does
  (`-i` modules, `--demo`, `--language`, `--country`, `--login`); the admin
  password is asked for without echo, or read from stdin with
  `--password-stdin`, and is never a command-line argument. `odhive install
  PROJECT#INSTANCE MODULE…` restarts an instance once with `-i`, as
  the module browser's **Install** does.

- **PostgreSQL in a container.** OdHive can run PostgreSQL for your projects
  in rootless Podman (preferred) or Docker, so it doesn't have to be
  installed. Off by default: until it is turned on under **This machine**,
  OdHive never touches the engine's socket, and then only the local unix
  socket. Containers come from the official `postgres` images (14–18, pinned
  by digest), publish their port on `127.0.0.1` only, keep their data in a
  volume of their own and get a generated password stored `0600`; OdHive
  only acts on containers carrying its labels. Choose one in the New project
  wizard or with `[postgres] container` in `odhive.toml`: `odoo.conf` gets
  the connection, starting Odoo starts the container, and backups, restores,
  copies, restore points and the PostgreSQL log work against it (tools from
  the container when this computer's are older). A **Docker / Podman** check
  on This machine, start / stop / remove (removing the data needs the name
  typed), `odhive pg list | create | start | stop | remove`, the
  `/containers` API and a Help topic.
- **Odoo in a container.** When this computer's Python can't run Odoo 19 or
  20, a project can run its Odoo in a container OdHive builds: the official
  `python` image (3.12 for Odoo 19, 3.13 for Odoo 20) pinned by digest, Odoo's
  system libraries and a checksum-pinned `wkhtmltopdf`, with Odoo's and the
  modules' requirements in a volume of the project. With an OdHive PostgreSQL
  container, only Docker or Podman is needed. Each Odoo server runs in its own
  container as your user, published on `127.0.0.1` only, unprivileged, with
  every capability dropped, a read-only root and no engine socket inside;
  Odoo's source is mounted read-only. Smart Reload, live logs, dependency
  auto-fix, tracebacks that open the file on this computer, CPU / RAM and the
  database tools work as for a project on this machine. Off by default and
  chosen per project: **Run Odoo** in the New project wizard and on the
  project page, suggested by the Python check on This machine, an **Odoo in a
  container** panel there with **Rebuild…** and **Remove…**, `odhive project
  add … --odoo-in-container`, `odhive project run-odoo`, `odhive
  odoo-container list | rebuild | remove`, the `/odoo-containers` API and a
  Help topic.
- **Module browser.** The project's **Modules** page lists every module its
  Odoo can load — from your module folders, Odoo and Enterprise — with search,
  source / state / category filters and a chip per database: installed,
  needs update (the manifest has a newer version), not installed, pending,
  not listed. A module's details show its manifest, which folder wins when two
  hold the same module, the dependency tree, what uses it and missing or
  broken dependencies and cycles. **Install** and **Update** restart the Odoo
  server once with `-i` / `-u`; uninstalling stays in Odoo's Apps page.
  Manifests are read as plain text and never run, and the database states are
  read straight from PostgreSQL, so Odoo doesn't need to run. Also
  `odhive modules list | show PROJECT` and the `/projects/{name}/module-index`
  API.
- **Mail catcher.** With the catcher on (the default for new projects), the
  mail a project's Odoo sends goes to OdHive instead of out: a small SMTP
  listener on `127.0.0.1` only (port 2525 or the next free one) that accepts
  any login and never relays. `odoo.conf` gets the mail settings while it is
  on, and OdHive warns when the database has outgoing mail servers of its own
  switched on. The project's **Mail** page lists, searches and shows the
  caught mail — text by default, HTML in a sandboxed frame with scripts,
  forms and outside images blocked, attachments as downloads — with a
  new-mail badge and an optional desktop notification. Each project keeps
  its newest 500 messages (200 MB, 10 MB per message; `[mail]` in
  `odhive.toml`). Also `odhive mail list | show | clear PROJECT` and the
  `/projects/{name}/mail` API with WebSocket new-mail events.
- **More of the web UI from the terminal.** `odhive db list | backup |
  restore | duplicate | delete` and `odhive db snapshot create | list |
  restore | delete` run the database actions, `odhive update
  PROJECT#INSTANCE MODULE…` restarts an instance with `-u` once and
  shows its output, and `odhive debug-bundle PROJECT` saves the debug zip.
  Names are checked as in the web UI, a delete asks you to type the name (or
  takes `--yes`), progress goes to stderr and Ctrl+C cancels a database job.
- **Add an Odoo server to a project from the web UI.** The project page has
  **Add Odoo server** (name, and optionally a database and a port); the new
  server uses the project's Odoo, Python and modules with its own database.
- **Ports in an Odoo server's Settings.** Set or clear the port (and, with
  Advanced on, the live chat port); a port another project's server has set
  is refused. When a set port is taken, the error offers **Use another
  port**, which opens the Settings at the port.

- **Keep only the newest backups.** **Keep** under **Backups** on the
  Databases page (or `[backups] keep = N` in `odhive.toml`) makes each new
  backup delete the older ones of the same database past the newest N.
  Files you put in the backups folder yourself are never deleted. Off by
  default.
- **`~/.pgpass` is read.** OdHive's own PostgreSQL connections (checks,
  database list, activity, restore points) use a matching line of
  `~/.pgpass` (or `PGPASSFILE`) when no password is set, as Odoo and the
  PostgreSQL tools do. A file others may read is ignored, as libpq does.

- **Sign out and `odhive token rotate`.** The Help menu has **Sign out**
  (every browser tab is signed out; run `odhive` to sign in again), and
  `odhive token rotate` replaces the API token and signs every browser out.

### Changed

- **One desktop app at a time.** Opening OdHive again brings the open
  window to the front instead of opening a second one.
- **Quit asks first.** File → Quit OdHive (Ctrl+Q) asks, like the tray,
  whether to stop the running Odoo servers or leave them running.
- **Blank desktop window on some Wayland setups.** The app now turns off
  WebKitGTK's DMA-BUF renderer by itself (set
  `WEBKIT_DISABLE_DMABUF_RENDERER=0` to keep it on).

- **An Odoo server waits for database work.** Starting or restarting an
  Odoo server is refused while a backup, copy, restore, restore point or
  delete works on its database (a copy made from a database in use failed).

- **Plain-language errors everywhere.** The wizard's create error, the
  This machine check, the database activity and the PostgreSQL log now say
  what went wrong and what to do, with the exact message behind **Details**.
  Every known problem links to its Troubleshooting entry (**More help with
  this problem**), and the notices for a missing system library or Python
  package read from the log say how to fix it and offer **How to fix**.

- **A new look of its own.** Neutral greys with a honey amber accent replace
  the purple theme, in light and dark. Starting instances now show blue,
  external ones cyan and log warnings orange, so amber only marks the main
  action, focus and selection. New logo, app icon and tray icon (ink or white
  hexagon with an amber status light). Every text colour meets WCAG AA
  contrast in both themes.
- **A calmer, more modern layout.** Text is set in Inter (bundled with the
  app, no font downloads), pages have more room, the side bar and top bar sit
  on the page colour, cards are flat with thin lines, corners are a steady
  6–8 px and only menus, dialogs and notices cast a shadow.

### Removed

- **macOS support.** OdHive is now Linux only: no more macOS app (`.dmg`,
  `.app`), macOS command-line builds, Homebrew formula or cask, or launchd
  login service.

### Security

- **The session cookie no longer carries the API token.** It holds a separate
  random session secret (`DATA_DIR/session`, `0600`), replaced on sign-out
  and on `odhive token rotate`; an old cookie is refused after either. The
  token stays in its `0600` file and in bearer headers only.

- **`odhive db create` no longer builds the request with a placeholder
  password.** Everything but the admin password is checked before it is
  asked for, then the whole request once it is set. The web tooling's
  `minimatch` moved to 11.0.11 (GHSA-3924-r96c-gp9w).

## 0.1.0 - 2026-12-01 (withdrawn)

Published on 2026-12-01 and withdrawn on 2026-12-02; its files are no
longer available.

The first release: a local manager for Odoo 19 and 20 development on Linux
and macOS, as a desktop app, a web UI on `127.0.0.1` and the `odhive` command.

### Added

- **Projects**: an Odoo source (Community, plus Enterprise if you have it),
  your addons folders, a Python environment made with `uv`, and one or more
  Odoo servers each. A wizard sets a new project up in three steps; sources
  can be registered from disk or cloned from git.
- **Several Odoo servers at once**, each on its own free port and database:
  start, stop and restart from the Dashboard, the tray or the terminal.
- **`odoo.conf` builder**: Odoo's settings with their explanations, written
  from the project into a stable `odoo.conf`; passwords are masked.
- **Smart Reload**: saving a Python file restarts Odoo; changing a view, data
  file or manifest runs `-u` for just that module.
- **Dependency auto-fix**: when Odoo stops on a missing Python package that
  Odoo's requirements or a module's manifest asks for, OdHive installs it and
  restarts (at most three tries).
- **Databases**: create, copy, delete, back up and restore (Odoo's zip with
  the filestore, or a `pg_dump` archive), quick restore points before risky
  changes, and PostgreSQL activity per project.
- **Live logs**: every server's log in one view with level and module
  filters, search, folded tracebacks, `file:line` links that open your
  editor, the PostgreSQL log beside it, and export as `.log`, `.txt` or
  `.json`.
- **This machine** page: checks for PostgreSQL, git, `uv` and the system
  libraries Odoo needs, with the command to install what is missing.
- **Desktop app** (Tauri): tray menu, notifications when a server fails,
  start at login, and signed self-updates for the AppImage and the macOS app
  (`.deb`, `.rpm`, AUR and Homebrew installs are told the command to update).
- **Command line**: `odhive` starts the service and signs the browser in,
  installs it as a login service (systemd user unit / launchd agent), and
  adds sources and projects, starts and stops servers and follows their logs
  from the terminal.
- **Help** pages inside the app, friendly errors with a fix to try, and an
  **Advanced** switch for the rest.

### Security

- The service listens on loopback only and refuses to run as root.
- Every API call needs the token from a `0600` file (or the session it signs
  in); Host, Origin and a custom header are checked against DNS rebinding and
  cross-site requests; strict Content Security Policy, no inline scripts.
- No shell: every program is started with an argument list; database names,
  paths and archive entries are checked before use; backups refuse links,
  escaping names and zip bombs.
- Releases are built in GitHub Actions with checksums, build attestations,
  CycloneDX SBOMs and signed updater bundles.

### Known limits

- Odoo 19 and 20 only; Linux (x86_64, CLI also arm64) and macOS only; no
  Docker and no mail catcher yet.
- The macOS app is not notarized: open it the first time with right-click →
  Open.

[Unreleased]: https://github.com/sidc11/odhive/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/sidc11/odhive/releases/tag/v0.2.0
