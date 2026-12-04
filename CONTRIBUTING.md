# Contributing to OdHive

Thanks for your interest in OdHive! This guide explains how to propose changes.

## Developer Certificate of Origin (DCO)

Every commit must be signed off, certifying that you wrote the change or have the
right to submit it under the project's license (see <https://developercertificate.org/>):

```sh
git commit -s -m "feat: add something"
```

This adds a `Signed-off-by: Your Name <you@example.com>` line. PRs with unsigned
commits cannot be merged.

## Workflow

1. Fork the repository and create a branch from `main` (e.g. `feat/log-filter`).
2. Make focused changes. Every change ships with tests.
3. Use [Conventional Commits](https://www.conventionalcommits.org/):
   `feat:`, `fix:`, `test:`, `docs:`, `ci:`, `chore:`, `refactor:`.
4. Open a pull request to `main`. CI must be green and a code owner must approve.
   `main` uses linear history; PRs are squash- or rebase-merged.

## Running checks locally

Rust:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
cargo deny check
```

Frontend (in `web/`):

```sh
pnpm install
pnpm lint
pnpm check
pnpm test
pnpm build
```

End-to-end tests (Playwright) drive the real `odhive` binary with the fake
`odoo-bin` in a private temporary HOME: they sign in through a one-time URL,
create a project with the wizard, start and stop instances, run axe on the
dashboard and wizard, and check layouts at 360/768/1440 px. Build the UI and
the binary first (set `ODHIVE_BIN` to use another binary):

```sh
pnpm build && cargo build -p odhive
pnpm exec playwright install chromium   # once
pnpm e2e
```

On a real Odoo (nightly and on demand in CI, `.github/workflows/e2e-real.yml`):
one test drives the `odhive` service through the API on an Odoo Community tree
of one series against your PostgreSQL (whatever libpq finds by default, with a
role that may create databases): register or clone the source, create a
project, set up the venv, create a database with a test module, start (HTTP
200 on `/web/login`), Smart Reload with `-u` of a changed data file, back up
and restore, stop with no process left behind (Linux: it reads `/proc`). It
creates the databases `real_main` and `real_restored`, so use a throwaway
server:

```sh
ODHIVE_REAL_SERIES=19.0 ODHIVE_REAL_SOURCE=/path/to/odoo-19.0 pnpm e2e:real
```

Without `ODHIVE_REAL_SOURCE` it shallow-clones the series through the API;
`ODHIVE_REAL_PYTHON` picks the venv's interpreter, `ODHIVE_REAL_HOME` keeps
the service's HOME (and its `service.log`) afterwards.

`web/e2e/real/container.spec.ts` runs the same kind of project on an OdHive
PostgreSQL container instead (no PostgreSQL server on the machine needed):
it checks the feature is off by default, turns it on, creates a PostgreSQL 18
container `e2e` (first pull), creates the project `boxed` on it, its database,
starts Odoo, checks the container cannot be stopped under it, reads the
PostgreSQL log from the container, backs up (dump format) and restores, stops,
then removes the container with its data. It needs a Docker or rootless
Podman engine you may use, and is skipped without `ODHIVE_REAL_ENGINE`:

```sh
ODHIVE_REAL_SERIES=19.0 ODHIVE_REAL_SOURCE=/path/to/odoo-19.0 \
  ODHIVE_REAL_ENGINE=podman ODHIVE_REAL_ENGINE_SOCKET=$XDG_RUNTIME_DIR/podman/podman.sock \
  pnpm e2e:real container.spec.ts
```

`ODHIVE_REAL_ENGINE_SOCKET` is written as `[containers] socket` (unset = the
usual places). CI runs it in the `container` job of `e2e-real.yml`: Odoo 19.0
on rootless Podman, 20.0 on Docker.

API types: the web UI's TypeScript types (`web/src/lib/api/schema.d.ts`) are
generated from the server's OpenAPI document (`web/src/lib/api/openapi.json`).
After changing an API route or a type it returns, regenerate both and commit
them; a test and a CI step fail when they are out of date:

```sh
pnpm --dir web api:gen
```

Desktop app (`crates/odhive-desktop`, Tauri v2) is its own Cargo workspace
with its own lock file and `deny.toml`. On Linux it needs the WebKitGTK 4.1
development packages (Debian/Ubuntu: `libwebkit2gtk-4.1-dev librsvg2-dev
libayatana-appindicator3-dev`). It starts the service with the `odhive`
binary next to it; in development point it at your build:

```sh
cd crates/odhive-desktop
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo nextest run
cargo deny --config deny.toml check all
cargo build -p odhive --manifest-path ../../Cargo.toml
ODHIVE_BIN=$PWD/../../target/debug/odhive cargo run
```

Its window may only ever get the Tauri permissions listed in
`tests/capabilities.rs` (never shell, file system or process plugins).
The page it shows while the service starts is plain HTML and CSS in
`starting/` (bundled into the app); outside links open in the browser
(`$BROWSER`, `open` or `xdg-open`), and the window's size and place are
kept in `window.json` in the app's config folder.

Fuzzing (optional locally, runs in CI; needs nightly and `cargo install cargo-fuzz`):

```sh
cargo +nightly fuzz run log_parser fuzz/corpus/log_parser \
  crates/odhive-core/src/logs/parse/fixtures -- -max_total_time=60
```

Use `mkdir -p fuzz/corpus/log_parser` first; the corpus is not committed.
The mail catcher's SMTP conversation has its own target:
`cargo +nightly fuzz run smtp_session -- -max_total_time=60` (the first
byte of each input picks the chunk size the input is fed in).

## Security rules for contributions

- No `unsafe` code (`#![forbid(unsafe_code)]` in every crate).
- Never execute commands through a shell; use `Command::new` with an argument list.
- Never render untrusted content as HTML (`{@html}` is banned by lint).
- Canonicalize file paths and keep them inside allowed roots.
- Risky features must include tests that prove the bad case is rejected.

See [SECURITY.md](SECURITY.md) for reporting vulnerabilities.
