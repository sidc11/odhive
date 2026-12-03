// "Advanced" switch per section: technical options stay hidden until the
// user asks for them, and the choice is remembered in this browser.

export const ADVANCED_SECTIONS = ['dashboard', 'settings', 'config', 'databases', 'wizard', 'logs', 'modules'] as const
export type AdvancedSection = (typeof ADVANCED_SECTIONS)[number]

export const ADVANCED_KEY = 'odhive.advanced'

function isSection(value: unknown): value is AdvancedSection {
  return typeof value === 'string' && (ADVANCED_SECTIONS as readonly string[]).includes(value)
}

/** Sections saved as shown; anything else in storage is ignored. */
function readShown(): AdvancedSection[] {
  try {
    const raw = window.localStorage.getItem(ADVANCED_KEY)
    if (raw === null) return []
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return [...new Set(parsed.filter(isSection))]
  } catch {
    return []
  }
}

export class AdvancedStore {
  private shownSections = $state<AdvancedSection[]>([])

  constructor() {
    this.shownSections = readShown()
  }

  /** Whether the advanced options of `section` are shown. */
  shown(section: AdvancedSection): boolean {
    return this.shownSections.includes(section)
  }

  set(section: AdvancedSection, shown: boolean): void {
    if (shown === this.shown(section)) return
    this.shownSections = shown
      ? [...this.shownSections, section]
      : this.shownSections.filter((s) => s !== section)
    try {
      if (this.shownSections.length === 0) window.localStorage.removeItem(ADVANCED_KEY)
      else window.localStorage.setItem(ADVANCED_KEY, JSON.stringify(this.shownSections))
    } catch {
      // Not saved; the choice still holds for this page.
    }
  }

  toggle(section: AdvancedSection): void {
    this.set(section, !this.shown(section))
  }
}

export const advanced = new AdvancedStore()
