<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/odhive-wordmark-dark.svg">
    <img src="assets/logo/odhive-wordmark.svg" alt="OdHive" height="72">
  </picture>
</h1>

<p align="center"><strong>The daily driver for Odoo developers. Your Odoo servers, one hive.</strong></p>

<p align="center">
  <a href="https://github.com/sidc11/odhive/actions/workflows/ci.yml"><img src="https://github.com/sidc11/odhive/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/sidc11/odhive/releases/latest"><img src="https://img.shields.io/github/v/release/sidc11/odhive?include_prereleases" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License: Apache-2.0"></a>
</p>

OdHive runs and manages Odoo development servers on your own computer. Pick
an Odoo, point it at your modules, press **Start**: OdHive sets up Python and
the requirements, picks a free port and a database, reloads Odoo when you save
a file and shows the logs in one place. It is a desktop app for Linux, with a
single `odhive` command behind it for the terminal.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/help/dashboard-running-dark.png">
    <img src="web/public/help/dashboard-running-light.png" alt="The OdHive Dashboard: two project cards, shop stopped and sales running on port 8069, each with Start or Stop, Open Odoo and Update module buttons." width="800">
  </picture>
</p>

## Install

Every release on [GitHub Releases](https://github.com/sidc11/odhive/releases/latest)
is signed, listed in `SHA256SUMS` and has a build attestation. The desktop
packages also install the `odhive` command.

| System | How |
|---|---|
| Ubuntu 22.04 / 24.04, Debian | Download `odhive_<version>_amd64.deb`, then `sudo apt install ./odhive_<version>_amd64.deb` |
| Fedora, RHEL, Rocky, Alma | Download `odhive-<version>-1.x86_64.rpm`, then `sudo dnf install ./odhive-<version>-1.x86_64.rpm` |
| Any Linux (x86_64) | Download `odhive_<version>_amd64.AppImage`, `chmod +x` it and run it; it updates itself |
| Arch Linux | `yay -S odhive-bin` (AUR) |
| Any Linux, without `sudo` (x86_64, arm64) | the script below |

```sh
curl -fsSL https://github.com/sidc11/odhive/releases/latest/download/install.sh | sh
```

The script installs `odhive` into `~/.local/bin` for your user (never with
`sudo`) and checks every download's SHA-256 first. On x86_64 it also
installs the desktop app as `~/.local/bin/OdHive.AppImage` (it updates
itself) with an OdHive entry in your applications menu; the AppImage needs
FUSE (`libfuse2`). For the CLI and service only, or on arm64 (no desktop
build), use `ODHIVE_NO_DESKTOP=1`:

```sh
curl -fsSL https://github.com/sidc11/odhive/releases/latest/download/install.sh | ODHIVE_NO_DESKTOP=1 sh
```

To check a download against the build that made it:

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify <file> --repo sidc11/odhive
```

### What Odoo needs on your computer

PostgreSQL (running, with a role for your user that may create databases),
`git`, and [`uv`](https://docs.astral.sh/uv/) for Python. OdHive's **This
machine** page checks each of them and shows the command that fixes what is
missing.

PostgreSQL doesn't have to be installed: OdHive can run it for you in a
container instead (off by default — see [PostgreSQL in a container](#postgresql-in-a-container)).
Neither does a Python that fits your Odoo: a project can run its Odoo in a
container with the right Python and Odoo's system libraries (see
[Odoo in a container](#odoo-in-a-container)). With both, **only Docker or
Podman is needed** — no Python, `uv`, build headers or PostgreSQL on this
computer; `git` only to download Odoo. That needs
[Podman](https://podman.io/) — rootless, preferred — or Docker, with its API
socket on this computer. For rootless Podman:

```sh
sudo apt install podman            # Fedora: sudo dnf install podman · Arch: sudo pacman -S podman
systemctl --user enable --now podman.socket
```

## Quick start

1. Open **OdHive** from your app menu (or run `odhive` in a terminal: it opens
   OdHive in your browser).
2. Open **This machine** and wait until every check is green.
3. Press **New project**. Pick Odoo 19 or 20 (**Download** fetches Odoo
   Community from GitHub, or **Use this folder** takes one you already have),
   add the folders with your own modules, give the project a name and press
   **Create project**.
4. On the Dashboard, press **Start**, wait for "Running on port …", then
   **Open Odoo**. Mail that Odoo sends stays on your computer: open **Mail**
   on the project page to read it.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/help/new-project-odoo-dark.png">
    <img src="web/public/help/new-project-odoo-light.png" alt="Step 1 of the New project wizard: a list of Odoo versions, with Download and Use this folder below it." width="49%">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/help/new-project-create-dark.png">
    <img src="web/public/help/new-project-create-light.png" alt="Step 3 of the New project wizard: the project name, a summary of the defaults and the Create project button." width="49%">
  </picture>
</p>

The **Help** page inside OdHive walks through everything below.

## Features

- **Projects** — an Odoo source (Community, plus Enterprise if you have it),
  your addons folders, a Python environment and one or more Odoo servers each.
- **Several Odoo servers at once** — each on its own free port and database,
  started, stopped and restarted from the Dashboard, the tray or the terminal.
- **`odoo.conf` builder** — Odoo's settings with their explanations, written
  from the project into a stable `odoo.conf`; passwords masked.
- **Smart Reload** — saving a Python file restarts Odoo; changing a view,
  data file or manifest runs `-u` for just that module.
- **Dependency auto-fix** — when Odoo fails on a missing Python package that
  Odoo's requirements or a module's manifest asks for, OdHive installs it and
  restarts.
- **Databases** — create, copy, delete, back up and restore (Odoo's zip with
  the filestore, or a `pg_dump` archive), plus quick restore points before
  risky changes.
- **Client-safe restores** — a client's production database restored or
  copied into OdHive can't email customers, charge cards or reach their
  systems: after Odoo's neutralize, OdHive clears the subscription code,
  gives it a new UUID, switches off the remaining mail servers and webhook
  rules and points `web.base.url` here. Two higher levels give every active
  user one development password (shown once, two-factor off, API keys
  removed) and anonymize partner emails, phones, addresses and bank
  accounts. A report of every step is kept in the database, a check warns
  before Odoo starts on a database that still looks live, and **Make safe
  now** fixes one OdHive already has (restore point first).
- **Mail catcher** — the mail a project's Odoo sends lands in an inbox in
  OdHive instead of reaching real people: a small SMTP listener on
  `127.0.0.1` that never relays, text view by default, HTML in a locked-down
  frame (no scripts, forms or outside images), attachments as downloads, a
  new-mail badge and `odhive mail list | show | clear`. On for new projects.
- **Module browser** — every module a project can load (your folders, Odoo
  and Enterprise) with its manifest, state in each database (installed, needs
  update, …), dependency tree and "used by", install or update in one click,
  and `odhive modules list | show`. Manifests are read, never run.
- **PostgreSQL in a container** — no PostgreSQL to install: OdHive creates
  PostgreSQL 14–18 containers in rootless Podman or Docker from pinned
  official images, published on `127.0.0.1` only, data in their own volume,
  password generated and kept `0600`. Choose one in the New project wizard;
  Odoo starts it when needed, and backups, restores, restore points and the
  PostgreSQL log work against it. Off until you turn it on, and only ever
  touches containers it made. Also `odhive pg list | create | start | stop |
  remove`.
- **Odoo in a container** — when this computer's Python can't run Odoo 19 or
  20, a project runs its Odoo in a container OdHive builds: Python 3.12 / 3.13
  with Odoo's system libraries and `wkhtmltopdf`, the packages in a volume of
  the project. Smart Reload, logs, auto-fix, tracebacks that open in your
  editor and the database tools work as before. Chosen per project in the
  wizard or under **Run Odoo** on the project page; also `odhive odoo-container
  list | rebuild | remove`.
- **Test runner** — run your modules' Odoo tests (one module, several, or a
  `--test-tags` spec) on a throwaway copy of a template database with the
  dependencies already installed, never on your own databases. Pass, fail and
  error per test, tracebacks that open in your editor, **Re-run failed**, an
  opt-in watch mode after each Smart Reload, and `odhive test` with exit codes,
  a JSON report and JUnit XML for CI.
- **Feature branches** — a feature is a git branch of your addons with its
  own database (a neutralized copy, or empty). Switching moves the branch and
  the database together and updates only the modules that changed; work you
  haven't committed is stashed and comes back when you return, never thrown
  away. **Finish** deletes a merged branch and keeps or drops its database.
  Also `odhive feature list | new | switch | finish`.
- **Project presets** — export a project's setup as one `odhive-preset.toml`
  (Odoo version and edition, addons repositories and branches, Python, where
  Odoo and PostgreSQL run, `odoo.conf` settings, Smart Reload and the mail
  catcher) with no passwords, tokens or folders of your computer in it. A
  teammate imports it as a new project after a review that lists everything
  the import will do; nothing runs before they confirm, and a preset never runs
  scripts or hooks. A preset committed as `.odhive/preset.toml` in an addons
  repository is offered on the project page. Also `odhive preset export` and
  `odhive project create --preset`.
- **AI tools (MCP)** — Claude Code, Cursor, VS Code, Codex, Gemini CLI or any
  MCP client can use OdHive the way you do: read status, logs, tracebacks,
  test results, modules and mail, and — if you allow it — start and stop
  servers, update modules, run tests and manage databases. `odhive mcp` is a
  stdio MCP server the AI tool starts itself; `odhive mcp install --client
  claude-code` prints how to connect it. Read-only by default, an
  **AI activity** page with every call and **Disconnect all**, and `--json`
  on every command that prints data ([docs/llms.txt](docs/llms.txt)).
- **Live logs** — every server's log in one view with level and module
  filters, search, folded tracebacks, `file:line` links that open your
  editor, the PostgreSQL log beside it and export as `.log`, `.txt` or `.json`.
- **Desktop app** — tray menu, notifications when a server fails, start at
  login, and updates for the AppImage from signed releases.
- **Simple by default** — three main actions, plain words, friendly errors
  with a fix to try; **Advanced** shows the rest.

### Screenshots

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/mail-inbox-dark.png">
        <img src="web/public/help/mail-inbox-light.png" alt="The Mail page: three caught mails in a list and a password reset open as text beside it.">
      </picture>
      <p align="center">Mail catcher</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/modules-dark.png">
        <img src="web/public/help/modules-light.png" alt="The Modules page: the project’s own modules with their state per database, and one open with its manifest and an Update button.">
      </picture>
      <p align="center">Module browser</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/containers-dark.png">
        <img src="web/public/help/containers-light.png" alt="This machine with containers on: rootless Podman, a running PostgreSQL 17 container, a stopped PostgreSQL 16 one, and a project running Odoo 20 in a container.">
      </picture>
      <p align="center">PostgreSQL and Odoo in containers</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/client-safe-restore-dark.png">
        <img src="web/public/help/client-safe-restore-light.png" alt="The Restore a backup dialog with Make it client-safe: Neutralize, Neutralize + dev logins (chosen) and Neutralize + dev logins + anonymize.">
      </picture>
      <p align="center">Client-safe restore</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/tests-dark.png">
        <img src="web/public/help/tests-light.png" alt="The Tests page: a run history and a failed run open as a tree, with the failing assertion, a link to its line and the traceback.">
      </picture>
      <p align="center">Test runner</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/features-dark.png">
        <img src="web/public/help/features-light.png" alt="The Features page: the current feature with one uncommitted file, one with stashed work and one merged, each with Switch and Finish.">
      </picture>
      <p align="center">Feature branches</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/preset-review-dark.png">
        <img src="web/public/help/preset-review-light.png" alt="The review of a preset before import: Odoo 19.0 Community and the six steps the import will do, with Import and Back buttons.">
      </picture>
      <p align="center">Project presets</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="web/public/help/ai-activity-dark.png">
        <img src="web/public/help/ai-activity-light.png" alt="The AI activity page: calls from an AI tool, newest first; start_instance not allowed at level read, the others done.">
      </picture>
      <p align="center">AI activity</p>
    </td>
  </tr>
</table>

Scope: Odoo **19** and **20**, on **Linux** only (x86_64; the CLI also on
arm64). Odoo runs on your computer, or — per project — in a container.

## Command line

`odhive` with no arguments starts the OdHive service in the background (one
per user) if it isn't running and signs your browser in to
<http://localhost:7069>. The service keeps running when the browser or the
app window is closed.

```sh
odhive                  # start the service if needed, open the browser
odhive --no-browser     # print a one-time sign-in link instead
odhive serve            # start the service only
odhive serve --foreground   # run it in this terminal until Ctrl+C
odhive quit             # stop the service and the Odoo servers it runs
odhive service install  # start it at login (systemd user unit)
odhive service uninstall                 # stop it and its servers, remove it
odhive service uninstall --keep-running  # no longer at login, keep it running
odhive token rotate     # new API token, every browser signed out
```

With `odhive service install`, systemd owns the service: it starts at login,
and `odhive` starts it through systemd. The service gets the `PATH` of the
shell you install from, so it finds the same `uv`, `git` and Python. Its log
is in `journalctl --user -u odhive`. The desktop app's
"Start OdHive on Login" check (tray and app menu) runs the same commands.

Projects can also be handled from the terminal:

```sh
odhive source add ~/src/odoo                 # or: odhive source clone 19.0
odhive project add shop --source odoo-19.0   # folders, venv, requirements
odhive start shop                            # every server; shop#test for one
odhive status
odhive logs shop -f
odhive stop shop
```

`odhive start` runs the servers in this terminal and stops them on Ctrl+C.
Odoo listens on `127.0.0.1` unless the project sets `http_interface`. Its
output is also written to `projects/<name>/logs/<instance>.log`.

Databases, module updates and debug bundles go through the background
service (started if it isn't running), like in the web UI:

```sh
odhive update shop#main sale my_module        # restart once with -u
odhive install shop#main my_module            # restart once with -i
odhive db list shop
odhive db create shop shop_main -i sale       # asks for the admin password
odhive db backup shop shop_main               # into projects/shop/backups/
odhive db restore shop dump.zip --name shop_copy
odhive db duplicate shop shop_main shop_test --neutralize
odhive db restore shop client.zip --name shop_client --safety dev-logins
odhive db make-safe shop shop_client          # snapshot first; --safety anonymize
odhive db delete shop shop_test               # type the name, or --yes
odhive db snapshot create shop shop_main      # also: list, restore, delete
odhive debug-bundle shop                      # zip with secrets masked
odhive mail list shop -s reset                # mail the catcher caught
odhive mail show shop                         # newest; or an id, --html, --raw
odhive modules list shop                      # custom modules, state per database
odhive modules list shop --all -s sale        # also Odoo and Enterprise; --state, -c
odhive modules show shop my_module            # manifest, states, dependency tree
odhive mail clear shop                        # asks, or --yes
```

Progress goes to stderr; Ctrl+C cancels a database job. `odhive db create`
never takes the admin password as an argument: it asks on the terminal, or
reads the first line of stdin with `--password-stdin` (for scripts).

### PostgreSQL in a container

Turn it on under **This machine** → **PostgreSQL in a container** (or
`enabled = true` under `[containers]` in `~/.config/odhive/config.toml`).
Until then OdHive never touches the Docker or Podman socket. It looks for
rootless Podman first, then Docker; `engine = "podman" | "docker"` or
`socket = "/path/to.sock"` there pick one. Access to Docker's socket is
root-equivalent, so rootless Podman is preferred and OdHive never asks you to
join the `docker` group.

```sh
odhive pg create pg17 --version 17   # pinned official image, 127.0.0.1 only, not started
odhive pg list                       # state, version, port, size, projects using it
odhive pg start pg17                 # also: stop
odhive pg remove pg17                # keeps the data; --delete-data asks to type the name
```

Pick the container in the New project wizard, or set it for an existing
project in its `odhive.toml`:

```toml
[postgres]
container = "pg17"
```

OdHive writes `db_host`, `db_port`, `db_user` and `db_password` into
`odoo.conf` from the container, starts it with Odoo and waits until it
accepts connections. Database tools come from this computer when its
`psql` is at least the server's version, otherwise from the container (no
shell, an argument list). Odoo's zip backups need `pg_dump` on this computer.

### Odoo in a container

With containers turned on (see above), choose **Run Odoo: In a container**
in the New project wizard, press **Run in a container…** under **Run Odoo**
on a project's page, or from the terminal:

```sh
odhive project add shop --source odoo-19.0 --odoo-in-container
odhive project run-odoo shop container   # or: machine; --no-setup to set up later
odhive odoo-container list               # each project's containers and packages
odhive odoo-container rebuild shop       # image without cache, packages again
odhive odoo-container remove shop        # containers and packages; image kept
```

The project's `odhive.toml` then has:

```toml
[odoo]
container = true
```

OdHive builds the image once per Odoo version from the official
`python:3.12-slim-bookworm` (Odoo 19) or `python:3.13-slim-bookworm` (Odoo 20) image pinned by
digest, adds Odoo's system libraries and a checksum-pinned `wkhtmltopdf`, and
installs Odoo's and your modules' requirements in a volume of the project
(no `.venv` on this computer). Each Odoo server runs in its own container,
as your user, published on `127.0.0.1` only, with Odoo's source read-only and
your module folders and data folder read-write. It reaches an OdHive
PostgreSQL container over a shared network, or PostgreSQL on this computer
through the engine's gateway — which then has to listen on more than
`localhost` (OdHive checks, and never changes PostgreSQL's settings).
Traceback paths are mapped back to your files. Odoo's zip backups need
`pg_dump` next to Odoo, which the image lacks: use the `.dump` format.

### Running tests

```sh
odhive test shop --module my_module          # -m again for more modules
odhive test shop --tags /my_module:TestSale  # Odoo's --test-tags spec
odhive test shop --failed                    # only what failed in the last run
odhive test shop --changed                   # modules changed on the current feature
odhive test shop -m my_module --junit report.xml   # or --json on stdout
odhive test-watch shop on                    # test a module after each Smart Reload
```

Each run copies a template database (the tested modules' dependencies with
demo data, built once; `--fresh-base` builds it again), installs the modules
with `--test-enable` on the copy and drops it at the end. Results are read
from Odoo's log; the last 20 runs are kept in `projects/<name>/test-runs/`.
The exit code is 0 when every test passed, 1 when tests failed and 2 when
the run couldn't run. Tours need Chrome or Chromium on this computer;
without it Odoo skips them and the run says so.

### Working on features

```sh
odhive feature list shop
odhive feature new shop invoice-qr --base 19.0 --switch   # branch feature/invoice-qr, database shop_invoice-qr
odhive feature switch shop invoice-qr --stash   # stash uncommitted work instead of refusing
odhive feature switch shop --base               # back to the base branch
odhive feature finish shop invoice-qr           # --drop-database to delete its database too
```

OdHive runs `git` for you with a fixed list of commands — status, branch,
switch, stash, diff and merge-base — and never commits, resets, cleans,
pushes or fetches. A switch stops the project's running servers, switches
every repository of the feature, and starts them again on the feature's
database with `-u` of the modules whose files differ between the branches;
if a step fails, the previous branch and database are put back. Features are
stored in `odhive.toml` under `[[features]]`; `odhive test shop --changed`
tests the modules changed on the current feature.

### Sharing a project setup

```sh
odhive preset export shop -o odhive-preset.toml   # -o - prints it; an existing file is never replaced
odhive project create --preset odhive-preset.toml             # review, confirm, import
odhive project create --preset odhive-preset.toml shop2 --yes --no-setup
```

A preset is untrusted input: every field is checked and the whole file is
refused when one is wrong — git addresses only `https` / `ssh` (no `file://`,
no local folders, no passwords in them), branch and folder names that can't
be read as options or leave the project, `odoo.conf` settings Odoo 19 / 20
knows and that hold no secret or path, at most 64 KiB, no unknown keys.
Repositories are cloned into `projects/<name>/repos/` with git hooks and
submodules off. An Enterprise preset needs your own Enterprise source; a
preset never carries it.

