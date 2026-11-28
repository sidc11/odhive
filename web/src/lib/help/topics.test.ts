import { describe, expect, it } from 'vitest'
import { parseRoute } from '../router.svelte'
import { parseInline } from './markup'
import {
  HELP_GROUPS,
  HELP_TOPIC_IDS,
  HELP_TOPICS,
  PROBLEM_HELP,
  PROBLEM_ORDER,
  SCREENSHOT_SIZE,
  type Block,
} from './topics'

function texts(block: Block): string[] {
  switch (block.kind) {
    case 'p':
    case 'tip':
      return [block.text]
    case 'steps':
    case 'list':
      return block.items
    case 'image':
      return [block.alt]
    default:
      return []
  }
}

const allText = HELP_TOPICS.flatMap((topic) =>
  topic.sections.flatMap((section) => section.blocks.flatMap(texts).map((text) => ({ topic, section, text }))),
)

describe('help topics', () => {
  it('has one topic per id, in that order, each in a known group', () => {
    expect(HELP_TOPICS.map((topic) => topic.id)).toEqual([...HELP_TOPIC_IDS])
    for (const topic of HELP_TOPICS) expect(HELP_GROUPS).toContain(topic.group)
  })

  it('gives every section an anchor that is unique on its page', () => {
    for (const topic of HELP_TOPICS) {
      const ids = topic.sections.map((section) => section.id)
      expect(new Set(ids).size).toBe(ids.length)
      for (const id of ids) expect(id).toMatch(/^[a-z0-9_-]+$/)
    }
  })

  it('lists every known problem on the troubleshooting page, once', () => {
    expect([...PROBLEM_ORDER].sort()).toEqual(Object.keys(PROBLEM_HELP).sort())
    const troubleshooting = HELP_TOPICS.find((topic) => topic.id === 'troubleshooting')
    expect(troubleshooting?.sections.map((section) => section.id)).toEqual([...PROBLEM_ORDER, 'other'])
  })

  it('only links where a link can go: an app page, this page or https', () => {
    for (const { topic, text } of allText) {
      const links = parseInline(text).filter((part) => part.kind === 'link')
      // A "[label](href)" the parser refused would show as text.
      expect(links.length, text).toBe(text.match(/\]\(/g)?.length ?? 0)
      for (const link of links) {
        if (link.target === 'in_app') {
          const [path = ''] = link.href.split('#')
          expect(parseRoute(path).name, link.href).not.toBe('not_found')
        } else if (link.target === 'anchor') {
          expect(topic.sections.map((section) => section.id)).toContain(link.href.slice(1))
        }
      }
    }
  })

  it('leaves no markup unclosed', () => {
    for (const { text } of allText) {
      const plain = parseInline(text)
        .filter((part) => part.kind === 'text')
        .map((part) => part.text)
        .join('')
      expect(plain, text).not.toMatch(/\*\*|`/)
    }
  })

  // The bundled screenshots as data: URLs, keyed by file name.
  const pngs = Object.fromEntries(
    Object.entries(
      import.meta.glob<string>('../../../public/help/*.png', { eager: true, query: '?inline', import: 'default' }),
    ).map(([path, url]) => [path.split('/').pop(), url]),
  )

  it('bundles both themes of every screenshot, at the size it says, and nothing else', () => {
    const images = HELP_TOPICS.flatMap((topic) =>
      topic.sections.flatMap((section) => section.blocks.filter((block) => block.kind === 'image')),
    )
    expect(images.length).toBeGreaterThan(0)
    for (const { name, alt, width, height } of images) {
      expect(name).toMatch(/^[a-z0-9-]+$/)
      expect(alt.length, name).toBeGreaterThan(20)
      expect({ width, height }).toEqual(SCREENSHOT_SIZE)
      for (const theme of ['light', 'dark']) {
        const file = `${name}-${theme}.png`
        const url = pngs[file]
        expect(url, file).toMatch(/^data:image\/png;base64,/)
        const bytes = Uint8Array.from(atob(url?.split(',')[1] ?? ''), (c) => c.charCodeAt(0))
        // PNG signature, then the IHDR chunk: width and height, big-endian.
        const view = new DataView(bytes.buffer)
        expect(String.fromCharCode(...bytes.subarray(1, 4)), file).toBe('PNG')
        expect({ width: view.getUint32(16), height: view.getUint32(20) }, file).toEqual(SCREENSHOT_SIZE)
      }
    }
    const used = images.flatMap(({ name }) => [`${name}-light.png`, `${name}-dark.png`])
    expect(Object.keys(pngs).sort()).toEqual(used.sort())
  })
})
