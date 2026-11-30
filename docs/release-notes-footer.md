

---

### Install

| System | File |
|---|---|
| Ubuntu 22.04 / 24.04, Debian | `odhive_<version>_amd64.deb` — `sudo apt install ./odhive_<version>_amd64.deb` |
| Fedora, RHEL, Rocky, Alma | `odhive-<version>-1.x86_64.rpm` — `sudo dnf install ./odhive-<version>-1.x86_64.rpm` |
| Any Linux (x86_64) | `odhive_<version>_amd64.AppImage` — `chmod +x` it and run it; it updates itself |
| macOS (Apple silicon / Intel) | `OdHive_<version>_aarch64.dmg` / `OdHive_<version>_x64.dmg` |
| CLI and service only | `curl -fsSL https://github.com/sidc11/odhive/releases/latest/download/install.sh \| sh` |

The desktop packages also install the `odhive` command. Odoo 19 and 20 only.

**macOS:** the app is not notarized yet. The first time, open it from Finder
with right-click → Open (or System Settings → Privacy & Security → Open
Anyway).

### Verify

Every file is listed in `SHA256SUMS` and has a build attestation from this
repository's release workflow:

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify <file> --repo sidc11/odhive
```

`*.cdx.json` are the CycloneDX SBOMs of the CLI/service and the desktop app.
