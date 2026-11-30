#!/usr/bin/env node
// Release helpers for .github/workflows/release.yml (Node built-ins only).
//
//   node ci/release/release.mjs check-version [vX.Y.Z]
//       Checks that the tag (if given), the workspace, the desktop app and
//       the internal dependencies all carry one version; prints
//       `version=X.Y.Z` for $GITHUB_OUTPUT.
//   node ci/release/release.mjs latest-json <version> <dir> <download-url> [changelog]
//       Prints the updater's `latest.json` for the signed bundles in <dir>.
//   node ci/release/release.mjs notes <version> [changelog]
//       Prints the release notes (the version's CHANGELOG section).

import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

/** A release version: `X.Y.Z` with an optional pre-release (`-rc.1`). */
const VERSION = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;

/** The `version = "…"` line of a TOML table (`[package]`, `[workspace.package]`). */
export function tomlVersion(text, table) {
	let inTable = false;
	for (const raw of text.split('\n')) {
		const line = raw.trim();
		if (line.startsWith('[')) {
			inTable = line === `[${table}]`;
			continue;
		}
		const m = inTable && line.match(/^version\s*=\s*"([^"]*)"/);
		if (m) return m[1];
	}
	return null;
}

/** Versions of the `odhive-*` path dependencies in a Cargo.toml. */
export function internalDeps(text) {
	const deps = [];
	for (const m of text.matchAll(/^(odhive-[a-z]+)\s*=\s*\{[^}]*version\s*=\s*"([^"]*)"[^}]*path\s*=/gm)) {
		deps.push({ name: m[1], version: m[2] });
	}
	return deps;
}

/**
 * Checks that one version is used everywhere. `files` maps a path to its
 * text; returns `{ version, errors }`.
 */
export function checkVersions(tag, files) {
	const errors = [];
	const version = tomlVersion(files['Cargo.toml'], 'workspace.package');
	if (!version || !VERSION.test(version)) {
		return { version, errors: [`Cargo.toml: no valid [workspace.package] version (${version})`] };
	}
	if (tag !== undefined && tag !== '' && tag !== `v${version}`) {
		errors.push(`tag ${tag} does not match the workspace version ${version} (expected v${version})`);
	}
	const desktop = tomlVersion(files['crates/odhive-desktop/Cargo.toml'], 'package');
	if (desktop !== version) {
		errors.push(`crates/odhive-desktop/Cargo.toml: version ${desktop}, workspace ${version}`);
	}
	const conf = JSON.parse(files['crates/odhive-desktop/tauri.conf.json']);
	if ('version' in conf) {
		errors.push('crates/odhive-desktop/tauri.conf.json: drop "version" (the app takes its Cargo.toml version)');
	}
	for (const [path, text] of Object.entries(files)) {
		if (!path.endsWith('Cargo.toml')) continue;
		for (const dep of internalDeps(text)) {
			if (dep.version !== version) {
				errors.push(`${path}: ${dep.name} at ${dep.version}, workspace ${version}`);
			}
		}
	}
	return { version, errors };
}

/** The `## [X.Y.Z]` (or `## X.Y.Z`) section of a changelog, without its heading. */
export function changelogNotes(text, version) {
	if (!text) return '';
	const lines = text.split('\n');
	// Every regex metacharacter, the backslash included.
	const esc = version.replace(/[\\^$.*+?()[\]{}|-]/g, '\\$&');
	const head = new RegExp(`^##\\s+\\[?v?${esc}\\]?(\\s|$)`);
	const start = lines.findIndex((l) => head.test(l));
	if (start < 0) return '';
	let end = lines.findIndex((l, i) => i > start && /^##\s/.test(l));
	if (end < 0) end = lines.length;
	// Link definitions (`[0.1.0]: https://…`) at the end belong to the file.
	return lines
		.slice(start + 1, end)
		.filter((l) => !/^\[[^\]]+\]:\s/.test(l))
		.join('\n')
		.trim();
}

/**
 * The updater platform of a signed bundle, by its file name; null for
 * bundles the app does not replace itself (`.deb`, `.rpm`).
 *
 * Only an AppImage and a macOS `.app` update themselves (see
 * crates/odhive-desktop/src/update.rs); package installs read the version.
 */
export function platformOf(name) {
	const linux = name.match(/_(amd64|aarch64)\.AppImage$/);
	if (linux) return `linux-${linux[1] === 'amd64' ? 'x86_64' : 'aarch64'}`;
	const mac = name.match(/_(x64|aarch64)\.app\.tar\.gz$/);
	if (mac) return `darwin-${mac[1] === 'x64' ? 'x86_64' : 'aarch64'}`;
	return null;
}

/**
 * The updater's `latest.json`. `bundles` lists `{ name, signature }`
 * (signature = the text of `<name>.sig`); `url` is the release's download
 * folder.
 */
export function latestJson({ version, notes, pubDate, url, bundles }) {
	if (!VERSION.test(version)) throw new Error(`not a release version: ${version}`);
	if (!url.startsWith('https://')) throw new Error(`download URL must be https: ${url}`);
	const platforms = {};
	for (const { name, signature } of bundles) {
		const platform = platformOf(name);
		if (!platform) continue;
		if (platforms[platform]) throw new Error(`two bundles for ${platform}: ${platforms[platform].url}, ${name}`);
		const sig = signature.trim();
		if (!sig) throw new Error(`empty signature for ${name}`);
		platforms[platform] = { signature: sig, url: `${url.replace(/\/$/, '')}/${encodeURIComponent(name)}` };
	}
	const missing = ['linux-x86_64', 'darwin-x86_64', 'darwin-aarch64'].filter((p) => !platforms[p]);
	if (missing.length) throw new Error(`no signed bundle for ${missing.join(', ')}`);
	return { version, notes, pub_date: pubDate, platforms };
}

function readChangelog(path) {
	return path && existsSync(path) ? readFileSync(path, 'utf8') : '';
}

function main(argv) {
	const [cmd, ...args] = argv;
	if (cmd === 'check-version') {
		const paths = [
			'Cargo.toml',
			'crates/odhive-core/Cargo.toml',
			'crates/odhive-server/Cargo.toml',
			'crates/odhive/Cargo.toml',
			'crates/odhive-desktop/Cargo.toml',
			'crates/odhive-desktop/tauri.conf.json',
		];
		const files = Object.fromEntries(paths.map((p) => [p, readFileSync(join(ROOT, p), 'utf8')]));
		const { version, errors } = checkVersions(args[0], files);
		if (errors.length) {
			for (const e of errors) console.error(`::error::${e}`);
			return 1;
		}
		console.log(`version=${version}`);
		return 0;
	}
	if (cmd === 'latest-json') {
		const [version, dir, url, changelog] = args;
		const bundles = readdirSync(dir)
			.filter((n) => platformOf(n) && existsSync(join(dir, `${n}.sig`)))
			.map((name) => ({ name, signature: readFileSync(join(dir, `${name}.sig`), 'utf8') }));
		const json = latestJson({
			version,
			notes: changelogNotes(readChangelog(changelog), version),
			pubDate: new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'),
			url,
			bundles,
		});
		console.log(JSON.stringify(json, null, 2));
		return 0;
	}
	if (cmd === 'notes') {
		const [version, changelog] = args;
		console.log(changelogNotes(readChangelog(changelog), version));
		return 0;
	}
	console.error('usage: release.mjs check-version [tag] | latest-json <version> <dir> <url> [changelog] | notes <version> [changelog]');
	return 2;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	process.exitCode = main(process.argv.slice(2));
}
