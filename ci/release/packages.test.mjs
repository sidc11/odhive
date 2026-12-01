// node --test 'ci/release/*.test.mjs'
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdtempSync, rmSync, copyFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { parseSums, packageFiles, pkgbuild, srcinfo, formula, cask, packages } from './packages.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, '..', '..');

/** A distinct checksum per file, so a swapped pair shows. */
function sums(version = '0.1.0', drop = []) {
	const out = {};
	let i = 0;
	for (const name of Object.values(packageFiles(version))) {
		if (drop.includes(name)) continue;
		out[name] = (++i).toString(16).repeat(64);
	}
	return out;
}

function sumsText(map) {
	return Object.entries(map)
		.map(([name, hash]) => `${hash}  ${name}`)
		.join('\n');
}

function has(cmd) {
	return spawnSync(cmd, ['--version'], { stdio: 'ignore' }).status === 0;
}

test('reads sha256sum output and refuses anything else', () => {
	const a = 'a'.repeat(64);
	const B = 'B'.repeat(64);
	assert.deepEqual(parseSums(`${a}  x.deb\n${B} *y.dmg\n\n`), { 'x.deb': a, 'y.dmg': 'b'.repeat(64) });
	assert.throws(() => parseSums('abc  x.deb'), /not a checksum line/);
	assert.throws(() => parseSums(`${a}  dist/x.deb`), /path/);
	assert.throws(() => parseSums(`${a}  x.deb\n${a}  x.deb`), /two checksums/);
});

test('every package names the files it misses and refuses pre-releases', () => {
	const missing = ['odhive_0.1.0_amd64.deb', 'OdHive_0.1.0_x64.dmg'];
	assert.throws(() => packages('0.1.0', sums('0.1.0', missing)), /SHA256SUMS has no odhive_0\.1\.0_amd64\.deb, OdHive_0\.1\.0_x64\.dmg/);
	for (const bad of ['0.1.0-rc.1', 'v0.1.0', '0.1', '']) {
		assert.throws(() => packages(bad, sums(bad)), /stable versions only/, bad);
	}
});

test('the AUR package unpacks the released .deb', () => {
	const s = sums();
	const text = pkgbuild('0.1.0', s);
	assert.match(text, /^pkgname=odhive-bin$/m);
	assert.match(text, /^pkgver=0\.1\.0$/m);
	assert.match(text, /^pkgrel=1$/m);
	assert.match(text, /^arch=\('x86_64'\)$/m);
	assert.match(text, /^provides=\('odhive'\)$/m);
	assert.match(text, /^conflicts=\('odhive'\)$/m);
	assert.ok(text.includes(`sha256sums_x86_64=('${s['odhive_0.1.0_amd64.deb']}')`));
	assert.ok(
		text.includes(
			'"odhive_${pkgver}_amd64.deb::https://github.com/sidc11/odhive/releases/download/v${pkgver}/odhive_${pkgver}_amd64.deb"',
		),
	);
	// The .deb's own Depends, in Arch names.
	assert.match(text, /^depends=\('dbus' 'gtk3' 'libayatana-appindicator' 'webkit2gtk-4\.1'\)$/m);
	assert.ok(!text.includes('undefined') && !text.includes('#{'), 'nothing left unfilled');

	const info = srcinfo('0.1.0', s);
	assert.ok(info.startsWith('pkgbase = odhive-bin\n'));
	assert.ok(info.includes(`\tsha256sums_x86_64 = ${s['odhive_0.1.0_amd64.deb']}\n`));
	assert.ok(
		info.includes(
			'\tsource_x86_64 = odhive_0.1.0_amd64.deb::https://github.com/sidc11/odhive/releases/download/v0.1.0/odhive_0.1.0_amd64.deb\n',
		),
	);
	assert.ok(info.endsWith('\npkgname = odhive-bin\n'));
});

