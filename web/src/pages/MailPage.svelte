<script lang="ts">
  import { onMount } from 'svelte'
  import { filled } from '../lib/buttons'
  import { formatBytes, formatTime } from '../lib/format'
  import {
    hiddenRecipients,
    InboxStore,
    mailboxText,
    senderText,
    subjectText,
    type InboxApi,
    type MailAlerts,
  } from '../lib/mail/mail.svelte'
  import Modal from '../lib/shell/Modal.svelte'
  import Skeleton from '../lib/shell/Skeleton.svelte'
  import { api as defaultApi, mailAlerts } from '../lib/stores'

  let {
    project,
    api = defaultApi,
    alerts = mailAlerts,
  }: {
    project: string
    api?: InboxApi
    alerts?: Pick<MailAlerts, 'listen' | 'seen' | 'viewing' | 'notify' | 'permission' | 'setNotify'>
  } = $props()

  // The page is keyed by project (App.svelte), so one store per mount.
  // svelte-ignore state_referenced_locally
  const store = new InboxStore(api, project)

  onMount(() => {
    void store.load()
    const off = alerts.listen((event) => store.apply(event))
    alerts.viewing = project
    alerts.seen(project)
    const onvisible = (): void => {
      if (document.visibilityState === 'visible') alerts.seen(project)
    }
    document.addEventListener('visibilitychange', onvisible)
    return () => {
      off()
      if (alerts.viewing === project) alerts.viewing = null
      document.removeEventListener('visibilitychange', onvisible)
      store.dispose()
    }
  })

  const info = $derived(store.list.status === 'ready' ? store.list.value : null)
  const open = $derived(store.message?.status === 'ready' ? store.message.value : null)
  let confirmClear = $state(false)

  const button =
    'inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-line px-3 text-sm font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const small =
    'inline-flex min-h-8 items-center justify-center rounded-md border border-line px-2 text-xs font-medium hover:bg-surface-sunken disabled:cursor-not-allowed disabled:opacity-50'
  const danger = filled(button, 'border-transparent bg-state-crashed text-surface hover:opacity-90')
  const tab =
    'inline-flex min-h-8 items-center rounded-md px-3 text-sm font-medium text-fg-muted hover:text-fg aria-selected:bg-surface-sunken aria-selected:text-fg'
</script>

<div class="flex flex-col gap-1">
  <h1 class="text-2xl font-semibold tracking-tight">Mail</h1>
  <p class="text-sm text-fg-muted">Mail this project's Odoo sends, kept here instead of going out.</p>
</div>

