// The client-safe report of a restore or copy: what each of OdHive's steps
// changed, and why a step was skipped.
import type { DatabaseSafety, SafetyLevel, SafetyReport, SafetyStep } from '../api'
import type { DatabaseJob } from './progress'

export const SAFETY_LEVEL_LABELS: Record<SafetyLevel, string> = {
  neutralize: 'Neutralize',
  'dev-logins': 'Neutralize + dev logins',
  anonymize: 'Neutralize + dev logins + anonymize',
}

/** The levels, lowest first; each one runs the steps of those before it. */
export const SAFETY_LEVELS: readonly SafetyLevel[] = ['neutralize', 'dev-logins', 'anonymize']

/** What a level adds, in a dialog's level choice. */
export const SAFETY_LEVEL_HELP: Record<SafetyLevel, string> = {
  neutralize:
    "Odoo's neutralize, then no subscription link, a new database UUID, mail servers and webhook rules off, web.base.url set here.",
  'dev-logins':
    'Also every active user gets one development password (shown once), two-factor is turned off and API keys are removed.',
  anonymize:
    'Also partner emails become partner-<id>@example.invalid, phones and street lines are cleared, bank account numbers replaced. Names are kept.',
}

/** A dialog's choice: a level, or `none` to keep the links to the outside. */
export type SafetyChoice = SafetyLevel | 'none'

/** The restore query / duplicate body fields for `choice`. */
export function safetyRequest(choice: SafetyChoice): { neutralize: boolean; safety?: SafetyLevel } {
  return choice === 'none' ? { neutralize: false } : { neutralize: true, safety: choice }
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

/** The lowest level that runs each step (the server's `SafetyStep::level`). */
const STEP_LEVEL: Record<SafetyStep, SafetyLevel> = {
  subscription_code: 'neutralize',
  database_uuid: 'neutralize',
  mail_servers: 'neutralize',
  fetchmail: 'neutralize',
  webhook_automations: 'neutralize',
  base_url: 'neutralize',
  passwords: 'dev-logins',
  two_factor: 'dev-logins',
  two_factor_policy: 'dev-logins',
  trusted_devices: 'dev-logins',
  api_keys: 'dev-logins',
  partner_emails: 'anonymize',
  partner_normalized_emails: 'anonymize',
  partner_phones: 'anonymize',
  partner_sanitized_phones: 'anonymize',
  partner_mobiles: 'anonymize',
  partner_streets: 'anonymize',
  bank_accounts: 'anonymize',
}

/** OdHive's steps `level` runs after Odoo's neutralize, in the order they run. */
export function safetySteps(level: SafetyLevel): SafetyStep[] {
  const rank = SAFETY_LEVELS.indexOf(level)
  return (Object.keys(STEP_LEVEL) as SafetyStep[]).filter((step) => SAFETY_LEVELS.indexOf(STEP_LEVEL[step]) <= rank)
}

/** A database's Safety badge: its level, or only Odoo's neutralized flag; `null` when neither. */
export function safetyBadge(safety: DatabaseSafety): { label: string; title: string; level: SafetyLevel | null } | null {
  if (safety.level) {
    return {
      label: 'Client-safe',
      title: `Made client-safe: ${SAFETY_LEVEL_LABELS[safety.level] ?? safety.level}`,
      level: safety.level,
    }
  }
  if (safety.neutralized) {
    return { label: 'Neutralized', title: "Odoo's neutralize ran, OdHive's client-safe steps did not", level: null }
  }
  return null
}

/** The development password a finished job returned (dev logins and up), shown once. */
export function jobDevPassword(job: DatabaseJob): string | undefined {
  if (job.state !== 'succeeded') return undefined
  const result = job.result
  if (
    result?.kind === 'restore_database' ||
    result?.kind === 'duplicate_database' ||
    result?.kind === 'make_database_safe'
  ) {
    return result.database.dev_password ?? undefined
  }
  return undefined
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
