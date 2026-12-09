# Releasing OdHive

Releases are made by `.github/workflows/release.yml` from a tag `vX.Y.Z`.
It builds everything, signs the desktop app's updater bundles, and opens a
**draft** release; the owner checks the draft and publishes it.

## What a release holds

| File | Built on | Notes |
|---|---|---|
| `odhive-<target>.tar.gz` + `.sha256` | Linux x86_64/aarch64 (static musl) | CLI and service; what `install.sh` downloads |
| `install.sh` | — | `curl -fsSL …/releases/latest/download/install.sh \| sh` into `~/.local/bin`: the CLI archive and, on x86_64, the AppImage (found and checked through `SHA256SUMS`) with a menu entry |
| `odhive.png` | — | The app icon (`crates/odhive-desktop/icons/icon.png`) for the menu entry `install.sh` writes |
| `odhive_<v>_amd64.deb`, `odhive-<v>-1.x86_64.rpm`, `odhive_<v>_amd64.AppImage` | Ubuntu 22.04 | Desktop app + `odhive` next to it (`/usr/bin`). Built on 22.04 so the `.deb` runs on 22.04 and 24.04 |
| `*.sig` | — | Updater signatures (minisign, Tauri format) |
| `latest.json` | — | Updater manifest: the AppImage (`linux-x86_64`) |
| `odhive.cdx.json`, `odhive-desktop.cdx.json` | — | CycloneDX SBOMs |
| `SHA256SUMS` | — | Every file above |

Every file gets a GitHub build attestation (`gh attestation verify <file> --repo sidc11/odhive`).

OdHive is Linux only: no macOS files, and `latest.json` lists no `darwin-*`
platform. (v0.1.0 shipped macOS files; it was withdrawn and its release
deleted.)

On Linux the desktop packages are named `odhive` (`tauri.release-linux.conf.json`)
so `apt`/`dnf` and the app's update notice (`crates/odhive-desktop/src/update.rs`)
agree on `odhive_<v>_amd64.deb` / `odhive-<v>-1.x86_64.rpm`; the menu entry
still reads "OdHive" (`packaging/odhive.desktop`).

## One-time setup (owner)

1. **Environment `release`** (Settings → Environments): required reviewer =
   owner; deployment branches and tags = tags matching `v*` (and `main` for dry
   runs). The desktop job waits for approval there.
