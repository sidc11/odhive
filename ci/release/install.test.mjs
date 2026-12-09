// node --test 'ci/release/*.test.mjs' — runs install.sh against a local "release"
// (file:// download URL) with a fake odhive program and desktop AppImage.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, readdirSync, writeFileSync, readFileSync, existsSync, statSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT = join(dirname(fileURLToPath(import.meta.url)), 'install.sh');

const arch = process.arch === 'arm64' ? 'aarch64' : 'x86_64';
const os = 'unknown-linux-musl';
const ARCHIVE = `odhive-${arch}-${os}.tar.gz`;
const IMAGE = 'odhive_9.9.9_amd64.AppImage';
const sha = (data) => createHash('sha256').update(data).digest('hex');

/**
 * A release folder holding an archive made from `make(dir)`, its checksum, a
 * fake desktop AppImage and icon, and SHA256SUMS. `sums(lines)` may change
 * SHA256SUMS; `icon: false` leaves the icon out (as 0.2.0).
 */
function release(make, { checksum, sums = (l) => l, icon = true } = {}) {
	const root = mkdtempSync(join(tmpdir(), 'odhive-install-'));
	const pkg = join(root, 'pkg');
	const dist = join(root, 'dist');
	mkdirSync(pkg);
	mkdirSync(dist);
	make(pkg);
	const tar = spawnSync('tar', ['-czf', join(dist, ARCHIVE), '-C', pkg, ...readdirSync(pkg)], { encoding: 'utf8' });
	assert.equal(tar.status, 0, tar.stderr);
	const sum = checksum ?? createHash('sha256').update(readFileSync(join(dist, ARCHIVE))).digest('hex');
	writeFileSync(join(dist, `${ARCHIVE}.sha256`), `${sum}  ${ARCHIVE}\n`);
	writeFileSync(join(dist, IMAGE), '#!/bin/sh\necho desktop\n');
	if (icon) writeFileSync(join(dist, 'odhive.png'), 'png');
	const lines = readdirSync(dist).map((f) => `${sha(readFileSync(join(dist, f)))}  ${f}`);
	writeFileSync(join(dist, 'SHA256SUMS'), `${sums(lines).join('\n')}\n`);
	return { root, dist, home: join(root, 'home') };
}

function fakeOdhive(pkg) {
	writeFileSync(join(pkg, 'odhive'), '#!/bin/sh\necho "odhive 9.9.9"\n', { mode: 0o644 });
	writeFileSync(join(pkg, 'LICENSE'), 'license\n');
}

function install(env) {
	return spawnSync('sh', [SCRIPT], {
		encoding: 'utf8',
		env: { PATH: process.env.PATH, ...env },
	});
}

test('installs the checked program into ~/.local/bin', (t) => {
	const r = release(fakeOdhive);
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}/` });
	assert.equal(out.status, 0, out.stderr);
	const bin = join(r.home, '.local/bin/odhive');
	assert.equal(statSync(bin).mode & 0o777, 0o755);
	assert.match(out.stderr, /installed odhive 9\.9\.9 to .*\.local\/bin\/odhive/);
	assert.match(out.stderr, /add .*\.local\/bin to your PATH/);
	// Only the program is installed.
	assert.equal(existsSync(join(r.home, '.local/bin/LICENSE')), false);

	// Again into a folder on PATH, over the old one.
	const again = install({
		HOME: r.home,
		ODHIVE_DOWNLOAD_URL: `file://${r.dist}`,
		PATH: `${join(r.home, '.local/bin')}:${process.env.PATH}`,
	});
	assert.equal(again.status, 0, again.stderr);
	assert.doesNotMatch(again.stderr, /to your PATH/);
});

test('a checksum mismatch installs nothing', (t) => {
	const r = release(fakeOdhive, { checksum: 'a'.repeat(64) });
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
	assert.notEqual(out.status, 0);
	assert.match(out.stderr, /checksum mismatch/);
	assert.equal(existsSync(join(r.home, '.local/bin/odhive')), false);
});

test('a checksum that is not a SHA-256 is refused', (t) => {
	const r = release(fakeOdhive, { checksum: '-n' });
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
	assert.notEqual(out.status, 0);
	assert.match(out.stderr, /not a SHA-256/);
});

