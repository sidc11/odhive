import { describe, expect, it } from 'vitest'
import { ApiRequestError } from '../api/client'
import { helpTopic } from '../help/topics'
import { explain, failureOf, helpHref, MACHINE_HREF, summary } from './friendly'

const api = (code: string, message: string, status = 409) => new ApiRequestError(status, code, message)

describe('explain', () => {
  it('PostgreSQL down: a sentence and a link to This machine', () => {
    const friendly = explain(api('postgres_unavailable', 'PostgreSQL: connection refused', 503))
    expect(friendly.problem).toBe('postgres_down')
    expect(friendly.sentence).toBe("PostgreSQL isn't running, or OdHive can't sign in to it.")
    expect(friendly.fix).toEqual({ kind: 'link', label: 'Check this machine', href: MACHINE_HREF })
    expect(friendly.details).toBe('PostgreSQL: connection refused')
  })

  it('PostgreSQL down is recognised in a job message without a code', () => {
    expect(explain('PostgreSQL: could not connect').problem).toBe('postgres_down')
  })

  it('PostgreSQL tools missing', () => {
    const friendly = explain(api('pg_tools_missing', 'pg_restore not found'))
    expect(friendly.problem).toBe('postgres_tools_missing')
    expect(friendly.fix?.kind).toBe('link')
  })

  it('a zip backup without fitting local tools points to the dump format', () => {
    const friendly = explain(api('zip_needs_local_client', 'an Odoo zip backup runs pg_dump on this machine'))
    expect(friendly.problem).toBe('postgres_tools_missing')
    expect(friendly.steps[0]?.text).toMatch(/dump format/)
  })

  it('a zip backup of an Odoo-in-a-container project points to the dump format', () => {
    const friendly = explain(api('zip_needs_host_odoo', 'an Odoo zip backup runs pg_dump next to Odoo'))
    expect(friendly.problem).toBe('postgres_tools_missing')
    expect(friendly.sentence).toMatch(/container/)
    expect(friendly.steps[0]?.text).toMatch(/dump format/)
  })

  it('port taken: names the range it tried', () => {
    const friendly = explain(api('ports_unavailable', 'no free port in range 8069..=8169'))
    expect(friendly.problem).toBe('port_taken')
    expect(friendly.sentence).toBe('Ports 8069–8169 are in use, so Odoo has nowhere to listen.')
    expect(friendly.steps[0]?.text).toMatch(/Stop an Odoo server/)
  })

  it('one set port taken: offers another port for that Odoo server', () => {
    const failure = api('ports_unavailable', 'no free port in range 8070..=8070')
    const friendly = explain(failure, { project: 'shop', instance: 'test' })
    expect(friendly.problem).toBe('port_taken')
    expect(friendly.sentence).toBe('Port 8070 is in use, so Odoo has nowhere to listen.')
    expect(friendly.steps[0]?.text).toMatch(/another port in its Settings/)
    expect(friendly.fix).toEqual({ kind: 'port', label: 'Use another port', project: 'shop', instance: 'test' })
    // Without the server there is nothing to open.
    expect(explain(failure, { project: 'shop' }).fix).toBeNull()
  })

  it('a port set for another server reads as taken, a server name as a name', () => {
    const pinned = explain(api('port_pinned', 'port 8070 is set for blog/main; choose another port for shop/test'))
    expect(pinned.problem).toBe('port_taken')
    expect(pinned.sentence).toBe('Another Odoo server is already set to use that port.')
    const exists = explain(api('instance_exists', 'project shop already has an Odoo server named "test"'))
    expect(exists.problem).toBe('name_taken')
    expect(exists.sentence).toBe('An Odoo server with that name already exists.')
  })

  it('port taken without a range still reads', () => {
    expect(explain(api('ports_unavailable', 'failed to bind')).sentence).toMatch(/^All the ports OdHive tries are in use/)
  })

  it('Python environment missing: Set up Python for the project', () => {
    const friendly = explain(api('no_venv', 'shop has no Python environment; run `odhive project setup shop`'), {
      project: 'shop',
    })
    expect(friendly.problem).toBe('python_missing')
    expect(friendly.sentence).toBe("This project's Python isn't set up yet.")
    expect(friendly.fix).toEqual({ kind: 'setup', label: 'Set up Python', project: 'shop', recreate: false })
  })

  it('Python environment missing without a project: no button', () => {
    expect(explain(api('no_venv', 'x')).fix).toBeNull()
  })

  it('broken Python is rebuilt', () => {
    expect(explain(api('broken_venv', 'x is not a working venv'), { project: 'shop' }).fix).toEqual({
      kind: 'setup',
      label: 'Set up Python again',
      project: 'shop',
      recreate: true,
    })
  })

  it('database exists: choose another name', () => {
    const friendly = explain(api('database_exists', 'database "shop" already exists'))
    expect(friendly.problem).toBe('name_taken')
    expect(friendly.sentence).toBe('A database with that name already exists.')
    expect(friendly.fix).toEqual({ kind: 'rename', label: 'Choose another name' })
  })

  it.each([
    ['snapshot_exists', 'A restore point'],
    ['backup_exists', 'A backup'],
    ['filestore_exists', 'Attachments of an old database'],
  ])('%s names what is taken', (code, what) => {
    expect(explain(api(code, 'x')).sentence).toBe(`${what} with that name already exists.`)
  })

  it('missing system library: names it and gives the exact command', () => {
    const message =
      'pip failed with exit status: 1:\nerror: pg_config executable not found\nhint: the PostgreSQL client library (libpq); install with: sudo apt install libpq-dev'
    const friendly = explain({ error: 'requirements_failed', message })
    expect(friendly.problem).toBe('system_library_missing')
    expect(friendly.sentence).toBe('A system library is missing: the PostgreSQL client library (libpq).')
    expect(friendly.steps).toEqual([{ text: 'Install it, then try again:', command: 'sudo apt install libpq-dev' }])
    expect(friendly.details).toBe(message)
  })

  it('missing system library without a known command', () => {
    const friendly = explain('pip failed\nhint: the LDAP library')
    expect(friendly.problem).toBe('system_library_missing')
    expect(friendly.steps[0]?.command).toBeUndefined()
  })

  it('missing Python package', () => {
    const friendly = explain("ModuleNotFoundError: No module named 'phonenumbers'")
    expect(friendly.problem).toBe('python_package_missing')
    expect(friendly.sentence).toBe('The Python package for “phonenumbers” is missing.')
  })

  it('service unreachable: the command to run', () => {
    const friendly = explain(new ApiRequestError(0, 'unreachable', 'Failed to fetch'))
    expect(friendly.problem).toBe('unreachable')
    expect(friendly.steps[0]?.command).toBe('odhive')
  })

  it.each([
    ['database_in_use', 'database_in_use'],
    ['database_job_running', 'database_busy'],
    ['source_missing', 'source_missing'],
    ['git_missing', 'git_missing'],
    ['engine_unavailable', 'engine_unavailable'],
  ])('%s is known', (code, problem) => {
    expect(explain(api(code, 'x')).problem).toBe(problem)
  })

  it('container refusals say what to do and link This machine where it helps', () => {
    const off = explain(api('containers_off', 'containers are turned off'))
    expect(off.problem).toBeNull()
    expect(off.sentence).toBe('Containers are turned off.')
    expect(off.fix).toMatchObject({ kind: 'link', href: '/environment' })
    const engine = explain(api('engine_unavailable', 'no socket'))
    expect(engine.sentence).toBe("OdHive can't reach Docker or Podman.")
    expect(engine.problem).toBe('engine_unavailable')
    expect(helpHref('engine_unavailable')).toBe('/help/troubleshooting#engine_unavailable')
    expect(explain(api('container_in_use', 'stop shop/main first')).steps[0]?.text).toMatch(/Stop the Odoo servers/)
    expect(explain(api('not_ours', 'x')).sentence).toMatch(/not made by OdHive/)
    expect(explain(api('odoo_container_in_use', 'x')).steps[0]?.text).toMatch(/Stop the project’s Odoo servers/)
    expect(explain(api('not_in_container', 'x')).sentence).toMatch(/runs Odoo on this machine/)
    expect(explain(api('setup_running', 'x')).sentence).toMatch(/still setting up/)
    expect(explain(api('no_odoo_image', 'x')).sentence).toMatch(/no Odoo container/)
  })

  it('an unknown problem keeps its message and has no Details', () => {
    const friendly = explain(api('invalid_name', 'Names use letters, digits and _'))
    expect(friendly).toEqual({ problem: null, sentence: 'Names use letters, digits and _', steps: [], fix: null, details: null })
  })

  it('takes plain errors', () => {
    expect(explain(new Error('boom')).sentence).toBe('boom')
  })
})

