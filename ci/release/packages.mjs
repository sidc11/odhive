#!/usr/bin/env node
// Package files for a release (Node built-ins only), made from its SHA256SUMS:
//
//   node ci/release/packages.mjs <version> <SHA256SUMS> <out-dir>
//
// Writes, under <out-dir>:
//   aur/odhive-bin/PKGBUILD, aur/odhive-bin/.SRCINFO   AUR package (desktop app + CLI, from the .deb)
//   homebrew-tap/Formula/odhive.rb                     CLI and service (static binaries)
//   homebrew-tap/Casks/odhive-desktop.rb               desktop app (.dmg)
//
// They are pushed to the AUR and to sidc11/homebrew-tap by the owner once the
// release is published (docs/RELEASING.md). Only stable versions get packages.

import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO = 'sidc11/odhive';
const HOMEPAGE = `https://github.com/${REPO}`;
const DESC = 'The daily driver for Odoo developers';
const MAINTAINER = 'Siddharth Chaudhari (sidc11)';

/** A stable release version: pacman and Homebrew order pre-releases differently. */
const STABLE = /^\d+\.\d+\.\d+$/;
const SHA256 = /^[0-9a-f]{64}$/;

/** `{ name: sha256 }` from `sha256sum` output (`<hash>  <name>` or `<hash> *<name>`). */
export function parseSums(text) {
	const sums = {};
	for (const raw of text.split('\n')) {
		const line = raw.trim();
		if (!line) continue;
		const m = line.match(/^([0-9a-fA-F]{64}) [ *](.+)$/);
		if (!m) throw new Error(`not a checksum line: ${line}`);
		const name = m[2];
		if (name.includes('/') || name.includes('\\')) throw new Error(`checksum for a path, not a file name: ${name}`);
		if (name in sums) throw new Error(`two checksums for ${name}`);
		sums[name] = m[1].toLowerCase();
	}
	return sums;
}

/** The release files each package downloads, by key. */
export function packageFiles(version) {
	return {
		deb: `odhive_${version}_amd64.deb`,
		cliMacArm: 'odhive-aarch64-apple-darwin.tar.gz',
		cliMacIntel: 'odhive-x86_64-apple-darwin.tar.gz',
		cliLinuxArm: 'odhive-aarch64-unknown-linux-musl.tar.gz',
		cliLinuxIntel: 'odhive-x86_64-unknown-linux-musl.tar.gz',
		dmgArm: `OdHive_${version}_aarch64.dmg`,
		dmgIntel: `OdHive_${version}_x64.dmg`,
	};
}

/** Checksums of the files the packages need; throws naming every missing one. */
function needed(version, sums) {
	const files = packageFiles(version);
	const missing = Object.values(files).filter((f) => !sums[f]);
	if (missing.length) throw new Error(`SHA256SUMS has no ${missing.join(', ')}`);
	const out = {};
	for (const [key, name] of Object.entries(files)) {
		if (!SHA256.test(sums[name])) throw new Error(`bad checksum for ${name}`);
		out[key] = { name, sha256: sums[name] };
	}
	return out;
}

function checkVersion(version) {
	if (!STABLE.test(version)) throw new Error(`packages are made for stable versions only: ${version}`);
}

const download = (version) => `${HOMEPAGE}/releases/download/v${version}`;

// The `.deb`'s Depends (tauri.release-linux.conf.json + Tauri's own) in Arch names.
const AUR_DEPENDS = ['dbus', 'gtk3', 'libayatana-appindicator', 'webkit2gtk-4.1'];
const AUR_OPTDEPENDS = [
	'postgresql: a local database server for Odoo',
	'git: clone Odoo sources',
	'uv: faster virtual environments',
];

/** The AUR `odhive-bin` PKGBUILD: the released `.deb`, unpacked. */
export function pkgbuild(version, sums) {
	checkVersion(version);
	const { deb } = needed(version, sums);
	const list = (xs) => xs.map((x) => `'${x}'`).join(' ');
	return `# Maintainer: ${MAINTAINER}
# Made by ci/release/packages.mjs in ${HOMEPAGE} — change it there.

pkgname=odhive-bin
pkgver=${version}
pkgrel=1
pkgdesc='${DESC} (desktop app and CLI)'
arch=('x86_64')
url='${HOMEPAGE}'
license=('Apache-2.0')
depends=(${list(AUR_DEPENDS)})
optdepends=(
${AUR_OPTDEPENDS.map((d) => `  '${d}'`).join('\n')}
)
provides=('odhive')
conflicts=('odhive')
options=('!strip' '!debug')
source_x86_64=("odhive_\${pkgver}_amd64.deb::${download('${pkgver}')}/odhive_\${pkgver}_amd64.deb")
noextract=("odhive_\${pkgver}_amd64.deb")
sha256sums_x86_64=('${deb.sha256}')

package() {
  bsdtar -xOf "odhive_\${pkgver}_amd64.deb" 'data.tar.*' | bsdtar -xpf - -C "$pkgdir"
  test -x "$pkgdir/usr/bin/odhive-desktop"
  test -x "$pkgdir/usr/bin/odhive"
}
`;
}

