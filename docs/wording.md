# OdHive wording guide

OdHive is used by people who know Odoo well and by people who only want
"Odoo running with my modules". Default screens are written for the second
group; technical terms stay available in tooltips (`title`), help text and
the Advanced sections.

## Rules

1. **Say what happens, in the user's words.** "Save a restore point", not
   "Take a snapshot". "Show database queries in the log", not "SQL log".
2. **One word per thing, everywhere.** Use the table below; don't mix
   "options" and "settings" for the same page.
3. **Technical term second.** When the exact term helps searching or
   matches Odoo's docs, put it after the plain words or in a tooltip:
   "Cut links to the outside" (title: Neutralize), "database filter
   (dbfilter)".
4. **Status is a sentence a person would say.** "Stopped unexpectedly",
   "Couldn't start", not "Crashed" / "Failed to start".
5. **Buttons are verbs.** "Make the copy", "Save restore point",
   "Open Odoo".
6. **No blame, no jargon in errors.** Say what went wrong and what to do;
   the raw message is one click away.
7. **Paths, commands, module and option names stay exact** and in
   monospace — never translate `odoo.conf`, `-u`, `admin_passwd`.
8. **An empty list says what to do next.** "No backups yet. Back up now
   on a database saves an Odoo backup here", not "No backups." Name the
   button to press, in bold, with its exact label.

9. **Known problems go through `web/src/lib/errors/friendly.ts`.** Every
   refusal or failure is shown with `explain`: one sentence ("PostgreSQL
   isn't running, or OdHive can't sign in to it."), what to do (a fix
   button, or exact steps with the command in monospace), and the raw
   message folded behind "Details". A new error code the UI can meet gets a
   case there and a Vitest.

10. **The help names buttons by their exact label too.** The in-app help
    lives in `web/src/lib/help/topics.ts`; when a label changes, change it
    there. A new known problem in `friendly.ts` needs an entry in
    `PROBLEM_HELP` (the type check refuses a missing one). Help text uses
    only `**bold**`, `` `code` `` and `[label](/app/path)` or
    `[label](https://…)`; it is rendered as text, never as HTML.

## Terms

| Say (default views) | Not | Technical (tooltip / Advanced) |
|---|---|---|
| Odoo, Odoo server ("another Odoo server" when a project has several) | instance | instance, instance id |
| Start / Stop / Restart | — | — |
| Open Odoo | Open | `http://127.0.0.1:<port>` |
| Debug mode | Debug | `?debug=assets` |
| Update module | upgrade | restart with `-u <module>` |
| Show details | Advanced (on the dashboard) | port, database, branch, uptime, CPU, memory |
| More | ⋯, Actions | — |
| Stopped unexpectedly | Crashed | exit code, signal |
| Couldn't start | Failed to start | — |
| Running outside OdHive | external | — |
| Odoo settings | Odoo options | `odoo.conf`, options |
| Module folders, Modules | addons, addons path | `addons_path` |
| Python, the project's Python | virtual environment, venv, interpreter | venv, interpreter path |
| This machine | Environment | environment check |
| Back up · Restore · Make a copy · Delete | duplicate, drop | backup, restore, duplicate, drop |
| Restore point · Save restore point · Go back to it | snapshot | snapshot |
| Odoo backup (.zip, with attachments) | — | database + filestore + manifest |
| Database only (.dump) | pg_dump archive | `pg_dump -Fc` |
| Cut links to the outside | Neutralize | neutralize |
| Make it client-safe: Neutralize · + dev logins · + anonymize | Safety level | `--safety neutralize\|dev-logins\|anonymize` |
| Show database queries in the log | SQL log | log handler `odoo.sql_db:DEBUG` |
| When you save a file: Reload Odoo for me · Only restart · Do nothing | Smart Reload: Smart · Restart only · Off | Smart Reload |
| When a Python package is missing: Install it for me · Ask me first · Only tell me | Auto-fix: Automatic · Ask first · Off | auto-fix |
| Extra Odoo command-line arguments | Extra odoo-bin arguments | `odoo-bin` |
| Database filter (dbfilter) | dbfilter | `dbfilter` |

Live database activity (PID, wait events) and the PostgreSQL server log are
troubleshooting tools; their technical labels stay as they are.
