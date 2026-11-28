import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ADVANCED_KEY, AdvancedStore } from './advanced.svelte'

describe('AdvancedStore', () => {
  beforeEach(() => window.localStorage.clear())
  afterEach(() => vi.restoreAllMocks())

  it('hides every section by default', () => {
    const store = new AdvancedStore()
    expect(store.shown('settings')).toBe(false)
    expect(store.shown('config')).toBe(false)
    expect(store.shown('databases')).toBe(false)
  })

  it('remembers each section on its own', () => {
    const store = new AdvancedStore()
    store.set('config', true)
    store.toggle('databases')
    expect(JSON.parse(window.localStorage.getItem(ADVANCED_KEY) ?? '')).toEqual(['config', 'databases'])

    const again = new AdvancedStore()
    expect(again.shown('config')).toBe(true)
    expect(again.shown('databases')).toBe(true)
    expect(again.shown('settings')).toBe(false)

    again.toggle('config')
    again.set('databases', false)
    expect(window.localStorage.getItem(ADVANCED_KEY)).toBeNull()
    expect(new AdvancedStore().shown('config')).toBe(false)
  })

  it('ignores garbage in storage', () => {
    window.localStorage.setItem(ADVANCED_KEY, '{not json')
    expect(new AdvancedStore().shown('config')).toBe(false)
    window.localStorage.setItem(ADVANCED_KEY, '{"config":true}')
    expect(new AdvancedStore().shown('config')).toBe(false)
    window.localStorage.setItem(ADVANCED_KEY, JSON.stringify(['nope', 7, 'settings', 'settings']))
    const store = new AdvancedStore()
    expect(store.shown('settings')).toBe(true)
    store.set('settings', false)
    expect(store.shown('settings')).toBe(false)
  })

  it('still switches when storage is blocked', () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('blocked')
    })
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('blocked')
    })
    const store = new AdvancedStore()
    expect(store.shown('databases')).toBe(false)
    store.toggle('databases')
    expect(store.shown('databases')).toBe(true)
  })
})
