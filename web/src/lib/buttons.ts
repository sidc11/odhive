/** The hover background of the plain (outline) buttons. */
const OUTLINE_HOVER = 'hover:bg-surface-sunken'

/**
 * A filled variant (`colors`: border, background, text) of a plain button's
 * classes. The plain hover background is dropped: with two `hover:bg-*`
 * classes on one element the one later in the generated CSS wins, not the
 * one written last, and `hover:bg-surface-sunken` comes after `bg-accent`
 * (white text on a light grey while the pointer is over it).
 */
export function filled(button: string, colors: string): string {
  const kept = button.split(/\s+/).filter((name) => name !== '' && name !== OUTLINE_HOVER)
  return [...kept, ...colors.split(/\s+/).filter((name) => name !== '')].join(' ')
}
