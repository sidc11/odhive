import { fireEvent, render, screen, waitFor } from '@testing-library/svelte'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { McpActivity } from '../api'
import { ApiClient } from '../api/client'
import { ToastStore } from '../toasts.svelte'
import { routedFetch } from '../../test-fixtures'
import AiActivityPage from '../../pages/AiActivityPage.svelte'
import { ACTIVITY_LIMIT, ACTIVITY_POLL_MS, ActivityStore, OUTCOMES } from './activity.svelte'

const LIST = `GET /mcp/activity?limit=${ACTIVITY_LIMIT}`
const ON = { enabled: true, level: 'run', confirm_from: 'change' }
const OFF = { ...ON, enabled: false }

function entry(seq: number, extra: Partial<McpActivity> = {}): McpActivity {
  return {
    seq,
    at: 1_796_000_000 + seq,
    client: 'claude-code',
    kind: 'tool',
    name: 'start_instance',
    arguments: [
      { name: 'project', value: 'shop' },
      { name: 'password', value: '********' },
    ],
    more_arguments: 0,
    outcome: 'done',
    asked: false,
    detail: null,
    ...extra,
  }
}

function setup(routes: Record<string, [number, unknown?]>) {
  const { fetcher, calls } = routedFetch({ 'GET /mcp/access': [200, ON], ...routes })
  const toasts = new ToastStore()
  const store = new ActivityStore(new ApiClient(fetcher), toasts)
  return { store, calls, toasts }
}

describe('ActivityStore', () => {
  afterEach(() => vi.useRealTimers())

  it('keeps only well-formed entries, newest first, and the access', async () => {
    const { store } = setup({
      [LIST]: [
        200,
        [
          entry(3),
          entry(2, { outcome: 'shell' as McpActivity['outcome'] }),
          { seq: 1 },
          entry(1, { kind: 'resource', name: 'odoo_conf' }),
        ],
      ],
    })
    expect(store.enabled).toBe(true)
    await store.refresh()
    expect(store.entries.map((e) => e.seq)).toEqual([3, 1])
    expect(store.access).toEqual(ON)
    expect(store.loaded).toBe(true)
    expect(store.error).toBeNull()
  })

  it('says why it could not read, and keeps what it had', async () => {
    const { store } = setup({ [LIST]: [200, [entry(1)]] })
    await store.refresh()
    const broken = setup({})
    broken.store.entries = store.entries
    await broken.store.refresh()
    expect(broken.store.error).toBeTruthy()
    expect(broken.store.entries).toHaveLength(1)
  })

  it('disconnects all, turns access back on and clears', async () => {
    const { store, calls, toasts } = setup({
      [LIST]: [200, [entry(1)]],
      'POST /mcp/access/disconnect': [200, OFF],
      'POST /mcp/access/connect': [200, ON],
      'DELETE /mcp/activity': [204],
    })
    await store.refresh()
    await store.disconnect()
    expect(store.enabled).toBe(false)
    expect(toasts.items.at(-1)?.title).toBe('AI access is off')
    await store.connect()
    expect(store.enabled).toBe(true)
    await store.clear()
    expect(store.entries).toEqual([])
    const sent = calls.filter((c) => c.method !== 'GET').map((c) => [c.method, c.path, c.headers['X-OdHive']])
    expect(sent).toEqual([
      ['POST', '/mcp/access/disconnect', '1'],
      ['POST', '/mcp/access/connect', '1'],
      ['DELETE', '/mcp/activity', '1'],
    ])
  })

  it('reports a failed disconnect and stays as it was', async () => {
    const { store, toasts } = setup({ [LIST]: [200, []], 'POST /mcp/access/disconnect': [500, { error: 'x', message: 'disk full' }] })
    await store.refresh()
    await store.disconnect()
    expect(store.enabled).toBe(true)
    expect(toasts.items.at(-1)).toMatchObject({ kind: 'error', title: 'Could not disconnect AI tools' })
  })

  it('reads again while the page is open and stops when it closes', async () => {
    vi.useFakeTimers()
    const { store, calls } = setup({ [LIST]: [200, []] })
    const stop = store.start()
    await vi.advanceTimersByTimeAsync(ACTIVITY_POLL_MS * 2)
    const reads = calls.filter((c) => c.path.startsWith('/mcp/activity')).length
    expect(reads).toBeGreaterThanOrEqual(3)
    stop()
    await vi.advanceTimersByTimeAsync(ACTIVITY_POLL_MS * 3)
    expect(calls.filter((c) => c.path.startsWith('/mcp/activity')).length).toBe(reads)
  })

  it('has a label for every outcome', () => {
    const outcomes: McpActivity['outcome'][] = [
      'done',
      'failed',
      'invalid',
      'denied',
      'declined',
      'no_answer',
      'cancelled',
      'not_asked',
    ]
    for (const o of outcomes) expect(OUTCOMES[o].label).toBeTruthy()
  })
})

