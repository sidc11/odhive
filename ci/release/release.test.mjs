// node --test 'ci/release/*.test.mjs'
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { checkVersions, changelogNotes, latestJson, platformOf, tomlVersion, internalDeps } from './release.mjs';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

function files(over = {}) {
	return {
		'Cargo.toml': '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "0.1.0"\nedition = "2024"\n',
		'crates/odhive/Cargo.toml':
			'[package]\nname = "odhive"\nversion.workspace = true\n\n[dependencies]\nodhive-core = { version = "0.1.0", path = "../odhive-core" }\n',
		'crates/odhive-desktop/Cargo.toml':
			'[package]\nname = "odhive-desktop"\nversion = "0.1.0"\n\n[dependencies]\nodhive-core = { version = "0.1.0", path = "../odhive-core" }\n',
		'crates/odhive-desktop/tauri.conf.json': '{"productName":"OdHive"}',
		...over,
	};
}

test('reads the version of a TOML table only', () => {
	const text = '[package]\nname = "x"\n\n[dependencies]\nversion = "9"\n[workspace.package]\nversion = "1.2.3"\n';
	assert.equal(tomlVersion(text, 'workspace.package'), '1.2.3');
	assert.equal(tomlVersion(text, 'package'), null);
	assert.deepEqual(internalDeps('odhive-core = { version = "1", path = "../odhive-core" }\nserde = "1"\n'), [
		{ name: 'odhive-core', version: '1' },
	]);
});

test('one version everywhere passes, with or without the matching tag', () => {
	assert.deepEqual(checkVersions('v0.1.0', files()), { version: '0.1.0', errors: [] });
	assert.deepEqual(checkVersions(undefined, files()).errors, []);
	assert.deepEqual(checkVersions('', files()).errors, []);
});

test('a tag, desktop app, internal dependency or tauri.conf out of line is refused', () => {
	assert.match(checkVersions('v0.1.1', files()).errors[0], /tag v0.1.1/);
	assert.match(checkVersions('0.1.0', files()).errors[0], /expected v0.1.0/);
	const desktop = files({ 'crates/odhive-desktop/Cargo.toml': '[package]\nversion = "0.0.1"\n' });
	assert.match(checkVersions('v0.1.0', desktop).errors[0], /odhive-desktop\/Cargo.toml: version 0.0.1/);
	const dep = files({ 'crates/odhive/Cargo.toml': 'odhive-server = { version = "0.0.1", path = "../odhive-server" }\n' });
	assert.match(checkVersions('v0.1.0', dep).errors[0], /odhive-server at 0.0.1/);
	const conf = files({ 'crates/odhive-desktop/tauri.conf.json': '{"version":"0.1.0"}' });
	assert.match(checkVersions('v0.1.0', conf).errors[0], /drop "version"/);
	assert.match(checkVersions('v1', files({ 'Cargo.toml': '[workspace.package]\nversion = "x"\n' })).errors[0], /no valid/);
});

test('the repository itself is in line', () => {
	const paths = [
		'Cargo.toml',
		'crates/odhive-core/Cargo.toml',
		'crates/odhive-server/Cargo.toml',
		'crates/odhive/Cargo.toml',
		'crates/odhive-desktop/Cargo.toml',
		'crates/odhive-desktop/tauri.conf.json',
	];
	const repo = Object.fromEntries(paths.map((p) => [p, readFileSync(join(ROOT, p), 'utf8')]));
	assert.deepEqual(checkVersions(undefined, repo).errors, []);
});

