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
6. Push the AUR and Homebrew tap files (see "Packages" below).

A dry run (Actions → Release → Run workflow) builds and signs everything and
keeps the files as workflow artifacts, without a release.

## macOS without notarization

The `.app` is ad-hoc signed, so Gatekeeper stops the first launch of a
downloaded copy: right-click → Open, or System Settings → Privacy & Security →
Open Anyway. Self-updates are not quarantined and need nothing. With an Apple
Developer account, set `APPLE_CERTIFICATE`, `APPLE_SIGNING_IDENTITY`,
`APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` for the macOS jobs and drop
`signingIdentity: "-"` from `tauri.release.conf.json`.

## Packages (AUR, Homebrew tap)

For a stable version the release job also makes the package files from the
release's `SHA256SUMS` (`ci/release/packages.mjs`) and keeps them as the
workflow artifact `packages` (90 days):

| File | Goes to | Installs |
|---|---|---|
| `aur/odhive-bin/PKGBUILD`, `.SRCINFO` | AUR package `odhive-bin` | The `.deb` unpacked: `odhive-desktop` + `odhive` (x86_64) |
| `homebrew-tap/Formula/odhive.rb` | `sidc11/homebrew-tap` | The CLI and service (`brew install sidc11/tap/odhive`), macOS and Linux |
| `homebrew-tap/Casks/odhive-desktop.rb` | `sidc11/homebrew-tap` | The desktop app (`brew install --cask sidc11/tap/odhive-desktop`) |

The names matter: the app's update notice (`crates/odhive-desktop/src/update.rs`)
finds `odhive-bin` in pacman's database and `odhive-desktop` in the Caskroom
and tells the user `yay -Syu odhive-bin` / `brew upgrade --cask odhive-desktop`
instead of replacing the files. Change the templates in `packages.mjs`, never
the pushed copies. Pre-releases (`X.Y.Z-rc.N`) get no packages.

One-time setup (owner):

- **AUR**: an AUR account with an SSH key, then
  `git clone ssh://aur@aur.archlinux.org/odhive-bin.git` (an empty package
  is made on the first push).
- **Tap**: a public repository `sidc11/homebrew-tap` with `Formula/` and
  `Casks/` folders.

After publishing the release (the files must be downloadable first):

```sh
gh run download <run-id> --repo sidc11/odhive --name packages --dir packages
# AUR
cp packages/aur/odhive-bin/PKGBUILD packages/aur/odhive-bin/.SRCINFO ~/aur/odhive-bin/
cd ~/aur/odhive-bin && makepkg -si && git commit -am "Update to X.Y.Z" && git push
# Homebrew tap
cp packages/homebrew-tap/Formula/odhive.rb ~/homebrew-tap/Formula/
cp packages/homebrew-tap/Casks/odhive-desktop.rb ~/homebrew-tap/Casks/
cd ~/homebrew-tap && git commit -am "odhive X.Y.Z" && git push
brew update && brew install sidc11/tap/odhive && brew install --cask sidc11/tap/odhive-desktop
```

`makepkg -si` and the two `brew install`s are the check: each downloads the
published file and verifies its checksum. The cask's app is not notarized, so
the first launch needs the Gatekeeper step ("macOS without notarization" above).
