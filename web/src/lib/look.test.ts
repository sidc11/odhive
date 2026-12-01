import { describe, expect, it } from 'vitest'
import appCss from '../app.css?raw'
import mainTs from '../main.ts?raw'
import indexHtml from '../../index.html?raw'
import { WEB_PARTS } from './help/about'

// The UI refresh rules (13.12), checked on the component sources.
const components = import.meta.glob<string>('../**/*.svelte', { query: '?raw', import: 'default', eager: true })

/** Files whose elements float above the page: the only ones with a shadow. */
const FLOATING = new Set([
  './shell/Modal.svelte',
  './shell/Toaster.svelte',
  './shell/AppShell.svelte', // navigation drawer on small screens
  './palette/CommandPalette.svelte',
  './dashboard/MoreMenu.svelte',
  './settings/SettingsDrawer.svelte',
  './logs/LogToolbar.svelte', // columns popover
  './logs/LogView.svelte', // "jump to latest" button over the log
])

/** Tailwind classes in a source, split on whitespace and quotes. */
function classes(source: string): string[] {
  return source.split(/[\s"'`{}]+/).filter((word) => /^[a-z-:[\]/.0-9]+$/.test(word))
}

describe('UI look', () => {
  it('finds the components', () => {
    expect(Object.keys(components).length).toBeGreaterThan(40)
  })

  it.each(Object.entries(components))('%s keeps to 6–8 px radii', (_path, source) => {
    const radii = classes(source)
      .map((word) => word.split(':').pop() ?? '')
      .filter((word) => /^rounded(-|$)/.test(word))
    for (const radius of radii) expect(radius).toMatch(/^rounded-(md|lg|full|[lrtb]-(md|lg|none)|none)$/)
  })

  it.each(Object.entries(components))('%s has a shadow only when it floats', (path, source) => {
    const shadows = classes(source).filter((word) => /(^|:)shadow(-|$)/.test(word))
    if (!FLOATING.has(path)) expect(shadows).toEqual([])
    else for (const shadow of shadows) expect(shadow).toMatch(/^shadow-(lg|xl)$/)
  })

  it('the radius and shadow scale is defined once in the theme', () => {
    expect(appCss).toMatch(/--radius-md:\s*0\.375rem/)
    expect(appCss).toMatch(/--radius-lg:\s*0\.5rem/)
    expect(appCss).toMatch(/--shadow-lg:/)
    expect(appCss).toMatch(/--shadow-xl:/)
  })

  it('text is set in the bundled Inter, never from a font CDN', () => {
    expect(appCss).toMatch(/--font-sans:\s*'Inter Variable'/)
    expect(mainTs).toContain("import '@fontsource-variable/inter'")
    for (const source of [appCss, mainTs, indexHtml, ...Object.values(components)]) {
      expect(source).not.toMatch(/fonts\.(googleapis|gstatic)\.com|fonts\.bunny\.net|use\.typekit|@import\s+url\(\s*['"]?https?:/)
    }
  })

  it('the About page names the bundled typeface and its license', () => {
    expect(WEB_PARTS).toContainEqual(expect.objectContaining({ name: expect.stringMatching(/^Inter/), license: 'OFL-1.1' }))
  })

  it('the side and top bars sit on the page colour, not a raised panel', () => {
    const shell = components['./shell/AppShell.svelte'] ?? ''
    const top = components['./shell/TopBar.svelte'] ?? ''
    expect(shell).toMatch(/<aside\s+class="[^"]*\bbg-surface\b(?!-)/)
    expect(top).toMatch(/<header class="[^"]*\bbg-surface\/90\b/)
    const side = components['./shell/Sidebar.svelte'] ?? ''
    // The accent stays for buttons, focus and selection: the current page is a quiet grey.
    expect(side).not.toContain('bg-accent')
  })
})
