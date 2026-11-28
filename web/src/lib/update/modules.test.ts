import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ModuleEntry } from '../api'
import { modulesProblem, parseModules, pickSuggestion, rememberedModules, rememberModules, suggestions } from './modules'

const KNOWN: ModuleEntry[] = [
  { name: 'shop_sale', custom: true },
  { name: 'shop_stock', custom: true },
  { name: 'sale', custom: false },
  { name: 'sale_stock', custom: false },
  { name: 'stock', custom: false },
]

describe('update module helpers', () => {
  beforeEach(() => window.localStorage.clear())
  afterEach(() => vi.restoreAllMocks())

  it('reads names separated by commas or spaces, once each', () => {
    expect(parseModules(' sale, stock  sale,,')).toEqual(['sale', 'stock'])
    expect(parseModules('')).toEqual([])
  })

  it('says what is wrong in plain words', () => {
    expect(modulesProblem([], KNOWN)).toBe('Enter at least one module.')
    expect(modulesProblem(['Sale'], KNOWN)).toMatch(/^Sale is not a module name/)
    expect(modulesProblem(['--init=base'], KNOWN)).toMatch(/is not a module name/)
    expect(modulesProblem(['sale', 'nope'], KNOWN)).toBe("No module named nope in this project's module folders or in Odoo.")
    // While the list loads, only the form is checked; `all` is always fine.
    expect(modulesProblem(['nope'], null)).toBeNull()
    expect(modulesProblem(['all'], KNOWN)).toBeNull()
    expect(modulesProblem(Array.from({ length: 51 }, (_, i) => `m${i}`), null)).toBe('At most 50 modules at once.')
  })

  it("offers the project's own modules, then matches of the word being typed", () => {
    expect(suggestions('', KNOWN).map((m) => m.name)).toEqual(['shop_sale', 'shop_stock'])
    expect(suggestions('shop_sale, ', KNOWN).map((m) => m.name)).toEqual(['shop_stock'])
    expect(suggestions('sto', KNOWN).map((m) => m.name)).toEqual(['stock', 'shop_stock', 'sale_stock'])
    expect(suggestions('stock, sa', KNOWN).map((m) => m.name)).toEqual(['sale', 'sale_stock', 'shop_sale'])
    expect(suggestions('sale', KNOWN).map((m) => m.name)).toEqual(['sale_stock', 'shop_sale'])
  })

  it('replaces the word being typed with the picked name', () => {
    expect(pickSuggestion('sale, sto', 'stock')).toBe('sale, stock, ')
    expect(pickSuggestion('', 'shop_sale')).toBe('shop_sale, ')
  })

  it('remembers the last choice per Odoo server, and survives blocked storage', () => {
    rememberModules('shop', 'main', 'sale  stock,')
    expect(rememberedModules('shop', 'main')).toBe('sale, stock')
    expect(rememberedModules('shop', 'test')).toBe('')
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('blocked')
    })
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('blocked')
    })
    expect(rememberedModules('shop', 'main')).toBe('')
    rememberModules('shop', 'main', 'x')
  })
})
