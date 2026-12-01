// node --test 'ci/release/*.test.mjs' — runs install.sh against a local "release"
// (file:// download URL) with a fake odhive program.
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
const os = process.platform === 'darwin' ? 'apple-darwin' : 'unknown-linux-musl';
const ARCHIVE = `odhive-${arch}-${os}.tar.gz`;

/** A release folder holding an archive made from `make(dir)`, and its checksum. */
function release(make, { checksum } = {}) {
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
