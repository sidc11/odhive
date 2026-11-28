// A tiny inline markup for the bundled help text: **bold**, `code` and
// [label](href). It is cut into tokens that components render as text, so
// nothing in the help is ever parsed as HTML.

export type Inline =
  | { kind: 'text'; text: string }
  | { kind: 'strong'; text: string }
  | { kind: 'code'; text: string }
  /** `in_app` goes through the router, `anchor` scrolls this page, `external` opens a new tab. */
  | { kind: 'link'; text: string; href: string; target: LinkTarget }

export type LinkTarget = 'in_app' | 'anchor' | 'external'

const TOKEN = /\*\*([^*]+)\*\*|`([^`]+)`|\[([^\]]+)\]\(([^)\s]+)\)/g

/** Where a link goes; `null` for anything but an app path, `#id` or https. */
export function linkTarget(href: string): LinkTarget | null {
  if (/^#[a-z0-9_-]+$/.test(href)) return 'anchor'
  // "//host" would leave the app.
  if (href.startsWith('/') && !href.startsWith('//')) return 'in_app'
  if (/^https:\/\/[a-z0-9.-]+(\/\S*)?$/i.test(href)) return 'external'
  return null
}

export function parseInline(source: string): Inline[] {
  const out: Inline[] = []
  const push = (text: string) => {
    if (text === '') return
    const last = out[out.length - 1]
    if (last?.kind === 'text') last.text += text
    else out.push({ kind: 'text', text })
  }
  let at = 0
  for (const match of source.matchAll(TOKEN)) {
    push(source.slice(at, match.index))
    at = match.index + match[0].length
    const [whole, strong, code, label, href] = match
    if (strong !== undefined) out.push({ kind: 'strong', text: strong })
    else if (code !== undefined) out.push({ kind: 'code', text: code })
    else if (label !== undefined && href !== undefined) {
      const target = linkTarget(href)
      // A link that could go somewhere unexpected stays plain text.
      if (target === null) push(whole)
      else out.push({ kind: 'link', text: label, href, target })
    }
  }
  push(source.slice(at))
  return out
}