test('an archive without the program, or with a link in its place, is refused', (t) => {
	const empty = release((pkg) => writeFileSync(join(pkg, 'README.md'), 'x'));
	const link = release((pkg) => symlinkSync('/bin/sh', join(pkg, 'odhive')));
	t.after(() => {
		rmSync(empty.root, { recursive: true, force: true });
		rmSync(link.root, { recursive: true, force: true });
	});
	for (const r of [empty, link]) {
		const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
		assert.notEqual(out.status, 0);
		assert.match(out.stderr, /holds no odhive program/);
		assert.equal(existsSync(join(r.home, '.local/bin/odhive')), false);
	}
});

test('a chosen folder is used; a plain-http mirror or a strange version is refused', (t) => {
	const r = release(fakeOdhive);
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const dir = join(r.root, 'bin');
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}`, ODHIVE_INSTALL_DIR: dir });
	assert.equal(out.status, 0, out.stderr);
	assert.ok(existsSync(join(dir, 'odhive')));

	const http = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: 'http://example.com/x' });
	assert.notEqual(http.status, 0);
	assert.match(http.stderr, /must start with https:\/\/ or file:\/\//);

	for (const version of ['../../x', '-o', '1.0/2', '1 0']) {
		const bad = install({ HOME: r.home, ODHIVE_VERSION: version });
		assert.notEqual(bad.status, 0, version);
		assert.match(bad.stderr, /not a version/, version);
	}
});

// The desktop app is built for x86_64 only.
const desktopOnly = { skip: arch !== 'x86_64' && 'the desktop app is x86_64 only' };

test('installs the desktop AppImage, its icon and a menu entry', desktopOnly, (t) => {
	const r = release(fakeOdhive);
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
	assert.equal(out.status, 0, out.stderr);

	const image = join(r.home, '.local/bin/OdHive.AppImage');
	assert.equal(statSync(image).mode & 0o777, 0o755);
	assert.equal(readFileSync(image, 'utf8'), readFileSync(join(r.dist, IMAGE), 'utf8'));
	const icon = join(r.home, '.local/share/icons/hicolor/512x512/apps/odhive.png');
	assert.equal(readFileSync(icon, 'utf8'), 'png');
	assert.equal(statSync(icon).mode & 0o777, 0o644);

	const entry = readFileSync(join(r.home, '.local/share/applications/odhive.desktop'), 'utf8');
	assert.match(entry, /^\[Desktop Entry\]\n/);
	assert.ok(entry.includes(`\nExec="${image}"\n`), entry);
	assert.match(entry, /\nName=OdHive\n/);
	assert.match(entry, /\nIcon=odhive\n/);
	assert.match(entry, /\nStartupWMClass=odhive\n/);
	assert.match(out.stderr, /installed the desktop app to .*OdHive\.AppImage/);
	assert.match(out.stderr, /open OdHive from your applications menu/);
	// No temporary files are left behind.
	for (const dir of ['.local/bin', '.local/share/applications', '.local/share/icons/hicolor/512x512/apps']) {
		assert.deepEqual(readdirSync(join(r.home, dir)).filter((f) => f.startsWith('.')), [], dir);
	}

	// XDG_DATA_HOME, when absolute, holds the menu entry and icon.
	const data = join(r.root, 'data');
	const xdg = install({ HOME: r.home, XDG_DATA_HOME: data, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
	assert.equal(xdg.status, 0, xdg.stderr);
	assert.ok(existsSync(join(data, 'applications/odhive.desktop')));
	assert.ok(existsSync(join(data, 'icons/hicolor/512x512/apps/odhive.png')));
});

test('ODHIVE_NO_DESKTOP=1 installs the CLI and service only', (t) => {
	const r = release(fakeOdhive);
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}`, ODHIVE_NO_DESKTOP: '1' });
	assert.equal(out.status, 0, out.stderr);
	assert.ok(existsSync(join(r.home, '.local/bin/odhive')));
	assert.equal(existsSync(join(r.home, '.local/bin/OdHive.AppImage')), false);
	assert.equal(existsSync(join(r.home, '.local/share')), false);
	assert.match(out.stderr, /next: run `odhive` to open OdHive in your browser/);
});