### Using OdHive from AI tools

```sh
odhive mcp install --client claude-code   # also cursor, vscode, windsurf, codex, gemini, other
```

It prints the command to run or the snippet to paste; OdHive never changes
another tool's settings. The AI tool then starts `odhive mcp` itself, which
uses the running OdHive. To let it do more than read, set the level in
OdHive's `config.toml`:

```toml
[mcp]
level = "run"           # read (default), run, change or delete
confirm_from = "change" # from this level up it asks you first; delete always asks
```

The Help topic "Use OdHive from AI tools" lists every tool per level.

### Opening files from tracebacks

`file:line` links in the log viewer open in your editor: `$VISUAL` or
`$EDITOR` when it names a graphical editor (VS Code and its forks, Sublime
Text, Zed, JetBrains IDEs, Kate, gedit), otherwise `code`. Only files inside
the project, its addons folders and its Odoo sources open. To pick another
editor, or a terminal editor in a terminal window, set `editor` at the top of
OdHive's `config.toml` (`~/.config/odhive/`):

```toml
editor = ["kitty", "-e", "nvim", "+{line}", "{file}"]
```

## Security model

OdHive runs programs and deletes databases on your computer, so it is built
to be reachable by you alone:

- **Local only.** The service listens on `127.0.0.1` only and refuses to run
  as root.
