import { describe, expect, it } from 'vitest'
import { defaultDb, serverBody, serverDbProblem, serverNameProblem } from './server'

describe('new Odoo server checks', () => {
  it('names follow the server rules and are unique in the project', () => {
    expect(serverNameProblem('', ['main'])).toBe('Enter a name.')
    expect(serverNameProblem('Test', ['main'])).toMatch(/lowercase letters/)
    expect(serverNameProblem('-x', ['main'])).toMatch(/lowercase letters/)
    expect(serverNameProblem('main', ['main'])).toBe('This project has an Odoo server named “main” already.')
    expect(serverNameProblem('test_2', ['main'])).toBeNull()
  })

  it('the database, typed or derived, must not be one another server uses', () => {
    expect(defaultDb('shop', 'test')).toBe('shop_test')
    expect(serverDbProblem('shop', { id: 'test', db: '', port: '' }, ['shop_main'])).toBeNull()
    expect(serverDbProblem('shop', { id: 'main2', db: 'shop_main', port: '' }, ['shop_main'])).toMatch(/uses “shop_main”/)
    expect(serverDbProblem('shop', { id: 'test', db: '', port: '' }, ['shop_test'])).toMatch(/uses “shop_test”/)
    expect(serverDbProblem('shop', { id: 'test', db: 'a b', port: '' }, [])).toMatch(/^Use letters/)
  })

  it('leaves empty fields out of the request', () => {
    expect(serverBody({ id: 'test', db: '', port: '' })).toEqual({ id: 'test' })
    expect(serverBody({ id: 'test', db: 'demo', port: '8070' })).toEqual({ id: 'test', db: 'demo', http_port: 8070 })
  })
})