/** The `.SRCINFO` that \`makepkg --printsrcinfo\` prints for {@link pkgbuild}. */
export function srcinfo(version, sums) {
	checkVersion(version);
	const { deb } = needed(version, sums);
	const lines = [
		'pkgbase = odhive-bin',
		`\tpkgdesc = ${DESC} (desktop app and CLI)`,
		`\tpkgver = ${version}`,
		'\tpkgrel = 1',
		`\turl = ${HOMEPAGE}`,
		'\tarch = x86_64',
		'\tlicense = Apache-2.0',
		...AUR_DEPENDS.map((d) => `\tdepends = ${d}`),
		...AUR_OPTDEPENDS.map((d) => `\toptdepends = ${d}`),
		'\tprovides = odhive',
		'\tconflicts = odhive',
		`\tnoextract = ${deb.name}`,
		'\toptions = !strip',
		'\toptions = !debug',
		`\tsource_x86_64 = ${deb.name}::${download(version)}/${deb.name}`,
		`\tsha256sums_x86_64 = ${deb.sha256}`,
		'',
		'pkgname = odhive-bin',
		'',
	];
	return lines.join('\n');
}

/** The Homebrew formula `odhive`: the CLI and service, static binaries. */
export function formula(version, sums) {
	checkVersion(version);
	const f = needed(version, sums);
	const url = (file) => `${download('#{version}')}/${file.name}`;
	return `# Made by ci/release/packages.mjs in ${HOMEPAGE} — change it there.
class Odhive < Formula
  desc "${DESC}"
  homepage "${HOMEPAGE}"
  version "${version}"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "${url(f.cliMacArm)}"
      sha256 "${f.cliMacArm.sha256}"
    end
    on_intel do
      url "${url(f.cliMacIntel)}"
      sha256 "${f.cliMacIntel.sha256}"
    end
  end

  on_linux do
    on_arm do
      url "${url(f.cliLinuxArm)}"
      sha256 "${f.cliLinuxArm.sha256}"
    end
    on_intel do
      url "${url(f.cliLinuxIntel)}"
      sha256 "${f.cliLinuxIntel.sha256}"
    end
  end

  def install
    bin.install "odhive"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/odhive --version")
  end
end
`;
}

/**
 * The Homebrew cask `odhive-desktop`: the desktop app. Named apart from the
 * formula so \`brew install odhive\` is never ambiguous; the app's update
 * notice (crates/odhive-desktop/src/update.rs) finds it in the Caskroom.
 */
export function cask(version, sums) {
	checkVersion(version);
	const f = needed(version, sums);
	const bundle = 'io.github.sidc11.odhive';
	return `# Made by ci/release/packages.mjs in ${HOMEPAGE} — change it there.
cask "odhive-desktop" do
  arch arm: "aarch64", intel: "x64"

  version "${version}"
  sha256 arm:   "${f.dmgArm.sha256}",
         intel: "${f.dmgIntel.sha256}"

  url "${download('#{version}')}/OdHive_#{version}_#{arch}.dmg"
  name "OdHive"
  desc "${DESC}"
  homepage "${HOMEPAGE}"

  depends_on macos: ">= :big_sur"

  app "OdHive.app"

  zap trash: [
    "~/Library/Application Support/${bundle}",
    "~/Library/Caches/${bundle}",
    "~/Library/Saved Application State/${bundle}.savedState",
    "~/Library/WebKit/${bundle}",
  ]

  caveats <<~EOS
    OdHive is not notarized yet. If macOS refuses to open it, open it once
    with right-click → Open, or System Settings → Privacy & Security → Open Anyway.
    Updates come through Homebrew: brew upgrade --cask odhive-desktop
  EOS
end
`;
}

/** Every package file, by its path under the output folder. */
export function packages(version, sums) {
	return {
		'aur/odhive-bin/PKGBUILD': pkgbuild(version, sums),
		'aur/odhive-bin/.SRCINFO': srcinfo(version, sums),
		'homebrew-tap/Formula/odhive.rb': formula(version, sums),
		'homebrew-tap/Casks/odhive-desktop.rb': cask(version, sums),
	};
}

function main(argv) {
	const [version, sumsPath, out] = argv;
	if (!version || !sumsPath || !out) {
		console.error('usage: packages.mjs <version> <SHA256SUMS> <out-dir>');
		return 2;
	}
	const files = packages(version, parseSums(readFileSync(sumsPath, 'utf8')));
	for (const [path, text] of Object.entries(files)) {
		const target = join(out, path);
		mkdirSync(dirname(target), { recursive: true });
		writeFileSync(target, text);
		console.log(target);
	}
	return 0;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	try {
		process.exitCode = main(process.argv.slice(2));
	} catch (e) {
		console.error(`::error::${e.message}`);
		process.exitCode = 1;
	}
}