describe('summary', () => {
  it('joins the sentence, steps and commands', () => {
    expect(summary(explain('x\nhint: libldap; install with: sudo dnf install openldap-devel'))).toBe(
      'A system library is missing: libldap.\nInstall it, then try again:\nsudo dnf install openldap-devel',
    )
  })
})

describe('help links', () => {
  it('every problem links to a Troubleshooting section that exists', () => {
    const ids = new Set(helpTopic('troubleshooting').sections.map((section) => section.id))
    for (const failure of [
      new ApiRequestError(503, 'postgres_unavailable', 'x'),
      new ApiRequestError(409, 'ports_unavailable', 'x'),
      new ApiRequestError(409, 'no_venv', 'x'),
      new ApiRequestError(409, 'database_in_use', 'x'),
      new ApiRequestError(409, 'database_job_running', 'x'),
      'x\nhint: libpq',
      "No module named 'yaml'",
    ]) {
      const problem = explain(failure).problem
      if (problem === null) throw new Error(`not recognised: ${String(failure)}`)
      expect(helpHref(problem)).toBe(`/help/troubleshooting#${problem}`)
      expect(ids.has(problem)).toBe(true)
    }
  })

  it('keeps an API refusal as it is, so its code is read', () => {
    const refusal = new ApiRequestError(503, 'postgres_unavailable', 'down')
    expect(failureOf(refusal)).toBe(refusal)
    expect(explain(failureOf(refusal)).problem).toBe('postgres_down')
    expect(failureOf(42)).toBe('42')
  })
})
