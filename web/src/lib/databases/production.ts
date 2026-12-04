// The production check before an instance starts: what is still live in a
// database Odoo has not neutralized, in words.
import type { ProductionCheck } from '../api'

/** One line per live thing, the outward-facing ones first. */
export function liveLines(check: ProductionCheck): string[] {
  const out: string[] = []
  for (const server of check.mail_servers) {
    const host = server.host ? ` (${server.host})` : ''
    out.push(`Outgoing mail server “${server.name}”${host} is active`)
  }
  for (const code of check.payment_providers) out.push(`Payment provider ${code} is enabled`)
  if (check.base_url) out.push(`web.base.url is ${check.base_url}`)
  if (check.crons > 0) {
    out.push(check.crons === 1 ? '1 scheduled action is enabled' : `${check.crons} scheduled actions are enabled`)
  }
  return out
}
