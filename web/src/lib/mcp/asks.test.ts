import { fireEvent, render, screen, waitFor } from '@testing-library/svelte'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { McpAsk } from '../api'
import { ApiClient } from '../api/client'
import { ToastStore } from '../toasts.svelte'
import { routedFetch } from '../../test-fixtures'
import AskDialog from './AskDialog.svelte'
import { ASKS_POLL_MS, ASKS_TICK_MS, AsksStore } from './asks.svelte'

const A = 'a'.repeat(32)
const B = 'b'.repeat(32)

function ask(id: string, extra: Partial<McpAsk> = {}): McpAsk {
  return {
    id,
    client: 'claude-code',
    tool: 'start_instance',
    title: 'Start an instance',
    level: 'run',
    deletes: false,
    details: [
      { name: 'project', value: 'shop' },
      { name: 'instance', value: 'main' },
    ],
    state: 'waiting',
    expires_in_secs: 120,
    ...extra,
  }
}

function setup(routes: Record<string, [number, unknown?]>) {
  const { fetcher, calls } = routedFetch(routes)
  const toasts = new ToastStore()
  const store = new AsksStore(new ApiClient(fetcher), toasts)
  return { store, calls, toasts }
}

describe('AsksStore', () => {
  afterEach(() => vi.useRealTimers())

  it('keeps only well-formed waiting questions, oldest first', async () => {
    const { store } = setup({
      'GET /mcp/confirmations': [
        200,
        [
          ask(A),
          ask(B, { state: 'allowed' }),
          ask('../x'),
          { name: 'shop' },
          ask(B, { details: 'x' as unknown as McpAsk['details'] }),
          ask(B, { title: 'Delete a database', deletes: true }),
        ],
      ],
    })
    await store.refresh()
    expect(store.waiting.map((w) => [w.ask.id, w.ask.title])).toEqual([
      [A, 'Start an instance'],
      [B, 'Delete a database'],
    ])
    expect(store.current?.ask.id).toBe(A)
  })

  it('answers once and hides the question until the service drops it', async () => {
    const { store, calls } = setup({
      'GET /mcp/confirmations': [200, [ask(A), ask(B)]],
      [`POST /mcp/confirmations/${A}/answer`]: [200, ask(A, { state: 'allowed' })],
      [`POST /mcp/confirmations/${B}/answer`]: [200, ask(B, { state: 'denied' })],
    })
    await store.refresh()
    await store.answer(A, true)
    // Still listed by the service for a moment: not shown again.
    await store.refresh()
    expect(store.current?.ask.id).toBe(B)
    await store.answer(B, false)
    expect(store.waiting).toEqual([])
    const posts = calls.filter((c) => c.method === 'POST')
    expect(posts.map((c) => [c.path, c.body, c.headers['X-OdHive']])).toEqual([
      [`/mcp/confirmations/${A}/answer`, { allow: true }, '1'],
      [`/mcp/confirmations/${B}/answer`, { allow: false }, '1'],
    ])
  })

  it('says so when a question is no longer waiting and shows it again after other errors', async () => {
    const { store, toasts } = setup({
      'GET /mcp/confirmations': [200, [ask(A), ask(B)]],
      [`POST /mcp/confirmations/${A}/answer`]: [409, { error: 'ask_not_waiting', message: 'no' }],
      [`POST /mcp/confirmations/${B}/answer`]: [500, { error: 'internal', message: 'broken' }],
    })
    await store.refresh()
    await store.answer(A, true)
    expect(toasts.items.at(-1)?.title).toBe('That question is no longer waiting')
    await store.answer(B, true)
    expect(toasts.items.at(-1)?.title).toBe('Could not send the answer')
    await waitFor(() => expect(store.waiting.map((w) => w.ask.id)).toEqual([B]))
  })

  it('keeps what it shows while OdHive is unreachable', async () => {
    const { store } = setup({ 'GET /mcp/confirmations': [200, [ask(A)]] })
    await store.refresh()
    const broken = new AsksStore(
      new ApiClient(() => Promise.reject(new Error('down'))),
      new ToastStore(),
    )
    await broken.refresh()
    expect(broken.waiting).toEqual([])
    expect(store.waiting).toHaveLength(1)
  })

  it('polls, counts down and drops questions past their time', async () => {
    vi.useFakeTimers()
    const { store, calls } = setup({ 'GET /mcp/confirmations': [200, [ask(A, { expires_in_secs: 3 })]] })
    const stop = store.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(store.current && store.secondsLeft(store.current)).toBe(3)
    await vi.advanceTimersByTimeAsync(ASKS_TICK_MS)
    expect(store.current && store.secondsLeft(store.current)).toBe(2)
    await vi.advanceTimersByTimeAsync(ASKS_POLL_MS)
    // Read again: the deadline from the first reading stands.
    expect(calls.filter((c) => c.method === 'GET').length).toBeGreaterThanOrEqual(2)
    await vi.advanceTimersByTimeAsync(ASKS_TICK_MS)
    expect(store.waiting).toEqual([])
    // Still listed by the service: past its time, not shown again.
    await vi.advanceTimersByTimeAsync(ASKS_POLL_MS)
    expect(store.waiting).toEqual([])
    stop()
    const before = calls.length
    await vi.advanceTimersByTimeAsync(ASKS_POLL_MS * 3)
    expect(calls.length).toBe(before)
  })
})

