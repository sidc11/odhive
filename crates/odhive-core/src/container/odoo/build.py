"""OdHive Odoo image build step: Odoo's system packages and wkhtmltopdf.

Run only inside an image build, as `python3 -I build.py <url> <sha256> <package>...`
with fixed values from OdHive's embedded build context. Every command is an
argument list; no shell is used. The wkhtmltopdf package is refused unless its
SHA-256 matches the one pinned in OdHive. It also makes the venv mount point
writable for the container's user.
"""

import hashlib
import os
import shutil
import subprocess
import sys
import urllib.request

DEB = "/odhive-build/wkhtmltox.deb"
# Mount point of the project's venv volume. A new volume takes this folder's
# mode, so the container's user (the host uid, not root) can create the venv.
VENV = "/odhive/venv"


def run(*argv):
    subprocess.run(argv, check=True)


def fetch(url, sha256):
    if not url.startswith("https://"):
        sys.exit("refusing a download that is not https: " + url)
    digest = hashlib.sha256()
    with urllib.request.urlopen(url, timeout=600) as answer, open(DEB, "wb") as out:
        while True:
            chunk = answer.read(1 << 16)
            if not chunk:
                break
            digest.update(chunk)
            out.write(chunk)
    if digest.hexdigest() != sha256:
        sys.exit("wkhtmltopdf download does not match its pinned SHA-256")


def main(url, sha256, *packages):
    run("apt-get", "update")
    run("apt-get", "install", "-y", "--no-install-recommends", *packages)
    fetch(url, sha256)
    run("apt-get", "install", "-y", "--no-install-recommends", DEB)
    run("apt-get", "clean")
    shutil.rmtree("/var/lib/apt/lists", ignore_errors=True)
    os.makedirs(VENV, exist_ok=True)
    os.chmod(VENV, 0o1777)
    shutil.rmtree("/odhive-build", ignore_errors=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
