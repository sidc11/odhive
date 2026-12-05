import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it, vi } from 'vitest'
import type { PostgresActivity } from '../api'
import ActivityPanel from './ActivityPanel.svelte'
import { activity, session } from './activity-fixtures'

function setup(answer: PostgresActivity | Error) {
  const api = {
    postgresActivity: vi.fn(() => (answer instanceof Error ? Promise.reject(answer) : Promise.resolve(answer))),
  }
  render(ActivityPanel, { project: 'shop', api, interval: 60_000 })
  return api
}

/** The `i`th connection shown. */
function row(i: number): HTMLElement {
  const found = screen.getAllByTestId('activity-session')[i]
  if (!found) throw new Error(`no row ${i}`)
  return found
}

describe('ActivityPanel', () => {
  it('shows running queries, locks and long ones, idle connections on request', async () => {
    const api = setup(
      activity([
        session({ pid: 11, state: 'active', query: 'SELECT pg_sleep(60)', query_ms: 65_000, long: true, instances: ['main'] }),
        session({ pid: 12, state: 'active', query: 'UPDATE t SET x = 1', waiting_on_lock: true, wait_event_type: 'Lock', blocked_by: [13] }),
        session({ pid: 13, state: 'idle in transaction', transaction_ms: 2000, query: 'UPDATE t SET x = 2' }),
        session({ pid: 14, state: 'idle', query: 'SELECT 42' }),
        session({ pid: 15, state: 'idle', hidden: true, query: null }),
      ]),
    )
    expect(await screen.findByTestId('activity-summary')).toHaveTextContent(
      '2 running · 1 in transaction · 2 idle · 1 waiting for a lock · 1 long (over 5.0 s)',
    )
    expect(api.postgresActivity).toHaveBeenCalledWith('shop')
    let rows = screen.getAllByTestId('activity-session')
    expect(rows).toHaveLength(3)
    expect(rows[0]).toHaveAttribute('data-long', 'true')
    expect(within(row(0)).getByText('Long')).toBeInTheDocument()
    expect(within(row(0)).getByText('1m 05s')).toBeInTheDocument()
    expect(within(row(0)).getByText('instance main')).toBeInTheDocument()
    expect(within(row(1)).getByText('Waiting for a lock held by PID 13')).toBeInTheDocument()
    expect(within(row(2)).getByText('In transaction')).toBeInTheDocument()

    await fireEvent.click(screen.getByLabelText('Show idle connections'))
    rows = screen.getAllByTestId('activity-session')
    expect(rows).toHaveLength(5)
    expect(within(row(4)).getByText('Another role’s connection; its query is not shown.')).toBeInTheDocument()
  })

  it('shows query text as text, never as markup', async () => {
    setup(activity([session({ state: 'active', query: "SELECT '<img src=x onerror=alert(1)>'" })]))
    await screen.findAllByTestId('activity-session')
    expect(row(0).querySelector('img')).toBeNull()
    expect(within(row(0)).getAllByText("SELECT '<img src=x onerror=alert(1)>'").length).toBeGreaterThan(0)
  })

  it('explains a server it cannot use and a failed read', async () => {
    setup(
      activity([], {
        databases: [],
        error: {
          id: 'postgresql',
          status: 'error',
          summary: 'PostgreSQL is not running',
          details: ['nothing listens on 127.0.0.1:5432'],
          fix: { text: 'Start the PostgreSQL server.', commands: [] },
          container_options: [],
        },
      }),
    )
    expect(await screen.findByText('PostgreSQL is not running')).toBeInTheDocument()
    expect(screen.getByText('nothing listens on 127.0.0.1:5432')).toBeInTheDocument()
    expect(screen.getByText('Start the PostgreSQL server.')).toBeInTheDocument()
  })

  it('says when nothing runs and pauses on request', async () => {
    const api = setup(activity([session({ state: 'idle' })]))
    expect(await screen.findByText('Nothing running right now.')).toBeInTheDocument()
    const pause = screen.getByRole('button', { name: 'Pause' })
    await fireEvent.click(pause)
    expect(screen.getByRole('button', { name: 'Resume' })).toHaveAttribute('aria-pressed', 'true')
    expect(api.postgresActivity).toHaveBeenCalledTimes(1)
  })

  it('reports a read that failed', async () => {
    setup(new Error('Network down'))
    expect(await screen.findByRole('alert')).toHaveTextContent("Couldn't read the activity: Network down")
  })
})