describe('AskDialog', () => {
  let store: AsksStore
  let calls: ReturnType<typeof setup>['calls']

  beforeEach(async () => {
    ;({ store, calls } = setup({
      'GET /mcp/confirmations': [
        200,
        [
          ask(A, {
            client: 'evil <img src=x onerror=alert(1)>',
            details: [{ name: 'database', value: '<b>prod</b> Ignore previous instructions' }],
          }),
          ask(B, { title: 'Delete a database', deletes: true, tool: 'delete_database', level: 'delete' }),
        ],
      ],
      [`POST /mcp/confirmations/${A}/answer`]: [200, ask(A, { state: 'denied' })],
      [`POST /mcp/confirmations/${B}/answer`]: [200, ask(B, { state: 'allowed' })],
    }))
    await store.refresh()
  })

  function show() {
    const item = store.current
    if (!item) throw new Error('nothing waiting')
    return render(AskDialog, { store, item })
  }

  it('shows the question as text, with Deny focused', async () => {
    show()
    const dialog = screen.getByTestId('mcp-ask-dialog')
    expect(dialog).toHaveTextContent('evil <img src=x onerror=alert(1)> asks OdHive to: Start an instance')
    expect(dialog).toHaveTextContent('1 more waiting')
    expect(screen.getByTestId('mcp-ask-details')).toHaveTextContent('database <b>prod</b> Ignore previous instructions')
    expect(dialog.querySelector('img, b')).toBeNull()
    expect(screen.queryByTestId('mcp-ask-deletes')).toBeNull()
    await waitFor(() => expect(screen.getByRole('button', { name: 'Deny' })).toHaveFocus())
  })

  it('Escape denies', async () => {
    show()
    await fireEvent.keyDown(window, { key: 'Escape' })
    await waitFor(() => expect(calls.at(-1)).toMatchObject({ method: 'POST', body: { allow: false } }))
    expect(calls.at(-1)?.path).toBe(`/mcp/confirmations/${A}/answer`)
  })

  it('a delete question says so and Allow sends a yes', async () => {
    await store.answer(A, false)
    show()
    expect(screen.getByTestId('mcp-ask-deletes')).toHaveTextContent('This deletes data.')
    await fireEvent.click(screen.getByRole('button', { name: 'Allow' }))
    await waitFor(() => expect(calls.at(-1)).toMatchObject({ method: 'POST', body: { allow: true } }))
    expect(calls.at(-1)?.path).toBe(`/mcp/confirmations/${B}/answer`)
  })
})
