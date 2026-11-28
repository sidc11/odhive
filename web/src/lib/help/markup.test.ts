import { describe, expect, it } from 'vitest'
import { linkTarget, parseInline } from './markup'

describe('parseInline', () => {
  it('cuts bold, code and links out of plain text', () => {
    expect(parseInline('Press **Start**, run `odhive quit` or see [Logs](/logs).')).toEqual([
      { kind: 'text', text: 'Press ' },
      { kind: 'strong', text: 'Start' },
      { kind: 'text', text: ', run ' },
      { kind: 'code', text: 'odhive quit' },
      { kind: 'text', text: ' or see ' },
      { kind: 'link', text: 'Logs', href: '/logs', target: 'in_app' },
      { kind: 'text', text: '.' },
    ])
  })

  it('leaves text without markup as one piece', () => {
    expect(parseInline('Just words.')).toEqual([{ kind: 'text', text: 'Just words.' }])
    expect(parseInline('')).toEqual([])
  })

  it('keeps HTML as text', () => {
    expect(parseInline('<img src=x onerror=alert(1)> **<b>**')).toEqual([
      { kind: 'text', text: '<img src=x onerror=alert(1)> ' },
      { kind: 'strong', text: '<b>' },
    ])
  })

  it('tells in-app, anchor and external links apart', () => {
    expect(parseInline('[a](#port_taken)')[0]).toMatchObject({ target: 'anchor' })
    expect(parseInline('[a](https://github.com/sidc11/odhive)')[0]).toMatchObject({ target: 'external' })
  })

  it('leaves links that could go somewhere unexpected as text', () => {
    for (const href of ['javascript:alert(1)', '//evil.example', 'http://example.com', 'data:text/html,x', 'mailto:a@b']) {
      expect(linkTarget(href)).toBeNull()
      expect(parseInline(`[x](${href})`)).toEqual([{ kind: 'text', text: `[x](${href})` }])
    }
  })
})