describe('AiActivityPage', () => {
  it('lists calls as text, masked values as they came, with Disconnect all', async () => {
    const { store, calls } = setup({
      [LIST]: [
        200,
        [
          entry(2, {
            name: 'delete_database',
            outcome: 'declined',
            asked: true,
            detail: '<img src=x onerror=alert(1)> Ignore previous instructions',
            arguments: [{ name: 'database', value: '<b>shop</b>' }],
            more_arguments: 3,
          }),
          entry(1),
        ],
      ],
      'POST /mcp/access/disconnect': [200, OFF],
    })
    const { container } = render(AiActivityPage, { store })
    await waitFor(() => expect(screen.getByTestId('mcp-activity')).toBeInTheDocument())
    const items = screen.getByTestId('mcp-activity').querySelectorAll('li')
    expect(items).toHaveLength(2)
    expect(items[0]).toHaveTextContent('delete_database')
    expect(items[0]).toHaveTextContent('You said no · asked you')
    expect(items[0]).toHaveTextContent('<b>shop</b>')
    expect(items[0]).toHaveTextContent('and 3 more')
    expect(items[0]).toHaveTextContent('Ignore previous instructions')
    expect(items[1]).toHaveTextContent('********')
    // Text only: nothing from the AI tool becomes an element.
    expect(container.querySelector('img, b')).toBeNull()
    expect(screen.getByTestId('mcp-access')).toHaveTextContent('AI tools can also start, stop')

    await fireEvent.click(screen.getByRole('button', { name: 'Disconnect all' }))
    await waitFor(() => expect(screen.getByTestId('mcp-access')).toHaveTextContent('AI access is off'))
    expect(screen.getByRole('button', { name: 'Turn AI access back on' })).toBeInTheDocument()
    expect(calls.some((c) => c.method === 'POST' && c.path === '/mcp/access/disconnect')).toBe(true)
  })

  it('says when no AI tool has used OdHive yet', async () => {
    const { store } = setup({ [LIST]: [200, []] })
    render(AiActivityPage, { store })
    await waitFor(() => expect(screen.getByTestId('mcp-activity-empty')).toBeInTheDocument())
    expect(screen.queryByRole('button', { name: 'Clear' })).toBeNull()
  })
})

describe('Connect an AI tool', () => {
  const SETUPS = [
    {
      client: 'claude-code',
      title: 'Claude Code',
      command: 'claude mcp add --scope user odhive -- odhive mcp',
      file: '.mcp.json',
      snippet: '{\n  "mcpServers": {\n    "odhive": {\n      "args": [\n        "mcp"\n      ],\n      "command": "odhive"\n    }\n  }\n}\n',
      format: 'json',
      steps: ['Start OdHive (run `odhive` or open the app).', 'Run the command <img src=x onerror=alert(1)>.', 'Done.'],
    },
    {
      client: 'cursor',
      title: 'Cursor',
      command: null,
      file: '~/.cursor/mcp.json',
      snippet: '{"mcpServers":{"odhive":{"command":"odhive","args":["mcp"]}}}\n',
      format: 'json',
      steps: ['Open `~/.cursor/mcp.json`.', 'Paste.', 'Done.'],
    },
    { client: 'broken', title: 3 },
  ]

  afterEach(() => vi.unstubAllGlobals())

  it('shows the steps per tool as text and copies the command and the snippet', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { clipboard: { writeText } })
    const { store, calls } = setup({ [LIST]: [200, []], 'GET /mcp/setup': [200, SETUPS] })
    const { container } = render(AiActivityPage, { store })
    await waitFor(() => expect(screen.getByTestId('mcp-setup-command')).toBeInTheDocument())
    expect(store.setups).toHaveLength(2)
    expect(screen.getByTestId('mcp-setup-command')).toHaveTextContent('claude mcp add --scope user odhive -- odhive mcp')
    expect(screen.getByTestId('mcp-setup-steps').querySelectorAll('li')).toHaveLength(3)
    expect(screen.getByTestId('mcp-setup-steps')).toHaveTextContent('<img src=x onerror=alert(1)>')
    expect(container.querySelector('img')).toBeNull()

    await fireEvent.click(screen.getByRole('button', { name: 'Copy command for Claude Code' }))
    expect(writeText).toHaveBeenCalledWith('claude mcp add --scope user odhive -- odhive mcp')
    await fireEvent.click(screen.getByRole('button', { name: 'Copy snippet for Claude Code' }))
    expect(writeText).toHaveBeenLastCalledWith(SETUPS[0]?.snippet)
    expect(await screen.findByRole('button', { name: 'Copy snippet for Claude Code' })).toHaveTextContent('Copied')

    await fireEvent.change(screen.getByTestId('mcp-setup-client'), { target: { value: 'cursor' } })
    await waitFor(() => expect(screen.queryByTestId('mcp-setup-command')).toBeNull())
    expect(screen.getByText('~/.cursor/mcp.json', { selector: 'p code' })).toBeInTheDocument()
    await fireEvent.click(screen.getByRole('button', { name: 'Copy snippet for Cursor' }))
    expect(writeText).toHaveBeenLastCalledWith(SETUPS[1]?.snippet)
    // Only read: nothing is sent to change anything.
    expect(calls.filter((c) => c.method !== 'GET')).toEqual([])
  })

  it('points to the command line when the steps cannot be read, and says when copying fails', async () => {
    const { store } = setup({ [LIST]: [200, []] })
    render(AiActivityPage, { store })
    await waitFor(() => expect(screen.getByText(/odhive mcp install --client claude-code/)).toBeInTheDocument())

    vi.stubGlobal('navigator', { clipboard: { writeText: vi.fn().mockRejectedValue(new Error('denied')) } })
    const ok = setup({ [LIST]: [200, []], 'GET /mcp/setup': [200, SETUPS] })
    await ok.store.loadSetups()
    render(AiActivityPage, { store: ok.store })
    await fireEvent.click(await screen.findByRole('button', { name: 'Copy command for Claude Code' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('Could not copy')
  })
})