test('a desktop AppImage that does not match SHA256SUMS is not installed', desktopOnly, (t) => {
	const r = release(fakeOdhive, {
		sums: (lines) => lines.map((l) => (l.endsWith(IMAGE) ? `${'b'.repeat(64)}  ${IMAGE}` : l)),
	});
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
	assert.notEqual(out.status, 0);
	assert.match(out.stderr, /checksum mismatch for odhive_9\.9\.9_amd64\.AppImage/);
	assert.ok(existsSync(join(r.home, '.local/bin/odhive')), 'the CLI is still installed');
	assert.deepEqual(readdirSync(join(r.home, '.local/bin')), ['odhive']);
	assert.equal(existsSync(join(r.home, '.local/share/applications')), false);
});

test('SHA256SUMS missing, or naming no or two AppImages, installs no desktop app', desktopOnly, (t) => {
	const none = release(fakeOdhive, { sums: (lines) => lines.filter((l) => !l.endsWith(IMAGE)) });
	const two = release(fakeOdhive, {
		sums: (lines) => [...lines, `${'c'.repeat(64)}  odhive_9.9.8_amd64.AppImage`],
	});
	const odd = release(fakeOdhive, {
		sums: (lines) => lines.map((l) => (l.endsWith(IMAGE) ? `${l.slice(0, 66)}../${IMAGE}` : l)),
	});
	const missing = release(fakeOdhive);
	rmSync(join(missing.dist, 'SHA256SUMS'));
	t.after(() => {
		for (const r of [none, two, odd, missing]) rmSync(r.root, { recursive: true, force: true });
	});
	for (const r of [none, two, odd]) {
		const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
		assert.notEqual(out.status, 0);
		assert.match(out.stderr, /names no single desktop AppImage/);
		assert.equal(existsSync(join(r.home, '.local/bin/OdHive.AppImage')), false);
	}
	const out = install({ HOME: missing.home, ODHIVE_DOWNLOAD_URL: `file://${missing.dist}` });
	assert.notEqual(out.status, 0);
	assert.match(out.stderr, /could not download .*SHA256SUMS.*ODHIVE_NO_DESKTOP=1 skips it/);
});

test('a release without an icon, or with a wrong one, still gets a menu entry', desktopOnly, (t) => {
	const without = release(fakeOdhive, { icon: false });
	const wrong = release(fakeOdhive, {
		sums: (lines) => lines.map((l) => (l.endsWith('  odhive.png') ? `${'d'.repeat(64)}  odhive.png` : l)),
	});
	t.after(() => {
		for (const r of [without, wrong]) rmSync(r.root, { recursive: true, force: true });
	});
	for (const r of [without, wrong]) {
		const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}` });
		assert.equal(out.status, 0, out.stderr);
		assert.ok(existsSync(join(r.home, '.local/share/applications/odhive.desktop')));
		assert.equal(existsSync(join(r.home, '.local/share/icons')), false);
	}
});

test('an install folder a menu entry cannot name gets the AppImage but no entry', desktopOnly, (t) => {
	const r = release(fakeOdhive);
	t.after(() => rmSync(r.root, { recursive: true, force: true }));
	for (const name of ['a$b', 'a"b', 'a%b', 'a\\b']) {
		const dir = join(r.root, name);
		const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}`, ODHIVE_INSTALL_DIR: dir });
		assert.equal(out.status, 0, out.stderr);
		assert.ok(existsSync(join(dir, 'OdHive.AppImage')), name);
		assert.match(out.stderr, /no menu entry/, name);
		assert.equal(existsSync(join(r.home, '.local/share/applications')), false, name);
	}
	// A space is fine: Exec quotes the path.
	const spaced = join(r.root, 'my apps');
	const out = install({ HOME: r.home, ODHIVE_DOWNLOAD_URL: `file://${r.dist}`, ODHIVE_INSTALL_DIR: spaced });
	assert.equal(out.status, 0, out.stderr);
	const entry = readFileSync(join(r.home, '.local/share/applications/odhive.desktop'), 'utf8');
	assert.ok(entry.includes(`Exec="${spaced}/OdHive.AppImage"`), entry);
});
