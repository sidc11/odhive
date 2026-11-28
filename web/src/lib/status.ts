import type { InstanceView, Project } from './api'

/** What an instance is doing, as the UI shows it. */
export type InstanceState =
  | 'starting'
  | 'running'
  | 'stopping'
  | 'stopped'
  | 'crashed'
  | 'failed_to_start'
  /** Runs outside this service (e.g. `odhive start` in a terminal). */
  | 'external'

export const STATE_LABELS: Record<InstanceState, string> = {
  starting: 'Starting',
  running: 'Running',
  stopping: 'Stopping',
  stopped: 'Stopped',
  crashed: 'Stopped unexpectedly',
  failed_to_start: "Couldn't start",
  external: 'Running outside OdHive',
}

export function instanceState(view: InstanceView): InstanceState {
  if (view.live) return view.live.status.state
  if (view.external) return 'external'
  return 'stopped'
}

/** Has a process (or is about to): counts as "up" in summaries. */
export function isUp(state: InstanceState): boolean {
  return state === 'starting' || state === 'running' || state === 'stopping' || state === 'external'
}

export function upCount(project: Project): number {
  return project.instances.filter((view) => isUp(instanceState(view))).length
}

/** The HTTP port it runs (or would run) on, if known. */
export function instancePort(view: InstanceView): number | null {
  return view.live?.http_port ?? view.external?.http_port ?? view.http_port ?? null
}

/** Status as a sentence: "Running on port 8069", "Stopped unexpectedly". */
export function statusSentence(view: InstanceView): string {
  const state = instanceState(view)
  const port = view.live?.http_port ?? view.external?.http_port ?? null
  switch (state) {
    case 'running':
      return port === null ? 'Running' : `Running on port ${port}`
    case 'external':
      return port === null ? 'Running outside OdHive' : `Running outside OdHive on port ${port}`
    case 'starting':
      return 'Starting…'
    case 'stopping':
      return 'Stopping…'
    default:
      return STATE_LABELS[state]
  }
}

/** It ended badly: the log says why. */
export function endedBadly(state: InstanceState): boolean {
  return state === 'crashed' || state === 'failed_to_start'
}

/** Which actions make sense now (cards and palette agree). */
export interface AllowedActions {
  start: boolean
  stop: boolean
  restart: boolean
  /** Restart (or start) with `-u`; not for a server run outside OdHive. */
  update: boolean
}

export function allowedActions(project: Project, view: InstanceView): AllowedActions {
  const state = instanceState(view)
  return {
    start: !isUp(state) && project.has_venv && !project.error,
    stop: state === 'starting' || state === 'running' || state === 'external',
    restart: state === 'starting' || state === 'running',
    update: state !== 'external' && state !== 'stopping' && project.has_venv && !project.error,
  }
}
