import { fireEvent, render, screen, waitFor } from '@testing-library/svelte'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { PostgresLog } from '../api'
import { advanced } from '../advanced/advanced.svelte'
import LogPanel from './LogPanel.svelte'
import { StreamPool } from './pool'
import { FakeConnection, msg, record } from './test-fixtures'

function pgLog(extra: Partial<PostgresLog> = {}): PostgresLog {
  return {
    source: 'file',
    unit: null,
    container: null,
    path: '/var/log/postgresql/postgresql-18-main.log',
    configured: null,
    found: ['/var/log/postgresql/postgresql-18-main.log'],
    status: 'ok',
    message: null,
    hint: null,
    stream: 1,
    records: [],
    skipped: 0,
    next: 1,
    ...extra,
  }
}

function setup(answer: PostgresLog) {
  const connection = new FakeConnection()
  const pool = new StreamPool(connection)
  const postgresLog = vi.fn(() => Promise.resolve(answer))
  const api = { postgresLog, openFile: vi.fn() }
  render(LogPanel, { project: 'shop', instance: 'main', pool, api, interval: 60_000 })
  const scroller = screen.getByRole('region', { name: 'Log of shop/main' })
  return { connection, postgresLog, scroller }
}

const texts = (scroller: HTMLElement): string[] =>
  [...scroller.querySelectorAll('[data-row-id]')].map((row) => {
    const origin = row.getAttribute('data-origin')
    const message = row.textContent?.split(': ').slice(1).join(': ') ?? ''
    return origin ? `${origin}:${message}` : message
  })

// These tests use the filter chips: keep the Filter row open.
beforeEach(() => advanced.set('logs', true))

describe('LogPanel', () => {
  it('merges the PostgreSQL log in by time while its chip is on', async () => {
    const pg = [
      record(1, 'checkpoint starting: time', { logger: 'postgresql', timestamp: '2026-11-24T09:00:01.000Z' }),
      record(2, 'duration: 812 ms', { level: 'warning', logger: 'postgresql', timestamp: '2026-11-24T09:00:03.000Z' }),
    ]
    const { connection, postgresLog, scroller } = setup(pgLog({ records: pg, next: 3 }))
    connection.receive(msg.subscribed(1))
    connection.receive(
      msg.logs([
        record(1, 'Modules loaded.', { timestamp: '2026-11-24T09:00:02.000Z' }),
        record(2, 'HTTP service running', { timestamp: '2026-11-24T09:00:04.000Z' }),
      ]),
    )
    await waitFor(() => expect(texts(scroller)).toEqual(['Modules loaded.', 'HTTP service running']))
    expect(postgresLog).not.toHaveBeenCalled()

    const chip = screen.getByRole('button', { name: 'PostgreSQL' })
    expect(chip).toHaveAttribute('aria-pressed', 'false')
    await fireEvent.click(chip)
    expect(chip).toHaveAttribute('aria-pressed', 'true')
    await waitFor(() =>
      expect(texts(scroller)).toEqual([
        'postgres:checkpoint starting: time',
        'Modules loaded.',
        'postgres:duration: 812 ms',
        'HTTP service running',
      ]),
    )
    expect(postgresLog).toHaveBeenCalledWith('shop', { limit: 1000 })

    // Level chips apply to it too.
    await fireEvent.click(screen.getByRole('button', { name: 'WARN' }))
    await waitFor(() => expect(texts(scroller)).not.toContain('postgres:duration: 812 ms'))
    await fireEvent.click(screen.getByRole('button', { name: 'WARN' }))

    await fireEvent.click(chip)
    await waitFor(() => expect(texts(scroller)).toEqual(['Modules loaded.', 'HTTP service running']))
  })

  it('says why the PostgreSQL log is empty', async () => {
    const { connection } = setup(
      pgLog({ status: 'not_found', path: null, found: [], message: 'No PostgreSQL log found.', hint: 'Choose its file.' }),
    )
    connection.receive(msg.subscribed(1))
    await fireEvent.click(screen.getByRole('button', { name: 'PostgreSQL' }))
    expect(await screen.findByTestId('log-notice')).toHaveTextContent('PostgreSQL log: No PostgreSQL log found. Choose its file.')
    await fireEvent.click(screen.getByRole('button', { name: 'PostgreSQL' }))
    await waitFor(() => expect(screen.queryByTestId('log-notice')).toBeNull())
  })
})
