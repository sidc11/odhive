

---

### Install

| System | File |
|---|---|
| Ubuntu 22.04 / 24.04, Debian | `odhive_<version>_amd64.deb` — `sudo apt install ./odhive_<version>_amd64.deb` |
| Fedora, RHEL, Rocky, Alma | `odhive-<version>-1.x86_64.rpm` — `sudo dnf install ./odhive-<version>-1.x86_64.rpm` |
| Any Linux (x86_64) | `odhive_<version>_amd64.AppImage` — `chmod +x` it and run it; it updates itself |
| Arch Linux | `yay -S odhive-bin` (AUR, a few hours after the release) |
| Any Linux, without `sudo` | `curl -fsSL https://github.com/sidc11/odhive/releases/latest/download/install.sh \| sh` — the CLI and service, and on x86_64 the AppImage with a menu entry (`ODHIVE_NO_DESKTOP=1` for the CLI only) |

The desktop packages also install the `odhive` command. Odoo 19 and 20,
Linux only.

### Verify

Every file is listed in `SHA256SUMS` and has a build attestation from this
repository's release workflow:

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify <file> --repo sidc11/odhive
```

`*.cdx.json` are the CycloneDX SBOMs of the CLI/service and the desktop app.
