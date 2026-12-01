// Checks for a new Odoo server (instance) of a project, same rules as the
// server (odhive-core `names` and project validation).
import { dbProblem, portProblem } from '../wizard/wizard.svelte'

const ID_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/

export interface NewServer {
  id: string
  db: string
  port: string
}

/** What is wrong with the name, given the servers the project has. */
export function serverNameProblem(id: string, taken: readonly string[]): string | null {
  if (id === '') return 'Enter a name.'
  if (!ID_RE.test(id)) return 'Use lowercase letters, digits, - and _ (up to 64), starting with a letter or digit.'
  if (taken.includes(id)) return `This project has an Odoo server named “${id}” already.`
  return null
}

/** The database the server gets when none is entered. */
export function defaultDb(project: string, id: string): string {
  return `${project}_${id}`
}

/** What is wrong with the database, given the ones the project's servers use. */
export function serverDbProblem(project: string, server: NewServer, used: readonly string[]): string | null {
  const problem = dbProblem(server.db)
  if (problem) return problem
  const db = server.db === '' ? defaultDb(project, server.id) : server.db
  if (used.includes(db)) return `Another Odoo server of this project uses “${db}”. Enter another database.`
  return null
}

/** The request body, with empty fields left out. */
export function serverBody(server: NewServer): { id: string; db?: string; http_port?: number } {
  return {
    id: server.id,
    ...(server.db === '' ? {} : { db: server.db }),
    ...(server.port === '' ? {} : { http_port: Number(server.port) }),
  }
}

export { portProblem }
