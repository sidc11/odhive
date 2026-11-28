import { afterEach, describe, expect, it } from 'vitest'
import { isHelpShortcut, shortcutGroups, ShortcutsStore } from './shortcuts.svelte'

afterEach(() => {
  document.body.innerHTML = ''
})

/** The event as a window listener sees it after `target` got "?" (or `init`). */
function press(target: EventTarget, init: KeyboardEventInit = {}): KeyboardEvent {
  let seen: KeyboardEvent | null = null
  const listener = (event: KeyboardEvent): void => {
    seen = event
  }
  window.addEventListener('keydown', listener)
  target.dispatchEvent(new KeyboardEvent('keydown', { key: '?', bubbles: true, ...init }))
  window.removeEventListener('keydown', listener)
  if (!seen) throw new Error('no event')
  return seen
}

function element<T extends HTMLElement>(tag: string, setup: (node: T) => void = () => {}): T {
  const node = document.createElement(tag) as T
  setup(node)
  document.body.append(node)
  return node
}

const input = (type: string): HTMLInputElement =>
  element<HTMLInputElement>('input', (node) => {
    node.type = type
  })

describe('isHelpShortcut', () => {
  it('takes a plain "?" on the page', () => {
    expect(isHelpShortcut(press(document.body))).toBe(true)
    expect(isHelpShortcut(press(element('button')))).toBe(true)
    expect(isHelpShortcut(press(input('checkbox')))).toBe(true)
  })

  it('skips other keys and modifiers', () => {
    expect(isHelpShortcut(press(document.body, { key: '/' }))).toBe(false)
    expect(isHelpShortcut(press(document.body, { ctrlKey: true }))).toBe(false)
    expect(isHelpShortcut(press(document.body, { metaKey: true }))).toBe(false)
    expect(isHelpShortcut(press(document.body, { altKey: true }))).toBe(false)
  })

  it('leaves "?" to text fields', () => {
    expect(isHelpShortcut(press(input('text')))).toBe(false)
    expect(isHelpShortcut(press(input('search')))).toBe(false)
    expect(isHelpShortcut(press(element('textarea')))).toBe(false)
    expect(isHelpShortcut(press(element('select')))).toBe(false)
    const editable = element('div')
    // jsdom has no isContentEditable; set what a browser reports.
    Object.defineProperty(editable, 'isContentEditable', { value: true })
    expect(isHelpShortcut(press(editable))).toBe(false)
  })

  it('stays out while a dialog is open', () => {
    element('div', (node) => node.setAttribute('aria-modal', 'true'))
    expect(isHelpShortcut(press(document.body))).toBe(false)
  })
})

describe('shortcutGroups', () => {
  const keysOf = (platform: string): string[] =>
    shortcutGroups(platform).flatMap((group) =>
      group.shortcuts.flatMap((shortcut) => shortcut.keys.map((combo) => combo.join('+'))),
    )

  it('writes the modifier as the platform does', () => {
    expect(keysOf('Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)')).toContain('⌘+K')
    expect(keysOf('Mozilla/5.0 (X11; Linux x86_64)')).toContain('Ctrl+K')
    expect(keysOf('Mozilla/5.0 (X11; Linux x86_64)')).not.toContain('⌘+K')
  })

  it('names each group once and each action once per group', () => {
    const groups = shortcutGroups('Linux')
    expect(groups.map((group) => group.title)).toEqual(['Everywhere', 'Command palette', 'Logs', 'Menus'])
    for (const group of groups) {
      const does = group.shortcuts.map((shortcut) => shortcut.does)
      expect(new Set(does).size).toBe(does.length)
    }
  })
})

describe('ShortcutsStore', () => {
  it('opens and closes', () => {
    const store = new ShortcutsStore()
    store.show()
    expect(store.open).toBe(true)
    store.hide()
    expect(store.open).toBe(false)
  })
})
