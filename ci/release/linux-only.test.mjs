// node --test 'ci/release/*.test.mjs' — OdHive is Linux only: no macOS
// build, package, service or code path may come back in tracked files.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

/** Text that only a macOS build, package or code path needs. */
const MACOS = [
	/target_os\s*=\s*"macos"/,
	/target_vendor\s*=\s*"apple"/,
	/apple-darwin/,
	/runs-on:.*macos/,
	/launchctl/,
	/brew (install|upgrade)/,
	/\.dmg\b/,
	/Library\/Application Support/,
];

/** History and the checks themselves may name them. */
const SKIP = [/^CHANGELOG\.md$/, /\.lock$/, /pnpm-lock\.yaml$/, /^ci\/release\/.*\.test\.mjs$/, /\.(png|svg|ico|woff2?)$/];

test('no macOS build, package or code path is left', () => {
	const ls = spawnSync('git', ['ls-files', '-z'], { cwd: ROOT, encoding: 'utf8' });
	assert.equal(ls.status, 0, ls.stderr);
	const found = [];
	for (const file of ls.stdout.split('\0').filter(Boolean)) {
		if (SKIP.some((re) => re.test(file))) continue;
		let text;
		try {
			text = readFileSync(join(ROOT, file), 'utf8');
		} catch {
			continue;
		}
		for (const re of MACOS) if (re.test(text)) found.push(`${file}: ${re}`);
	}
	assert.deepEqual(found, []);
});
