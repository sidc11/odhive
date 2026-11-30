# Releasing OdHive

Releases are made by `.github/workflows/release.yml` from a tag `vX.Y.Z`.
It builds everything, signs the desktop app's updater bundles, and opens a
**draft** release; the owner checks the draft and publishes it.

## What a release holds

| File | Built on | Notes |
|---|---|---|
| `odhive-<target>.tar.gz` + `.sha256` | Linux x86_64/aarch64 (static musl), macOS x86_64/aarch64 | CLI and service; what `install.sh` downloads |
| `install.sh` | — | `curl -fsSL …/releases/latest/download/install.sh \| sh` into `~/.local/bin` |
| `odhive_<v>_amd64.deb`, `odhive-<v>-1.x86_64.rpm`, `odhive_<v>_amd64.AppImage` | Ubuntu 22.04 | Desktop app + `odhive` next to it (`/usr/bin`). Built on 22.04 so the `.deb` runs on 22.04 and 24.04 |
| `OdHive_<v>_{aarch64,x64}.dmg`, `OdHive_<v>_{aarch64,x64}.app.tar.gz` | macOS | Ad-hoc signed, not notarized (no Apple Developer account yet) |
| `*.sig` | — | Updater signatures (minisign, Tauri format) |
| `latest.json` | — | Updater manifest: AppImage and macOS `.app.tar.gz` per platform |
| `odhive.cdx.json`, `odhive-desktop.cdx.json` | — | CycloneDX SBOMs |
| `SHA256SUMS` | — | Every file above |

Every file gets a GitHub build attestation (`gh attestation verify <file> --repo sidc11/odhive`).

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

   The key made in 11.6 (`~/.tauri/odhive-updater.key`) has an empty password.
   Either store it as is (password secret empty), or make a new one with a
   password before the first release — nothing has been signed with the old
   one yet:

   ```sh
   cargo tauri signer generate -w ~/.tauri/odhive-updater.key
   ```

   then put the new public key in `crates/odhive-desktop/tauri.conf.json`
   (`plugins.updater.pubkey`) in a PR. Keep an offline copy of the private key:
   losing it means installed apps can no longer update themselves.
3. **Tag protection** (Settings → Rules → Rulesets): only the owner may create
   tags matching `v*`.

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

A dry run (Actions → Release → Run workflow) builds and signs everything and
keeps the files as workflow artifacts, without a release.

## macOS without notarization

The `.app` is ad-hoc signed, so Gatekeeper stops the first launch of a
downloaded copy: right-click → Open, or System Settings → Privacy & Security →
Open Anyway. Self-updates are not quarantined and need nothing. With an Apple
Developer account, set `APPLE_CERTIFICATE`, `APPLE_SIGNING_IDENTITY`,
`APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` for the macOS jobs and drop
`signingIdentity: "-"` from `tauri.release.conf.json`.