- **Signed in.** A 256-bit token in a file only you can read (`0600`) becomes
  a one-time sign-in link, then an `HttpOnly`, `SameSite=Strict` cookie. The
  cookie holds a separate session secret, never the token; **Sign out** (Help
  menu) and `odhive token rotate` replace it, so every older cookie stops
  working.
- **No other websites.** Requests whose `Host` isn't `localhost`,
  `127.0.0.1` or `[::1]` (DNS rebinding) or whose `Origin` doesn't match
  (CSRF) are refused, WebSocket upgrades included; no CORS. A strict Content
  Security Policy: no inline scripts, no framing.
- **No shell.** Programs run with an argument list, never through a shell,
  and only the ones configured for the project.
- **Paths and names checked.** Every path must stay inside the folders the
  project allows; backups are unpacked with zip-slip and zip-bomb checks;
  database names are checked and never put into SQL.
- **Containers kept apart.** Containers are off by default; once on, OdHive
  talks to the engine's local unix socket only, acts only on containers and
  volumes carrying its labels, publishes ports on `127.0.0.1` only and
  refuses to start a container published wider. Odoo containers run as your
  user, unprivileged, with every capability dropped, a read-only root and no
  engine socket inside.
- **AI tools on a short leash.** `odhive mcp` talks over stdio only — no new
  port — and never hands the token to the AI tool. AI tools may only read
  until you raise `level` in `[mcp]` of `config.toml` (`read` < `run` <
  `change` < `delete`); from `change` up they ask you first (in the AI tool,
  or an OdHive prompt and notification), deleting always asks, and no answer
  in 2 minutes is a no. Every tool is one existing API action with the same
  checks — no commands, SQL, Python or file paths. Logs, mail, manifests and
  tracebacks come back marked as data, never instructions; mail as text only.
  Every call is listed with secrets masked on the **AI activity** page, where
  **Disconnect all** cuts every AI tool off at once. OdHive never edits
  another tool's config.
