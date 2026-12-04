// The client-safe report of a restore or copy: what each of OdHive's steps
// changed, and why a step was skipped.
import type { SafetyLevel, SafetyReport, SafetyStep } from '../api'
import type { DatabaseJob } from './progress'

export const SAFETY_LEVEL_LABELS: Record<SafetyLevel, string> = {
  neutralize: 'Neutralize',
  'dev-logins': 'Neutralize + dev logins',
  anonymize: 'Neutralize + dev logins + anonymize',
}

/** What each step does, the same words as the server's report. */
export const SAFETY_STEP_LABELS: Record<SafetyStep, string> = {
  subscription_code: 'Subscription code cleared',
  database_uuid: 'New database UUID',
  mail_servers: 'Outgoing mail servers switched off',
  fetchmail: 'Incoming mail servers switched off',
  webhook_automations: 'Webhook automation rules switched off',
  base_url: 'web.base.url set to the instance URL',
  passwords: "Active users' passwords set to the dev password",
  two_factor: 'Two-factor authentication turned off',
  two_factor_policy: 'Two-factor policy turned off',
  trusted_devices: 'Remembered two-factor devices removed',
  api_keys: 'API keys removed',
  partner_emails: 'Partner emails replaced',
  partner_normalized_emails: 'Partner normalized emails replaced',
  partner_phones: 'Partner phones cleared',
  partner_sanitized_phones: 'Partner sanitized phones cleared',
  partner_mobiles: 'Partner mobiles cleared',
  partner_streets: 'Partner street lines cleared',
  bank_accounts: 'Bank account numbers replaced',
}

export interface SafetyLine {
  step: SafetyStep
  label: string
  /** "3 rows", or "skipped: <why>". */
  outcome: string
  skipped: boolean
}

/** The report a finished restore, copy or make-safe carries, if it made the database safe. */
export function jobSafetyReport(job: DatabaseJob): SafetyReport | undefined {
  if (job.state !== 'succeeded') return undefined
  const result = job.result
  if (
    result?.kind === 'restore_database' ||
    result?.kind === 'duplicate_database' ||
    result?.kind === 'make_database_safe'
  ) {
    return result.database.safety ?? undefined
  }
  return undefined
}

/** One line per step, in the order they ran. */
export function safetyLines(report: SafetyReport): SafetyLine[] {
  return report.steps.map((line) => {
    const skipped = line.skipped != null
    return {
      step: line.step,
      label: SAFETY_STEP_LABELS[line.step] ?? line.step.replaceAll('_', ' '),
      outcome: skipped ? `skipped: ${line.skipped}` : `${line.rows} ${line.rows === 1 ? 'row' : 'rows'}`,
      skipped,
    }
  })
}
