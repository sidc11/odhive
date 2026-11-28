// Activity answers for tests.
import type { PostgresActivity, PostgresSession } from '../api'

export function session(extra: Partial<PostgresSession> = {}): PostgresSession {
  return {
    pid: 100,
    database: 'shop_main',
    user: 'dev',
    application: 'odoo-1',
    client: null,
    state: 'idle',
    query: 'SELECT 1',
    query_truncated: false,
    hidden: false,
    query_ms: 10,
    transaction_ms: null,
    state_ms: 20,
    connected_ms: 1000,
    wait_event_type: null,
    wait_event: null,
    waiting_on_lock: false,
    blocked_by: [],
    long: false,
    instances: [],
    ...extra,
  }
}

export function activity(sessions: PostgresSession[], extra: Partial<PostgresActivity> = {}): PostgresActivity {
  return {
    sessions,
    omitted: 0,
    databases: ['shop_main'],
    long_query_ms: 5000,
    error: null,
    settings: { socket_dirs: [], host: null, port: 5432, user: 'dev', password_set: false, ssl_mode: 'prefer' },
    ...extra,
  }
}
