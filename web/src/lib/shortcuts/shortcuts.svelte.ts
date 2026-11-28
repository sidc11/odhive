// The keyboard shortcuts the UI answers to, listed by the "?" dialog. Keep
// this in step with the handlers (palette, log search, menus, dialogs).

export interface Shortcut {
  /** Keys pressed together, e.g. ['Ctrl', 'K']; one entry per way to press it. */
  keys: string[][]
  does: string
}

export interface ShortcutGroup {
  title: string
  shortcuts: Shortcut[]
}

/** The shortcut list, with the modifier written as this machine does. */
export function shortcutGroups(platform = navigator.userAgent): ShortcutGroup[] {
  const mod = /Mac|iPhone|iPad/.test(platform) ? '⌘' : 'Ctrl'
  return [
    {
      title: 'Everywhere',
      shortcuts: [
        { keys: [[mod, 'K']], does: 'Open the command palette' },
        { keys: [['?']], does: 'Show this list' },
        { keys: [['Esc']], does: 'Close a dialog or menu' },
      ],
    },
    {
      title: 'Command palette',
      shortcuts: [
        { keys: [['↑'], ['↓']], does: 'Move through the list' },
        { keys: [['Page Up'], ['Page Down']], does: 'Move eight at a time' },
        { keys: [['Enter']], does: 'Run the highlighted command' },
      ],
    },
    {
      title: 'Logs',
      shortcuts: [
        { keys: [[mod, 'F']], does: 'Search the log' },
        { keys: [['Enter']], does: 'Next match' },
        { keys: [['Shift', 'Enter']], does: 'Previous match' },
        { keys: [['Esc']], does: 'Clear the search' },
      ],
    },
    {
      title: 'Menus',
      shortcuts: [
        { keys: [['↑'], ['↓']], does: 'Move between items' },
        { keys: [['Home'], ['End']], does: 'First or last item' },
      ],
    },
  ]
}

/**
 * "?" with no Ctrl, Cmd or Alt, typed outside a text field and with no
 * dialog open (a dialog keeps its own keys).
 */
export function isHelpShortcut(event: KeyboardEvent): boolean {
  if (event.key !== '?' || event.ctrlKey || event.metaKey || event.altKey || event.defaultPrevented) return false
  if (isTyping(event.target)) return false
  return document.querySelector('[aria-modal="true"]') === null
}

/** Inputs that take no text, so "?" there is a shortcut. */
const NOT_TEXT = new Set(['checkbox', 'radio', 'button', 'submit', 'reset', 'range', 'color', 'file'])

function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  if (target.isContentEditable) return true
  if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) return true
  return target instanceof HTMLInputElement && !NOT_TEXT.has(target.type)
}

/** Whether the shortcuts dialog is open. */
export class ShortcutsStore {
  open = $state(false)

  show(): void {
    this.open = true
  }

  hide(): void {
    this.open = false
  }
}