test('CHANGELOG.md has the notes of the current version', () => {
	const cargo = readFileSync(join(ROOT, 'Cargo.toml'), 'utf8');
	const version = tomlVersion(cargo, 'workspace.package');
	const log = readFileSync(join(ROOT, 'CHANGELOG.md'), 'utf8');
	// A dated section, so the release job never publishes empty notes.
	const esc = version.replace(/[\\^$.*+?()[\]{}|-]/g, '\\$&');
	assert.match(log, new RegExp(`^## \\[${esc}\\] - \\d{4}-\\d{2}-\\d{2}$`, 'm'));
	const notes = changelogNotes(log, version);
	assert.match(notes, /^### Added$/m);
	// The notes are shown as text in the app's update dialog and on GitHub.
	assert.doesNotMatch(notes, /<[a-z!/]/i);
	assert.match(log, /^## \[Unreleased\]$/m);
	assert.match(log, new RegExp(`^\\[${esc}\\]: https://github\\.com/sidc11/odhive/releases/tag/v${esc}$`, 'm'));
	assert.match(log, new RegExp(`^\\[Unreleased\\]: https://github\\.com/sidc11/odhive/compare/v${esc}\\.\\.\\.HEAD$`, 'm'));
});

test('release notes are the version section of the changelog', () => {
	const log = [
		'# Changelog',
		'',
		'## [Unreleased]',
		'- next',
		'',
		'## [0.1.0] - 2026-12-10',
		'### Added',
		'- everything',
		'',
		'## [0.0.1]',
		'- name',
		'',
		'[0.1.0]: https://github.com/sidc11/odhive/releases/tag/v0.1.0',
	].join('\n');
	assert.equal(changelogNotes(log, '0.1.0'), '### Added\n- everything');
	assert.equal(changelogNotes(log, '0.0.1'), '- name');
	assert.equal(changelogNotes(log, '0.1'), '');
	assert.equal(changelogNotes(log, '0.2.0'), '');
	assert.equal(changelogNotes('', '0.1.0'), '');
	// Regex characters in the asked version are taken literally.
	assert.equal(changelogNotes(log, '0.1.*'), '');
	assert.equal(changelogNotes(log, '0\\.1\\.0'), '');
	assert.equal(changelogNotes('## [1.0.0+b(1)]\nx', '1.0.0+b(1)'), 'x');
});

test('only AppImages and macOS app archives are updater bundles', () => {
	assert.equal(platformOf('odhive_0.1.0_amd64.AppImage'), 'linux-x86_64');
	assert.equal(platformOf('odhive_0.1.0_aarch64.AppImage'), 'linux-aarch64');
	assert.equal(platformOf('OdHive_0.1.0_aarch64.app.tar.gz'), 'darwin-aarch64');
	assert.equal(platformOf('OdHive_0.1.0_x64.app.tar.gz'), 'darwin-x86_64');
	for (const name of ['odhive_0.1.0_amd64.deb', 'odhive-0.1.0-1.x86_64.rpm', 'OdHive_0.1.0_x64.dmg', 'OdHive.app.tar.gz', 'odhive_0.1.0_amd64.AppImage.sig']) {
		assert.equal(platformOf(name), null, name);
	}
});

const bundles = [
	{ name: 'odhive_0.1.0_amd64.AppImage', signature: 'c2lnLWxpbnV4\n' },
	{ name: 'OdHive_0.1.0_aarch64.app.tar.gz', signature: 'c2lnLWFybQ==' },
	{ name: 'OdHive_0.1.0_x64.app.tar.gz', signature: 'c2lnLXg2NA==' },
	{ name: 'odhive_0.1.0_amd64.deb', signature: 'ZGVi' },
];
const url = 'https://github.com/sidc11/odhive/releases/download/v0.1.0';

test('latest.json lists each updater bundle with its signature', () => {
	const json = latestJson({ version: '0.1.0', notes: 'n', pubDate: '2026-12-10T00:00:00Z', url: `${url}/`, bundles });
	assert.deepEqual(json, {
		version: '0.1.0',
		notes: 'n',
		pub_date: '2026-12-10T00:00:00Z',
		platforms: {
			'linux-x86_64': { signature: 'c2lnLWxpbnV4', url: `${url}/odhive_0.1.0_amd64.AppImage` },
			'darwin-aarch64': { signature: 'c2lnLWFybQ==', url: `${url}/OdHive_0.1.0_aarch64.app.tar.gz` },
			'darwin-x86_64': { signature: 'c2lnLXg2NA==', url: `${url}/OdHive_0.1.0_x64.app.tar.gz` },
		},
	});
});

test('latest.json refuses a missing platform, a duplicate, an empty signature or a plain URL', () => {
	const args = { version: '0.1.0', notes: '', pubDate: 'd', url, bundles };
	assert.throws(() => latestJson({ ...args, bundles: bundles.slice(1) }), /no signed bundle for linux-x86_64/);
	assert.throws(
		() => latestJson({ ...args, bundles: [...bundles, { name: 'x_0.1.0_amd64.AppImage', signature: 's' }] }),
		/two bundles for linux-x86_64/,
	);
	assert.throws(
		() => latestJson({ ...args, bundles: [{ name: 'odhive_0.1.0_amd64.AppImage', signature: ' \n' }, ...bundles.slice(1)] }),
		/empty signature/,
	);
	assert.throws(() => latestJson({ ...args, url: 'http://example.com' }), /must be https/);
	assert.throws(() => latestJson({ ...args, version: 'v0.1.0' }), /not a release version/);
});

// The runner's own Node can be older than the LTS the scripts are tested
// with (Node 24 took `node --test <folder>` as a file and failed the first
// release run), so every job that runs `node` sets Node up first.
function jobs(yml) {
	const body = yml.slice(yml.indexOf('\njobs:\n'));
	return body
		.split(/\n(?= {2}[a-z][a-z0-9_-]*:\n)/)
		.slice(1)
		.map((job) => [job.slice(2, job.indexOf(':')), job]);
}

test('every workflow job that runs node sets up Node first', () => {
	for (const file of ['release.yml', 'ci.yml', 'e2e-real.yml']) {
		const yml = readFileSync(join(ROOT, '.github/workflows', file), 'utf8');
		const all = jobs(yml);
		assert.ok(all.length > 0, file);
		for (const [name, job] of all) {
			const run = job.search(/(^|\n)\s*(- )?(run: )?node /);
			if (run === -1) continue;
			const setup = job.indexOf('actions/setup-node@');
			assert.ok(setup !== -1 && setup < run, `${file}: job ${name} runs node before setup-node`);
		}
		assert.ok(!/node --test ci\/release\/?(\s|$)/.test(yml), `${file}: node --test with a folder`);
	}
});

test('the job splitter finds jobs and their steps', () => {
	const yml = 'on: push\njobs:\n  a:\n    steps:\n      - run: node x.mjs\n  b-c:\n    steps:\n      - uses: actions/setup-node@0\n      - run: node y.mjs\n';
	assert.deepEqual(
		jobs(yml).map(([name]) => name),
		['a', 'b-c'],
	);
	assert.ok(jobs(yml)[0][1].includes('node x.mjs') && !jobs(yml)[0][1].includes('y.mjs'));
});
