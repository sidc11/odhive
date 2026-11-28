import { describe, expect, it } from 'vitest'
import { CRATES, filterParts, licenseCounts, safeUrl, WEB_PARTS, type ThirdParty } from './about'

const part = (name: string, license: string): ThirdParty => ({ name, license, url: null })

describe('third-party list', () => {
  it('has every crate with a version and a license, sorted and unique', () => {
    expect(CRATES.length).toBeGreaterThan(50)
    const keys = CRATES.map((entry) => `${entry.name}@${entry.version}`)
    expect(new Set(keys).size).toBe(keys.length)
    const byName = (a: ThirdParty, b: ThirdParty) =>
      a.name < b.name ? -1 : a.name > b.name ? 1 : (a.version ?? '') < (b.version ?? '') ? -1 : 1
    expect([...CRATES].sort(byName)).toEqual(CRATES)
    for (const entry of [...CRATES, ...WEB_PARTS]) expect(entry.license).not.toBe('')
    expect(CRATES.map((entry) => entry.name)).toContain('axum')
    expect(CRATES.map((entry) => entry.name)).not.toContain('odhive-core')
  })

  it('counts licenses, most used first', () => {
    expect(licenseCounts([part('a', 'MIT'), part('b', 'ISC'), part('c', 'MIT'), part('d', 'Apache-2.0')])).toEqual([
      { license: 'MIT', count: 2 },
      { license: 'Apache-2.0', count: 1 },
      { license: 'ISC', count: 1 },
    ])
  })

  it('filters by name or license, any case', () => {
    const parts = [part('tokio', 'MIT'), part('ring', 'ISC')]
    expect(filterParts(parts, '  ')).toBe(parts)
    expect(filterParts(parts, 'TOK').map((entry) => entry.name)).toEqual(['tokio'])
    expect(filterParts(parts, 'isc').map((entry) => entry.name)).toEqual(['ring'])
    expect(filterParts(parts, 'zzz')).toEqual([])
  })

  it('only links https addresses', () => {
    expect(safeUrl('https://github.com/tokio-rs/tokio')).toBe('https://github.com/tokio-rs/tokio')
    expect(safeUrl('http://example.com')).toBeNull()
    expect(safeUrl('javascript:alert(1)')).toBeNull()
    expect(safeUrl('not a url')).toBeNull()
    expect(safeUrl(null)).toBeNull()
  })
})
