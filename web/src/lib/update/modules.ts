// The "Update module" field: comma-separated technical names, suggestions
// from the project's modules, and the last choice per Odoo server.
import type { ModuleEntry } from '../api'

/** Same rule as the server (core `db::is_module_name`). */
const MODULE = /^[a-z0-9_]{1,128}$/
export const MAX_UPDATE_MODULES = 50
const MAX_SUGGESTIONS = 8
const STORAGE_PREFIX = 'odhive.update.'

/** Names in `text`, split on commas and spaces, without duplicates. */
export function parseModules(text: string): string[] {
  return [...new Set(text.split(/[\s,]+/).filter(Boolean))]
}

/** Why `names` can't be updated, or `null`. `known` = null while the list loads. */
export function modulesProblem(names: readonly string[], known: readonly ModuleEntry[] | null): string | null {
  if (names.length === 0) return 'Enter at least one module.'
  if (names.length > MAX_UPDATE_MODULES) return `At most ${MAX_UPDATE_MODULES} modules at once.`
  const bad = names.find((n) => !MODULE.test(n))
  if (bad !== undefined) return `${bad} is not a module name: lowercase letters, digits and _ only.`
  if (known) {
    const unknown = names.filter((n) => n !== 'all' && !known.some((k) => k.name === n))
    if (unknown.length > 0) {
      return `No module named ${unknown.join(', ')} in this project's module folders or in Odoo.`
    }
  }
  return null
}

/** The name being typed: after the last comma or space. */
function lastWord(text: string): string {
  return /[^\s,]*$/.exec(text)?.[0] ?? ''
}

/**
 * Modules to offer for what is being typed: names starting with it first,
 * then containing it; the project's own modules first. With nothing typed,
 * only the project's own modules. Names already chosen are left out.
 */
export function suggestions(text: string, known: readonly ModuleEntry[]): ModuleEntry[] {
  const word = lastWord(text)
  const chosen = new Set(parseModules(text.slice(0, text.length - word.length)))
  const open = known.filter((m) => !chosen.has(m.name) && m.name !== word)
  if (word === '') return open.filter((m) => m.custom).slice(0, MAX_SUGGESTIONS)
  const starts = open.filter((m) => m.name.startsWith(word))
  const contains = open.filter((m) => !m.name.startsWith(word) && m.name.includes(word))
  return [...starts, ...contains].slice(0, MAX_SUGGESTIONS)
}

/** `text` with the word being typed replaced by `name`, ready for the next. */
export function pickSuggestion(text: string, name: string): string {
  const word = lastWord(text)
  return `${text.slice(0, text.length - word.length)}${name}, `
}

function key(project: string, instance: string): string {
  return `${STORAGE_PREFIX}${project}/${instance}`
}

/** The modules last updated on this Odoo server, as typed. */
export function rememberedModules(project: string, instance: string): string {
  try {
    const saved = window.localStorage.getItem(key(project, instance))
    return saved !== null && saved.length <= 4096 ? saved : ''
  } catch {
    return ''
  }
}

export function rememberModules(project: string, instance: string, text: string): void {
  try {
    window.localStorage.setItem(key(project, instance), parseModules(text).join(', '))
  } catch {
    // Not remembered; nothing else depends on it.
  }
}
