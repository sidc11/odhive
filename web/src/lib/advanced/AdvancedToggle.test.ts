import { fireEvent, render, screen } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { advancedStore } from '../../test-fixtures'
import AdvancedToggle from './AdvancedToggle.svelte'

describe('AdvancedToggle', () => {
  it('is a switch that flips its section and says what is hidden', async () => {
    const advanced = advancedStore()
    render(AdvancedToggle, { section: 'config', advanced, label: 'Show all options', hint: '2 in use', controls: 'x' })
    const toggle = screen.getByRole('switch', { name: 'Show all options' })
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(toggle).toHaveAttribute('aria-controls', 'x')
    expect(toggle).toHaveAccessibleDescription('2 in use')
    await fireEvent.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect(advanced.shown('config')).toBe(true)
    expect(advanced.shown('settings')).toBe(false)
  })
})
