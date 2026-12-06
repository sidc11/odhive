// The app's shared state, and the wiring between the WebSocket and the
// stores.
import { InstanceActions } from './actions.svelte'
import { ApiClient } from './api/client'
import { ContainersStore } from './containers/containers.svelte'
import { OdooContainersStore } from './containers/odoo-containers.svelte'
import { EnvironmentStore } from './environment.svelte'
import { FixRunner } from './errors/fixes.svelte'
import { FeatureDialogs, FeatureStore } from './features/features.svelte'
import { JobsStore } from './jobs.svelte'
import { LiveConnection } from './live.svelte'
import { MailAlerts } from './mail/mail.svelte'
import { ActivityStore } from './mcp/activity.svelte'
import { AsksStore } from './mcp/asks.svelte'
import { StreamPool } from './logs/pool'
import { Notifier } from './notices'
import { PaletteStore } from './palette/palette.svelte'
import { ProjectsStore } from './projects.svelte'
import { routeHref, router } from './router.svelte'
import { SettingsDrawerStore } from './settings/settings.svelte'
import { ShortcutsStore } from './shortcuts/shortcuts.svelte'
import { ToastStore } from './toasts.svelte'
import { UpdateDialogStore } from './update/update.svelte'
import { UsageStore } from './usage.svelte'

export const api = new ApiClient()
export const toasts = new ToastStore()
export const projects = new ProjectsStore(api)
export const jobs = new JobsStore()
export const connection = new LiveConnection()
/** Live logs, one stream per instance shared by every view of it. */
export const logStreams = new StreamPool(connection)
export const usage = new UsageStore(api)
export const settingsDrawer = new SettingsDrawerStore()
export const fixes = new FixRunner(
  api,
  jobs,
  toasts,
  (href) => router.navigate(href),
  (project, instance) => settingsDrawer.show(project, instance, 'port'),
)
export const actions = new InstanceActions(api, projects, toasts, fixes)
export const environment = new EnvironmentStore(api)
/** PostgreSQL in a container (off by default). */
export const containers = new ContainersStore(api, jobs)
/** Projects' Odoo containers (off with the rest of the container feature). */
export const odooContainers = new OdooContainersStore(api, jobs)
export const palette = new PaletteStore()
export const updateDialog = new UpdateDialogStore()
export const shortcuts = new ShortcutsStore()
/** Each project's features (git branch + database) and their jobs. */
export const features = new FeatureStore(api, jobs)
/** The feature switch dialog (project header, Features page, Ctrl+K). */
export const featureDialogs = new FeatureDialogs()
/** New-mail counts and notifications of every project's mail catcher. */
export const mailAlerts = new MailAlerts({ open: (project) => router.navigate(routeHref({ name: 'mail', project })) })

/** Questions AI tools ask the developer through `odhive mcp`. */
export const mcpAsks = new AsksStore(api, toasts)
/** Every call AI tools made through `odhive mcp`, and Disconnect all. */
export const mcpActivity = new ActivityStore(api, toasts)

/** Wait after a stale event before asking for a snapshot (events come in bursts). */
export const RESYNC_DELAY_MS = 200

export interface Stores {
  connection: LiveConnection
  projects: ProjectsStore
  jobs: JobsStore
  notifier: Pick<Notifier, 'handle'>
  mail: Pick<MailAlerts, 'apply'>
}

/**
 * Loads the projects, opens the WebSocket and keeps the stores current.
 * Returns the function that disconnects.
 */
export function connectStores(stores: Stores = defaultStores()): () => void {
  const { connection, projects, jobs, notifier, mail } = stores
  let opened = false
  let resync: ReturnType<typeof setTimeout> | null = null

  const offOpen = connection.onopen(() => {
    connection.send({ op: 'subscribe_events' })
    connection.send({ op: 'subscribe_jobs' })
    connection.send({ op: 'subscribe_mail' })
    // Anything may have changed while disconnected (projects added, …).
    if (opened) void projects.load()
    opened = true
  })
  const offMessage = connection.onmessage((message) => {
    projects.apply(message)
    jobs.apply(message)
    notifier.handle(message)
    mail.apply(message)
  })
  // Subscribing again answers with a fresh snapshot.
  projects.onstale = () => {
    resync ??= setTimeout(() => {
      resync = null
      connection.send({ op: 'subscribe_events' })
    }, RESYNC_DELAY_MS)
  }
  const onvisible = (): void => {
    if (document.visibilityState === 'visible') connection.retryNow()
  }
  document.addEventListener('visibilitychange', onvisible)

  void projects.load()
  connection.start()

  return () => {
    offOpen()
    offMessage()
    projects.onstale = () => {}
    if (resync !== null) clearTimeout(resync)
    document.removeEventListener('visibilitychange', onvisible)
    connection.stop()
  }
}

function defaultStores(): Stores {
  return { connection, projects, jobs, notifier: new Notifier(toasts, api, (href) => router.navigate(href)),
    mail: mailAlerts,
  }
}
