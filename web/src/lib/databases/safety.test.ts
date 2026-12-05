import { fireEvent, render, screen, within } from '@testing-library/svelte'
import { describe, expect, it } from 'vitest'
import { databaseJob } from '../../test-fixtures'
import type { SafetyReport, SafetyStep } from '../api'
import JobProgress from './JobProgress.svelte'
import {
  SAFETY_STEP_LABELS,
  jobDevPassword,
  jobSafetyReport,
  safetyBadge,
  safetyLines,
  safetyRequest,
  safetySteps,
} from './safety'
import SafetyChoice from './SafetyChoice.svelte'

const report: SafetyReport = {
  level: 'dev-logins',
  applied_at: '2026-12-05T10:00:00Z',
  steps: [
    { step: 'subscription_code', rows: 1 },
    { step: 'mail_servers', rows: 2 },
    { step: 'fetchmail', rows: 0, skipped: 'no table fetchmail_server (module not installed)' },
    { step: 'passwords', rows: 3 },
  ],
}

function restored(state: 'succeeded' | 'failed', safety: SafetyReport | null) {
  return databaseJob(1, 'restore_database', 'shop_copy', {
    state,
    steps: [{ job: 'restore_database', event: 'step', step: 'safety' }],
    result: {
      kind: 'restore_database',
      database: { name: 'shop_copy', format: 'zip', neutralized: true, new_uuid: true, filestore_files: 0, safety },
    },
  })
}

describe('safety report', () => {
  it('has a label for every step', () => {
    for (const [step, label] of Object.entries(SAFETY_STEP_LABELS) as [SafetyStep, string][]) {
      expect(label.length, step).toBeGreaterThan(0)
    }
  })

  it('says how many rows each step changed and why one was skipped', () => {
    expect(safetyLines(report)).toEqual([
      { step: 'subscription_code', label: 'Subscription code cleared', outcome: '1 row', skipped: false },
      { step: 'mail_servers', label: 'Outgoing mail servers switched off', outcome: '2 rows', skipped: false },
      {
        step: 'fetchmail',
        label: 'Incoming mail servers switched off',
        outcome: 'skipped: no table fetchmail_server (module not installed)',
        skipped: true,
      },
      { step: 'passwords', label: "Active users' passwords set to the dev password", outcome: '3 rows', skipped: false },
    ])
  })

  it('comes only from a finished restore or copy that made the database safe', () => {
    expect(jobSafetyReport(restored('succeeded', report))).toEqual(report)
    expect(jobSafetyReport(restored('succeeded', null))).toBeUndefined()
    expect(jobSafetyReport(restored('failed', report))).toBeUndefined()
    const copy = databaseJob(2, 'duplicate_database', 'shop_test', {
      state: 'succeeded',
      result: {
        kind: 'duplicate_database',
        database: { name: 'shop_test', source: 'shop_main', neutralized: true, filestore_copied: true, safety: report },
        stopped: [],
        restarted: [],
      },
    })
    expect(jobSafetyReport(copy)).toEqual(report)
    const madeSafe = databaseJob(4, 'make_database_safe', 'shop_main', {
      state: 'succeeded',
      result: {
        kind: 'make_database_safe',
        database: {
          name: 'shop_main',
          snapshot: { name: 'shop_main__snap_20261205120000', database: 'shop_main', created_at: 1, size: null, filestore: false, broken: false },
          was_neutralized: true,
          safety: report,
        },
        stopped: [],
        started: [],
      },
    })
    expect(jobSafetyReport(madeSafe)).toEqual(report)
    expect(jobSafetyReport(databaseJob(3, 'backup_database', 'shop_main', { state: 'succeeded' }))).toBeUndefined()
  })

  it('is shown under the job once it is done', () => {
    render(JobProgress, { job: restored('succeeded', report) })
    const shown = screen.getByTestId('safety-report')
    expect(within(shown).getByRole('heading').textContent).toBe('Made client-safe: Neutralize + dev logins')
    expect(shown.textContent).toContain('3 of 4 steps ran, 2026-12-05T10:00:00Z')
    const fetchmail = shown.querySelector('[data-step="fetchmail"]')
    expect(fetchmail?.getAttribute('data-skipped')).toBe('true')
    expect(fetchmail?.textContent).toContain('skipped: no table fetchmail_server (module not installed)')
    expect(shown.querySelector('[data-step="passwords"]')?.textContent).toContain('3 rows')
  })

  it('is not shown when the job failed or made nothing safe', () => {
    render(JobProgress, { job: restored('failed', report) })
    expect(screen.queryByTestId('safety-report')).toBeNull()
  })
})