2. **Updater signing key** as environment secrets of `release`:
   - `TAURI_SIGNING_PRIVATE_KEY` — the text of the private key.
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` — its password.

   The key is password-protected (minisign key ID `F880BF0213A28CC2`, made
   before the first release; it replaced the passwordless 11.6 key, which
   never signed anything). Its public key is `plugins.updater.pubkey` in
   `crates/odhive-desktop/tauri.conf.json`. The private key lives at
   `~/.tauri/odhive-updater.key` on the owner's machine, with an offline copy;
   the password only in the owner's password manager and the secret. Never
   pass the password with `-p` on a command line (shell history). Losing the
   key or its password means installed apps can no longer update themselves.

   To replace the key (only if it leaks — every installed app trusts it):

   ```sh
   cargo tauri signer generate -w ~/.tauri/odhive-updater.key
   ```

   then put the new public key in `plugins.updater.pubkey` and its key ID in
   this paragraph in a PR, and update both secrets. Installed apps only accept
   updates signed with the key they were built with: the first release that
   carries the new public key must still be signed with the old key, and if
   the old key is gone, users have to reinstall by hand.
3. **Tag protection** (Settings → Rules → Rulesets): only the owner may create
   tags matching `v*`.

## Before the tag

A minor release (0.2.0, 0.3.0, …) closes a cycle's hardening milestone; a
patch release needs the checks its change touches. Each line is a fact to
check, not a step to skip:

- **CI green on `main`** (its fuzz job included) and the weekly **CodeQL** run.
- **E2E on real Odoo green on 19.0 and 20.0** for the commit being tagged:
  the nightly run, or Actions → E2E on real Odoo → Run workflow on `main`.
- **Zero open GitHub security alerts** — code scanning, Dependabot and secret
  scanning:

  ```sh
  gh api 'repos/sidc11/odhive/code-scanning/alerts?state=open' --jq length
  gh api 'repos/sidc11/odhive/dependabot/alerts?state=open' --jq length
  gh api 'repos/sidc11/odhive/secret-scanning/alerts?state=open' --jq length
  ```

  Fix the cause in code or dependencies. The only dismissals are the ones
  recorded with their evidence in that milestone's security review (today:
  glib 0.18 in the desktop app, RUSTSEC-2024-0429, until Tauri leaves GTK3).
- **`cargo deny check` and `cargo audit`** clean for the workspace and for
  `crates/odhive-desktop`, and **`pnpm audit`** clean in `web/`.
- **Install and run** on Ubuntu 22.04 and 24.04 (`.deb`, AppImage), Fedora
  (`.rpm`) and Arch (AUR), with the desktop window opening, in VMs; the
  AppImage's self-update from the previous release after publishing.
- **Docs**: the README's feature list and screenshots and the Help pages
  describe what ships. The pictures come from the app itself:

  ```sh
  pnpm --dir web build && cargo build -p odhive
  pnpm --dir web help:screenshots --project=chromium
  pnpm --dir web build   # the UI embeds the new pictures
  ```

  Every picture is made in both themes at 1200 × 750; pages that need
  PostgreSQL, git branches or a container engine show example data
  (`web/e2e/screenshots.spec.ts`). Look at each one before committing it.

## Making a release

1. In a PR: set the version in `Cargo.toml` (`[workspace.package]`),
   `crates/odhive-desktop/Cargo.toml` and the `odhive-*` path dependencies;
   run `cargo update -w` and
   `cargo update -w --manifest-path crates/odhive-desktop/Cargo.toml`; add the
   `## [X.Y.Z]` section to `CHANGELOG.md` (it becomes the release notes and the
   app's update notes). `node ci/release/release.mjs check-version vX.Y.Z`
   must pass.
2. After merge: `git tag -s vX.Y.Z -m "OdHive X.Y.Z" && git push origin vX.Y.Z`.
3. Approve the `release` environment when the desktop jobs ask.
4. Check the draft release: files, notes, install on a clean machine.
5. Publish it. Only then do `releases/latest/download/latest.json` and
   `install.sh` point at it (installed apps see the update within a day).
6. Push the AUR files (see "Packages" below).

A dry run (Actions → Release → Run workflow) builds and signs everything and
keeps the files as workflow artifacts, without a release.

## Packages (AUR)

For a stable version the release job also makes the package files from the
release's `SHA256SUMS` (`ci/release/packages.mjs`) and keeps them as the
workflow artifact `packages` (90 days):

| File | Goes to | Installs |
|---|---|---|
| `aur/odhive-bin/PKGBUILD`, `.SRCINFO` | AUR package `odhive-bin` | The `.deb` unpacked: `odhive-desktop` + `odhive` (x86_64) |

The name matters: the app's update notice (`crates/odhive-desktop/src/update.rs`)
finds `odhive-bin` in pacman's database and tells the user
`yay -Syu odhive-bin` instead of replacing the files. Change the templates in `packages.mjs`, never
the pushed copies. Pre-releases (`X.Y.Z-rc.N`) get no packages.

One-time setup (owner):

- **AUR**: an AUR account with an SSH key, then
  `git clone ssh://aur@aur.archlinux.org/odhive-bin.git` (an empty package
  is made on the first push).

After publishing the release (the files must be downloadable first):

```sh
gh run download <run-id> --repo sidc11/odhive --name packages --dir packages
# AUR
cp packages/aur/odhive-bin/PKGBUILD packages/aur/odhive-bin/.SRCINFO ~/aur/odhive-bin/
cd ~/aur/odhive-bin && makepkg -si && git commit -am "Update to X.Y.Z" && git push
```

`makepkg -si` is the check: it downloads the published `.deb` and verifies its
checksum.
