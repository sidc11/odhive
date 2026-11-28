<script lang="ts">
  import { untrack } from 'svelte'
  import type { ApiClient } from '../api/client'
  import { api as defaultApi, logStreams, toasts } from '../stores'
  import { DEFAULT_SOURCES, SOURCE_CHIPS, type SourceChip } from './filter'
  import LogView from './LogView.svelte'
  import { MergedFeed } from './merge.svelte'
  import type { StreamPool } from './pool'
  import { PostgresLogStream } from './postgres.svelte'
  import type { FileLink } from './traceback'

  let {
    project,
    instance,
    pool = logStreams,
    api = defaultApi,
    interval,
  }: {
    project: string
    instance: string
    pool?: StreamPool
    api?: Pick<ApiClient, 'openFile' | 'postgresLog'>
    /** Poll interval of the PostgreSQL log (ms), for tests. */
    interval?: number
  } = $props()

  async function open(link: FileLink): Promise<void> {
    try {
      await api.openFile(project, { path: link.path, line: link.line })
    } catch (error) {
      toasts.push({
        kind: 'error',
        title: `Could not open ${link.path.split('/').at(-1) ?? link.path}:${link.line}`,
        body: error instanceof Error ? error.message : String(error),
        key: 'open-file',
      })
    }
  }

  // The parent keys this component by instance, so the props never change.
  const stream = untrack(() => pool.acquire(project, instance))
  const feed = new MergedFeed(stream)

  $effect(() => () => {
    feed.stop()
    pool.release(stream)
  })

  let sources = $state.raw(new Set<SourceChip>(DEFAULT_SOURCES))
  const merging = $derived(sources.has('postgres'))
  /** The PostgreSQL log, read while its chip is on. */
  let postgres = $state.raw<PostgresLogStream | null>(null)

  $effect(() => {
    if (!merging) return
    const log = untrack(() => new PostgresLogStream((query) => api.postgresLog(project, query), { interval }))
    postgres = log
    log.start()
    untrack(() => feed.attach(log, 'postgres'))
    return () => {
      log.stop()
      postgres = null
      feed.detach()
    }
  })

  $effect(() => {
    void stream.version
    void postgres?.version
    void postgres?.running
    untrack(() => feed.pull())
  })

  const notice = $derived.by(() => {
    if (!postgres) return null
    if (postgres.error) return `PostgreSQL log: could not read it (${postgres.error}).`
    const info = postgres.info
    if (!info) return 'PostgreSQL log: reading…'
    if (info.status !== 'ok') return `PostgreSQL log: ${info.message ?? 'not available'}${info.hint ? ` ${info.hint}` : ''}`
    return null
  })
</script>

<LogView
  stream={feed}
  label={`Log of ${project}/${instance}`}
  source={{ project, instance }}
  sourceChips={SOURCE_CHIPS}
  bind:sources
  {notice}
  onopen={(link) => void open(link)}
/>
