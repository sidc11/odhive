import { render, screen } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import Skeleton from './Skeleton.svelte'

describe('Skeleton', () => {
  it('says what is loading once and hides the shapes from screen readers', () => {
    render(Skeleton, { label: 'Loading databases…', shape: 'rows', count: 4 })
    const status = screen.getByRole('status')
    expect(status).toHaveTextContent('Loading databases…')
    const shapes = status.querySelector('[aria-hidden="true"]')
    expect(shapes?.children).toHaveLength(4)
  })

  it.each(['cards', 'rows', 'lines'] as const)('draws %s, pulsing only without reduced motion', (shape) => {
    const { container } = render(Skeleton, { label: 'Loading…', shape, count: 2 })
    const bars = container.querySelectorAll('.bg-surface-sunken')
    expect(bars.length).toBeGreaterThan(0)
    for (const bar of bars) {
      expect(bar.className).toContain('motion-safe:animate-pulse')
      expect(bar.className.split(' ')).not.toContain('animate-pulse')
    }
  })

  it('takes extra classes for spacing', () => {
    render(Skeleton, { label: 'Loading…', class: 'mt-6' })
    expect(screen.getByTestId('skeleton')).toHaveClass('mt-6')
  })
})