test('the .SRCINFO is what makepkg prints for the PKGBUILD', { skip: !has('makepkg') && 'no makepkg' }, () => {
	const dir = mkdtempSync(join(tmpdir(), 'odhive-aur-'));
	try {
		writeFileSync(join(dir, 'PKGBUILD'), pkgbuild('0.1.0', sums()));
		const run = spawnSync('makepkg', ['--printsrcinfo'], { cwd: dir, encoding: 'utf8' });
		assert.equal(run.status, 0, run.stderr);
		assert.equal(srcinfo('0.1.0', sums()), run.stdout);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test('the Homebrew formula installs the CLI for each platform with its own checksum', () => {
	const s = sums();
	const text = formula('0.1.0', s);
	assert.match(text, /^class Odhive < Formula$/m);
	assert.match(text, /^ {2}version "0\.1\.0"$/m);
	const pairs = [...text.matchAll(/url "([^"]+)"\n\s+sha256 "([0-9a-f]{64})"/g)].map((m) => [m[1], m[2]]);
	const base = 'https://github.com/sidc11/odhive/releases/download/v#{version}/';
	assert.deepEqual(pairs, [
		[`${base}odhive-aarch64-apple-darwin.tar.gz`, s['odhive-aarch64-apple-darwin.tar.gz']],
		[`${base}odhive-x86_64-apple-darwin.tar.gz`, s['odhive-x86_64-apple-darwin.tar.gz']],
		[`${base}odhive-aarch64-unknown-linux-musl.tar.gz`, s['odhive-aarch64-unknown-linux-musl.tar.gz']],
		[`${base}odhive-x86_64-unknown-linux-musl.tar.gz`, s['odhive-x86_64-unknown-linux-musl.tar.gz']],
	]);
	assert.ok(text.includes('bin.install "odhive"'));
	assert.ok(text.includes('shell_output("#{bin}/odhive --version")'));
});

test('the Homebrew cask installs the app from the .dmg of each architecture', () => {
	const s = sums();
	const text = cask('0.1.0', s);
	assert.match(text, /^cask "odhive-desktop" do$/m);
	assert.match(text, /^ {2}arch arm: "aarch64", intel: "x64"$/m);
	assert.ok(text.includes(`sha256 arm:   "${s['OdHive_0.1.0_aarch64.dmg']}",`));
	assert.ok(text.includes(`intel: "${s['OdHive_0.1.0_x64.dmg']}"`));
	assert.ok(
		text.includes('url "https://github.com/sidc11/odhive/releases/download/v#{version}/OdHive_#{version}_#{arch}.dmg"'),
	);
	assert.ok(text.includes('app "OdHive.app"'));
	// The app's minimum macOS (11.0 = Big Sur) and identifier.
	const conf = JSON.parse(readFileSync(join(ROOT, 'crates/odhive-desktop/tauri.release.conf.json'), 'utf8'));
	assert.equal(conf.bundle.macOS.minimumSystemVersion, '11.0');
	assert.ok(text.includes('depends_on macos: ">= :big_sur"'));
	const id = JSON.parse(readFileSync(join(ROOT, 'crates/odhive-desktop/tauri.conf.json'), 'utf8')).identifier;
	assert.ok(text.includes(`"~/Library/Application Support/${id}"`));
	// Never removes the user's projects.
	assert.ok(!text.includes('~/OdHive'));
});

test('the Ruby files parse', { skip: !has('ruby') && 'no ruby' }, () => {
	for (const text of [formula('0.1.0', sums()), cask('0.1.0', sums())]) {
		const run = spawnSync('ruby', ['-c'], { input: text, encoding: 'utf8' });
		assert.equal(run.status, 0, run.stderr);
	}
});

test('the packages download files the release workflow makes', () => {
	const yml = readFileSync(join(ROOT, '.github/workflows/release.yml'), 'utf8');
	for (const target of [
		'x86_64-unknown-linux-musl',
		'aarch64-unknown-linux-musl',
		'aarch64-apple-darwin',
		'x86_64-apple-darwin',
	]) {
		assert.ok(yml.includes(`target: ${target},`), target);
	}
	assert.ok(yml.includes('"dist/odhive-$TARGET.tar.gz"'));
	assert.ok(yml.includes('test -f "dist/odhive_${VERSION}_amd64.deb"'));
	assert.ok(yml.includes('arch: x64') && yml.includes('arch: aarch64'));
	assert.ok(yml.includes('node ci/release/packages.mjs "$VERSION" dist/SHA256SUMS packages'));
});

test('writes every file under the output folder', () => {
	const dir = mkdtempSync(join(tmpdir(), 'odhive-packages-'));
	try {
		writeFileSync(join(dir, 'SHA256SUMS'), sumsText(sums('1.2.3')));
		const out = join(dir, 'out');
		const run = spawnSync(process.execPath, [join(HERE, 'packages.mjs'), '1.2.3', join(dir, 'SHA256SUMS'), out], {
			encoding: 'utf8',
		});
		assert.equal(run.status, 0, run.stderr);
		for (const path of [
			'aur/odhive-bin/PKGBUILD',
			'aur/odhive-bin/.SRCINFO',
			'homebrew-tap/Formula/odhive.rb',
			'homebrew-tap/Casks/odhive-desktop.rb',
		]) {
			assert.ok(existsSync(join(out, path)), path);
		}
		assert.match(readFileSync(join(out, 'aur/odhive-bin/PKGBUILD'), 'utf8'), /^pkgver=1\.2\.3$/m);

		copyFileSync(join(dir, 'SHA256SUMS'), join(dir, 'pre'));
		const pre = spawnSync(process.execPath, [join(HERE, 'packages.mjs'), '1.2.3-rc.1', join(dir, 'pre'), out], {
			encoding: 'utf8',
		});
		assert.equal(pre.status, 1);
		assert.match(pre.stderr, /stable versions only/);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});