- **Logs are text.** Log lines are never rendered as HTML.
- **Secrets masked** in the UI, the API, logs and debug bundles; config
  files are `0600`.
- **Trusted installs only.** Auto-fix installs only what Odoo's requirements,
  a module's manifest or OdHive's built-in list name.
- **Checked builds.** No `unsafe` Rust; `cargo-deny`, `cargo-audit`,
  `pnpm audit`, CodeQL and secret scanning on every change; Actions pinned by
  SHA; signed updates, checksums, build attestations and SBOMs for every
  release.

To report a vulnerability, see [SECURITY.md](SECURITY.md) — please don't
open a public issue.

## Building from source

Requirements: Rust (stable), Node.js 20+ and pnpm.

```sh
pnpm --dir web install
pnpm --dir web build
cargo run -p odhive
```

The desktop app is `crates/odhive-desktop` (Tauri 2; on Linux it needs the
WebKitGTK 4.1 development packages). How releases are built and signed is in
[docs/RELEASING.md](docs/RELEASING.md).

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) and
the [Code of Conduct](CODE_OF_CONDUCT.md). Every commit is signed off (DCO,
`git commit -s`) and every change ships with tests.

## License

Apache-2.0 — see [LICENSE](LICENSE) and [NOTICE](NOTICE).

## Author

Designed and developed by **Siddharth Chaudhari** ([@sidc11](https://github.com/sidc11)).