describe('safety levels', () => {
  it('runs more steps at each level, in the server order', () => {
    const all = Object.keys(SAFETY_STEP_LABELS)
    expect(safetySteps('neutralize')).toEqual(all.slice(0, 6))
    expect(safetySteps('dev-logins')).toEqual(all.slice(0, 11))
    expect(safetySteps('anonymize')).toEqual(all)
    expect(safetySteps('neutralize')).not.toContain('passwords')
    expect(safetySteps('dev-logins')).not.toContain('partner_emails')
  })

  it('sends neutralize with every level and nothing else when the links are kept', () => {
    expect(safetyRequest('none')).toEqual({ neutralize: false })
    expect(safetyRequest('neutralize')).toEqual({ neutralize: true, safety: 'neutralize' })
    expect(safetyRequest('anonymize')).toEqual({ neutralize: true, safety: 'anonymize' })
  })

  it('badges a level, a neutralized flag alone, and nothing for a live database', () => {
    expect(safetyBadge({ database: 'a', neutralized: true, level: 'anonymize', report })).toMatchObject({
      label: 'Client-safe',
      level: 'anonymize',
      title: 'Made client-safe: Neutralize + dev logins + anonymize',
    })
    expect(safetyBadge({ database: 'a', neutralized: true })).toMatchObject({ label: 'Neutralized', level: null })
    expect(safetyBadge({ database: 'a', neutralized: false })).toBeNull()
    // A note (unreadable report) does not make a database safe.
    expect(safetyBadge({ database: 'a', neutralized: false, note: 'unknown level' })).toBeNull()
  })

  it('lists the steps of the chosen level only when asked', async () => {
    const { rerender } = render(SafetyChoice, { choice: 'dev-logins', offerNone: false })
    expect(screen.queryByRole('radio', { name: /Keep its links/ })).toBeNull()
    expect(screen.getByRole('radio', { name: /^Neutralize \+ dev logins Also/ })).toBeChecked()
    expect(screen.queryByTestId('safety-steps')).toBeNull()
    await rerender({ choice: 'dev-logins', offerNone: true, showSteps: true })
    expect(screen.getByRole('radio', { name: /Keep its links/ })).toBeInTheDocument()
    const steps = screen.getByTestId('safety-steps')
    expect(steps.querySelectorAll('li')).toHaveLength(11)
    expect(steps).toHaveTextContent('API keys removed')
    expect(steps).not.toHaveTextContent('Partner emails replaced')
    await fireEvent.click(screen.getByRole('radio', { name: /Keep its links/ }))
    expect(screen.queryByTestId('safety-steps')).toBeNull()
  })
})

describe('development password', () => {
  /** Made at run time: no password-looking literal in the sources. */
  const secret = `dev-${Math.random().toString(36).slice(2, 10)}`

  function withPassword(state: 'succeeded' | 'failed') {
    const job = restored(state, report)
    if (job.result?.kind === 'restore_database') job.result.database.dev_password = secret
    return job
  }

  it('is shown under a finished job only, hidden until asked', async () => {
    expect(jobDevPassword(withPassword('failed'))).toBeUndefined()
    expect(jobDevPassword(restored('succeeded', report))).toBeUndefined()
    expect(jobDevPassword(withPassword('succeeded'))).toBe(secret)

    render(JobProgress, { job: withPassword('succeeded') })
    const box = screen.getByTestId('dev-password')
    expect(box).toHaveTextContent('OdHive keeps no copy')
    const value = within(box).getByTestId('dev-password-value')
    expect(value.textContent).not.toContain(secret)
    await fireEvent.click(within(box).getByRole('button', { name: 'Show' }))
    expect(value.textContent).toBe(secret)
    await fireEvent.click(within(box).getByRole('button', { name: 'Hide' }))
    expect(value.textContent).not.toContain(secret)
  })

  it('is copied to the clipboard', async () => {
    const writes: string[] = []
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: (text: string) => (writes.push(text), Promise.resolve()) },
      configurable: true,
    })
    render(JobProgress, { job: withPassword('succeeded') })
    await fireEvent.click(screen.getByRole('button', { name: 'Copy' }))
    await screen.findByText('Copied')
    expect(writes).toEqual([secret])
  })

  it('is not shown for a failed job', () => {
    render(JobProgress, { job: withPassword('failed') })
    expect(screen.queryByTestId('dev-password')).toBeNull()
  })
})