<section aria-label="Mail catcher" class="mt-4 flex flex-wrap items-center gap-x-6 gap-y-3 rounded-lg border border-line bg-surface-raised px-4 py-3">
  <label class="flex items-center gap-2 text-sm font-medium">
    <input
      type="checkbox"
      role="switch"
      class="size-4"
      checked={store.settings?.catch ?? false}
      disabled={store.settings === null || store.saving}
      onchange={(event) => void store.setCatch(event.currentTarget.checked)}
    />
    Catch this project's mail
  </label>
  <span class="text-sm text-fg-muted" data-testid="catcher-state">
    {#if info?.catching && info.port}
      Listening on 127.0.0.1:{info.port}. Restart running Odoo servers to send here.
    {:else if info?.catching}
      On; starts with the next Odoo start.
    {:else if info}
      Off: Odoo sends mail with its own settings.
    {/if}
  </span>
  {#if alerts.permission !== 'unsupported'}
    <label class="flex items-center gap-2 text-sm">
      <input
        type="checkbox"
        class="size-4"
        checked={alerts.notify}
        disabled={alerts.permission === 'denied'}
        onchange={(event) => void alerts.setNotify(event.currentTarget.checked)}
      />
      Desktop notification on new mail
      {#if alerts.permission === 'denied'}<span class="text-fg-muted">(blocked by the browser)</span>{/if}
    </label>
  {/if}
  <div class="ml-auto flex items-center gap-3">
    {#if info}
      <span class="text-sm text-fg-muted tabular-nums">
        {info.total} {info.total === 1 ? 'message' : 'messages'} · {formatBytes(info.total_bytes)}
      </span>
    {/if}
    <button type="button" class={small} disabled={!info || info.total === 0} onclick={() => (confirmClear = true)}>
      Delete all…
    </button>
  </div>
</section>

{#if store.error}
  <p class="mt-3 text-sm text-state-crashed" role="alert">{store.error}</p>
{/if}

<div class="mt-4 grid min-h-[28rem] gap-4 lg:grid-cols-[minmax(18rem,2fr)_3fr]">
  <section aria-label="Messages" class="flex min-w-0 flex-col rounded-lg border border-line bg-surface-raised">
    <div class="border-b border-line p-2">
      <label class="sr-only" for="mail-search">Search mail</label>
      <input
        id="mail-search"
        type="search"
        placeholder="Search subject, sender, recipient"
        maxlength="200"
        class="w-full rounded-md border border-line bg-surface px-2 py-1.5 text-sm"
        value={store.query}
        oninput={(event) => store.search(event.currentTarget.value)}
      />
    </div>
    {#if store.list.status === 'loading'}
      <Skeleton label="Loading mail…" shape="rows" class="p-3" />
    {:else if store.list.status === 'error'}
      <div class="flex flex-col items-start gap-3 p-3">
        <p class="text-sm text-state-crashed" role="alert">{store.list.message}</p>
        <button type="button" class={button} onclick={() => store.reload()}>Try again</button>
      </div>
    {:else if store.mails.length === 0}
      <p class="p-3 text-sm text-fg-muted">
        {#if store.query.trim() !== ''}
          No message matches.
        {:else if info?.catching}
          No mail yet. Mail Odoo sends (a password reset, an invoice) shows up here.
        {:else}
          No mail. Turn the catcher on to keep this project's mail here.
        {/if}
      </p>
    {:else}
      <ul class="flex flex-col divide-y divide-line overflow-y-auto">
        {#each store.mails as mail (mail.id)}
          <li>
            <button
              type="button"
              class="flex w-full flex-col gap-0.5 px-3 py-2 text-left hover:bg-surface-sunken aria-[current=true]:bg-surface-sunken"
              aria-current={store.selected === mail.id ? 'true' : undefined}
              onclick={() => void store.select(mail.id)}
            >
              <span class="flex items-baseline gap-2">
                <span class="min-w-0 flex-1 truncate text-sm font-medium">{senderText(mail)}</span>
                <span class="shrink-0 text-xs text-fg-muted tabular-nums">{formatTime(mail.received_ms)}</span>
              </span>
              <span class="flex items-baseline gap-2">
                <span class="min-w-0 flex-1 truncate text-sm">{subjectText(mail.subject)}</span>
                {#if mail.attachments > 0}
                  <span class="shrink-0 text-xs text-fg-muted" title="Attachments">📎 {mail.attachments}</span>
                {/if}
              </span>
              <span class="truncate text-xs text-fg-muted">{mail.preview}</span>
            </button>
          </li>
        {/each}
      </ul>
      {#if store.hasMore}
        <div class="border-t border-line p-2">
          <button type="button" class={small} disabled={store.loadingMore} onclick={() => void store.more()}>
            {store.loadingMore ? 'Loading…' : 'Show more'}
          </button>
        </div>
      {/if}
    {/if}
  </section>

  <section aria-label="Message" class="flex min-w-0 flex-col rounded-lg border border-line bg-surface-raised">
    {#if store.message === null}
      <p class="p-4 text-sm text-fg-muted">Choose a message to read it.</p>
    {:else if store.message.status === 'loading'}
      <Skeleton label="Loading the message…" shape="rows" class="p-4" />
    {:else if store.message.status === 'error'}
      <p class="p-4 text-sm text-state-crashed" role="alert">{store.message.message}</p>
    {:else if open}
      {const hidden = $derived(hiddenRecipients(open))}
      <header class="flex flex-col gap-2 border-b border-line p-4">
        <h2 class="text-lg font-semibold tracking-tight break-words">{subjectText(open.subject)}</h2>
        <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-sm">
          <dt class="text-fg-muted">From</dt>
          <dd class="break-all">{open.from.map(mailboxText).join(', ') || '—'}</dd>
          <dt class="text-fg-muted">To</dt>
          <dd class="break-all">{open.to.map(mailboxText).join(', ') || '—'}</dd>
          {#if open.cc.length > 0}
            <dt class="text-fg-muted">Cc</dt>
            <dd class="break-all">{open.cc.map(mailboxText).join(', ')}</dd>
          {/if}
          {#if hidden.length > 0}
            <dt class="text-fg-muted">Bcc</dt>
            <dd class="break-all">{hidden.join(', ')}</dd>
          {/if}
          {#if open.reply_to.length > 0}
            <dt class="text-fg-muted">Reply-To</dt>
            <dd class="break-all">{open.reply_to.map(mailboxText).join(', ')}</dd>
          {/if}
          <dt class="text-fg-muted">Date</dt>
          <dd>{formatTime(open.date ? open.date * 1000 : open.received_ms)}</dd>
        </dl>
        <div class="flex flex-wrap items-center gap-2">
          {#if open.html}
            <div role="tablist" aria-label="Show the message as" class="flex gap-1">
              <button type="button" role="tab" class={tab} aria-selected={store.view === 'text'} onclick={() => (store.view = 'text')}
                >Text</button
              >
              <button type="button" role="tab" class={tab} aria-selected={store.view === 'html'} onclick={() => (store.view = 'html')}
                >HTML</button
              >
            </div>
          {/if}
          <span class="flex-1"></span>
          <a class={small} href={store.rawUrl(open.id)} download="{open.id}.eml">Download .eml</a>
          <button type="button" class={small} onclick={() => void store.remove(open.id)}>Delete</button>
        </div>
      </header>

      {#if store.view === 'html' && open.html}
        <!-- Its own document: no scripts, forms, refreshes or remote content (server CSP + sandbox). -->
        <iframe
          title="HTML of the message"
          sandbox=""
          referrerpolicy="no-referrer"
          src={store.htmlUrl(open.id)}
          class="min-h-[24rem] w-full flex-1 rounded-b-lg bg-white"
        ></iframe>
      {:else}
        <pre class="flex-1 overflow-auto p-4 font-sans text-sm whitespace-pre-wrap break-words" data-testid="mail-text">{open.text ??
            ''}</pre>
      {/if}

      {#if open.attachment_list.length > 0}
        <section aria-label="Attachments" class="border-t border-line p-4">
          <h3 class="mb-2 text-sm font-medium">Attachments</h3>
          <ul class="flex flex-wrap gap-2">
            {#each open.attachment_list as attachment (attachment.index)}
              <li>
                <a class={small} href={store.attachmentUrl(open.id, attachment.index)} download={attachment.name}>
                  {attachment.name} · {formatBytes(attachment.size)}
                </a>
              </li>
            {/each}
          </ul>
        </section>
      {/if}

      <details class="border-t border-line p-4 text-sm">
        <summary class="cursor-pointer text-fg-muted">All headers</summary>
        <dl class="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 font-mono text-xs">
          {#each open.headers as [name, value], i (i)}
            <dt class="text-fg-muted">{name}</dt>
            <dd class="break-all">{value}</dd>
          {/each}
        </dl>
      </details>
    {/if}
  </section>
</div>

{#if confirmClear}
  <Modal title="Delete all mail of {project}?" onclose={() => (confirmClear = false)}>
    <p class="text-sm">Every caught message of this project is deleted. This cannot be undone.</p>
    {#snippet footer()}
      <button type="button" class={button} onclick={() => (confirmClear = false)}>Cancel</button>
      <button
        type="button"
        class={danger}
        onclick={() => {
          confirmClear = false
          void store.clear()
        }}>Delete all</button
      >
    {/snippet}
  </Modal>
{/if}
