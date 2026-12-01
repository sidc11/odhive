// What the About page says about OdHive and the work it is built on.
import crateList from './crates.json'
import { REPO_URL } from './topics'

export const AUTHOR = { name: 'Siddharth Chaudhari', handle: 'sidc11', url: 'https://github.com/sidc11' } as const
export const LICENSE = { name: 'Apache-2.0', url: `${REPO_URL}/blob/main/LICENSE` } as const
export const RELEASES_URL = `${REPO_URL}/releases`

export interface ThirdParty {
  name: string
  /** Absent for the web packages, which are bundled at build time. */
  version?: string
  /** SPDX expression, e.g. `MIT OR Apache-2.0`. */
  license: string
  url: string | null
}

/**
 * The crates the `odhive` binary is built from. `crates.json` is written and
 * checked by `crates/odhive/tests/licenses.rs`.
 */
export const CRATES: ThirdParty[] = crateList.map((entry) => ({
  name: entry.name,
  version: entry.version,
  license: entry.license,
  url: entry.repository,
}))

/** What the web UI bundles, and the typeface the logo is drawn from. */
export const WEB_PARTS: ThirdParty[] = [
  { name: 'Svelte', license: 'MIT', url: 'https://github.com/sveltejs/svelte' },
  { name: 'Tailwind CSS', license: 'MIT', url: 'https://github.com/tailwindlabs/tailwindcss' },
  { name: 'Inter typeface (text)', license: 'OFL-1.1', url: 'https://github.com/rsms/inter' },
  { name: 'Outfit typeface (logo lettering)', license: 'OFL-1.1', url: 'https://github.com/Outfitio/Outfit-Fonts' },
]

/** Licenses by how many crates use them, most used first. */
export function licenseCounts(parts: ThirdParty[]): { license: string; count: number }[] {
  const counts = new Map<string, number>()
  for (const part of parts) counts.set(part.license, (counts.get(part.license) ?? 0) + 1)
  return [...counts]
    .map(([license, count]) => ({ license, count }))
    .sort((a, b) => b.count - a.count || a.license.localeCompare(b.license))
}

/** The parts whose name or license holds `query` (any case). */
export function filterParts(parts: ThirdParty[], query: string): ThirdParty[] {
  const needle = query.trim().toLowerCase()
  if (needle === '') return parts
  return parts.filter((part) => part.name.toLowerCase().includes(needle) || part.license.toLowerCase().includes(needle))
}

/** Only `https://` links are shown as links. */
export function safeUrl(url: string | null): string | null {
  if (url === null) return null
  try {
    const parsed = new URL(url)
    return parsed.protocol === 'https:' ? parsed.href : null
  } catch {
    return null
  }
}
