// node --test 'ci/release/*.test.mjs'
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdtempSync, rmSync, copyFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { parseSums, packageFiles, pkgbuild, srcinfo, packages } from './packages.mjs';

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
	assert.deepEqual(parseSums(`${a}  x.deb\n${B} *y.rpm\n\n`), { 'x.deb': a, 'y.rpm': 'b'.repeat(64) });
	assert.throws(() => parseSums('abc  x.deb'), /not a checksum line/);
	assert.throws(() => parseSums(`${a}  dist/x.deb`), /path/);
	assert.throws(() => parseSums(`${a}  x.deb\n${a}  x.deb`), /two checksums/);
});

test('every package names the files it misses and refuses pre-releases', () => {
	const missing = ['odhive_0.1.0_amd64.deb'];
	assert.throws(() => packages('0.1.0', sums('0.1.0', missing)), /SHA256SUMS has no odhive_0\.1\.0_amd64\.deb/);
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

test('the packages download files the release workflow makes', () => {
	const yml = readFileSync(join(ROOT, '.github/workflows/release.yml'), 'utf8');
	assert.ok(yml.includes('test -f "dist/odhive_${VERSION}_amd64.deb"'));
	// Linux only.
	assert.ok(!/darwin|macos|\.dmg/i.test(yml));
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
		for (const path of ['aur/odhive-bin/PKGBUILD', 'aur/odhive-bin/.SRCINFO']) {
			assert.ok(existsSync(join(out, path)), path);
		}
		assert.ok(!existsSync(join(out, 'homebrew-tap')), 'no Homebrew files');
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
