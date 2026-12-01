import { describe, expect, it } from 'vitest'
import appCss from '../app.css?raw'
import startingCss from '../../../crates/odhive-desktop/starting/starting.css?raw'

/** Token colour by name; a missing token fails the test. */
type Tokens = (name: string) => string

/** `--odh-*` tokens of one CSS block (`:root {` or `[data-theme='dark'] {`). */
function tokens(css: string, selector: string): Tokens {
  const start = css.indexOf(`${selector} {`)
  expect(start, `${selector} block`).toBeGreaterThanOrEqual(0)
  const body = css.slice(start, css.indexOf('}', start))
  const found = new Map<string, string>()
  for (const match of body.matchAll(/--(?:odh-)?([a-z-]+):\s*([^;]+);/g)) found.set(match[1] ?? '', (match[2] ?? '').trim())
  return (name) => {
    const value = found.get(name)
    if (value === undefined) throw new Error(`no --odh-${name} in ${selector}`)
    return value
  }
}

/** Red, green and blue of `#rrggbb`, 0–1. */
function rgb(hex: string): [number, number, number] {
  expect(hex, 'a #rrggbb colour').toMatch(/^#[0-9a-f]{6}$/)
  const n = Number.parseInt(hex.slice(1), 16)
  return [(n >> 16) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255]
}

function luminance(hex: string): number {
  const [r, g, b] = rgb(hex).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)) as [number, number, number]
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

/** WCAG 2.1 contrast ratio. */
function contrast(a: string, b: string): number {
  const hi = Math.max(luminance(a), luminance(b))
  const lo = Math.min(luminance(a), luminance(b))
  return (hi + 0.05) / (lo + 0.05)
}

/** Hue in degrees. */
function hue(hex: string): number {
  const [r, g, b] = rgb(hex)
  const max = Math.max(r, g, b)
  const d = max - Math.min(r, g, b)
  const h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4
  return (h * 60 + 360) % 360
}

const THEMES: Record<'light' | 'dark', Tokens> = {
  light: tokens(appCss, ':root'),
  dark: tokens(appCss, "[data-theme='dark']"),
}

const SURFACES = ['surface', 'surface-raised', 'surface-sunken']
/** Tokens used as text colour (`text-*`) on the page surfaces: AA body text. */
const TEXT = [
  'fg',
  'fg-muted',
  'link',
  'state-running',
  'state-starting',
  'state-crashed',
  'level-debug',
  'level-info',
  'level-warning',
  'level-error',
]
/** Tokens drawn as dots, rings and outlines: AA non-text contrast (3:1). */
const NON_TEXT = ['focus', 'state-running', 'state-starting', 'state-stopped', 'state-crashed', 'state-external']
/** Text token on its own background token. */
const PAIRS: [string, string][] = [
  ['accent-fg', 'accent'],
  ['fg', 'accent-soft'],
  ['fg', 'selection'],
  ['fg', 'row-current'],
  ['match-fg', 'match'],
  ['match-current-fg', 'match-current'],
]

describe.each(Object.entries(THEMES))('%s theme', (_, theme) => {
  it.each(TEXT.flatMap((text) => SURFACES.map((surface) => [text, surface])))(
    '%s text on %s meets AA (4.5:1)',
    (text, surface) => {
      expect(contrast(theme(text), theme(surface))).toBeGreaterThanOrEqual(4.5)
    },
  )

  it.each(NON_TEXT.flatMap((mark) => SURFACES.map((surface) => [mark, surface])))(
    '%s on %s meets non-text AA (3:1)',
    (mark, surface) => {
      expect(contrast(theme(mark), theme(surface))).toBeGreaterThanOrEqual(3)
    },
  )

  it.each(PAIRS)('%s on %s meets AA (4.5:1)', (text, background) => {
    expect(contrast(theme(text), theme(background))).toBeGreaterThanOrEqual(4.5)
  })

  it('uses honey amber as the accent with dark text', () => {
    expect(theme('accent')).toBe('#f5a524')
    expect(luminance(theme('accent-fg'))).toBeLessThan(0.02)
  })

  it('keeps the greys neutral (no tint)', () => {
    for (const name of [...SURFACES, 'fg', 'fg-muted', 'line', 'state-stopped', 'level-debug']) {
      const [r, g, b] = rgb(theme(name))
      expect(r, name).toBe(g)
      expect(g, name).toBe(b)
    }
  })

  it('keeps amber for the accent only: Starting is blue, External cyan, Warning orange', () => {
    expect(hue(theme('state-starting'))).toBeGreaterThan(200)
    expect(hue(theme('state-starting'))).toBeLessThan(240)
    expect(hue(theme('state-external'))).toBeGreaterThan(180)
    expect(hue(theme('state-external'))).toBeLessThan(200)
    expect(hue(theme('level-warning'))).toBeGreaterThan(15)
    expect(hue(theme('level-warning'))).toBeLessThan(32)
  })
})

describe('desktop start page', () => {
  it('uses the UI tokens of each theme', () => {
    const light = tokens(startingCss, ':root')
    const dark = tokens(startingCss, '  :root')
    const pairs: [Tokens, Tokens][] = [
      [light, THEMES.light],
      [dark, THEMES.dark],
    ]
    for (const [page, theme] of pairs) {
      for (const name of ['surface', 'fg', 'fg-muted', 'line', 'accent']) expect(page(name), name).toBe(theme(name))
      expect(page('error')).toBe(theme('level-error'))
    }
  })
})

describe('no Odoo look', () => {
  const files: Record<string, string> = {
    ...import.meta.glob('/public/*.svg', { query: '?raw', import: 'default', eager: true }),
    ...import.meta.glob('../../../assets/logo/*.{svg,md}', { query: '?raw', import: 'default', eager: true }),
    'app.css': appCss,
    'starting.css': startingCss,
  }

  it('finds the logo files', () => {
    expect(Object.keys(files).filter((name) => name.endsWith('.svg')).length).toBeGreaterThanOrEqual(8)
  })

  it.each(Object.keys(files))('%s has no Odoo purple', (name) => {
    expect(files[name]?.toLowerCase()).not.toMatch(/#714b67|purple/)
  })
})
