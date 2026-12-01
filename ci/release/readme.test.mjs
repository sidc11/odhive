// node --test 'ci/release/*.test.mjs'
// The README's install section names what each release publishes: this keeps
// it in line with the package scripts, and its local links and images real.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { REPO, packageFiles, packages } from './packages.mjs';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const README = readFileSync(join(ROOT, 'README.md'), 'utf8');

/** Every `src`, `srcset` and `href` in HTML, and every Markdown link target. */
function targets(text) {
	const found = new Set();
	for (const m of text.matchAll(/\b(?:src|srcset|href)="([^"]+)"/g)) found.add(m[1]);
	for (const m of text.matchAll(/\]\(([^)\s]+)\)/g)) found.add(m[1]);
	return [...found];
}

test('every local link and image in the README exists', () => {
	const local = targets(README).filter((t) => !/^[a-z]+:/i.test(t) && !t.startsWith('#'));
	assert.ok(local.length >= 10, `few local links found: ${local}`);
	for (const target of local) {
		assert.ok(existsSync(join(ROOT, target.split('#')[0])), `README links to missing ${target}`);
	}
});

test('every screenshot comes in both themes', () => {
	const shots = targets(README).filter((t) => t.endsWith('.png'));
	assert.ok(shots.length >= 2);
	for (const shot of shots) {
		const other = shot.endsWith('-dark.png') ? shot.replace('-dark.png', '-light.png') : shot.replace('-light.png', '-dark.png');
		assert.notEqual(other, shot, `${shot} has no -light/-dark suffix`);
		assert.ok(targets(README).includes(other), `${shot} is shown without ${other}`);
	}
});

test('the README names the files and packages a release publishes', () => {
	const files = packageFiles('<version>');
	assert.ok(README.includes(`sudo apt install ./${files.deb}`), `no apt line for ${files.deb}`);
	for (const name of ['odhive-<version>-1.x86_64.rpm', 'odhive_<version>_amd64.AppImage']) {
		assert.ok(README.includes(name), `README doesn't name ${name}`);
	}

	const made = packages('0.1.0', Object.fromEntries(Object.values(packageFiles('0.1.0')).map((f) => [f, '0'.repeat(64)])));
	const aur = /^pkgname=(\S+)$/m.exec(made['aur/odhive-bin/PKGBUILD'])[1];
	assert.ok(README.includes(`yay -S ${aur}`), `no AUR line for ${aur}`);

	const owner = REPO.split('/')[0];
	const formula = /^class (\w+) < Formula/m.exec(made['homebrew-tap/Formula/odhive.rb'])[1].toLowerCase();
	const cask = /^cask "([^"]+)"/m.exec(made['homebrew-tap/Casks/odhive-desktop.rb'])[1];
	assert.ok(README.includes(`brew install ${owner}/tap/${formula}`), `no brew line for ${formula}`);
	assert.ok(README.includes(`brew install --cask ${owner}/tap/${cask}`), `no brew cask line for ${cask}`);

	assert.ok(
		README.includes(`curl -fsSL https://github.com/${REPO}/releases/latest/download/install.sh | sh`),
		'no install.sh line',
	);
	assert.ok(README.includes(`gh attestation verify <file> --repo ${REPO}`));
});

test('the install script and the README tell the same command', () => {
	const script = readFileSync(join(ROOT, 'ci', 'release', 'install.sh'), 'utf8');
	const line = /^#\s+(curl -fsSL \S+ \| sh)$/m.exec(script)[1];
	assert.ok(README.includes(line), `README lacks: ${line}`);
});

test('the README credits the author', () => {
	assert.match(README, /## Author\n\n.*\*\*Siddharth Chaudhari\*\* \(\[@sidc11\]\(https:\/\/github\.com\/sidc11\)\)/);
});
