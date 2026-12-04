<script lang="ts">
  import type { SafetyReport } from '../api'
  import { SAFETY_LEVEL_LABELS, safetyLines } from './safety'

  let { report }: { report: SafetyReport } = $props()

  const lines = $derived(safetyLines(report))
  const changed = $derived(lines.filter((l) => !l.skipped).length)
</script>

<section class="mt-4 rounded-md border border-line p-3" aria-label="Client-safe report" data-testid="safety-report">
  <h3 class="text-sm font-medium">Made client-safe: {SAFETY_LEVEL_LABELS[report.level] ?? report.level}</h3>
  <p class="text-sm text-fg-muted">
    {changed} of {lines.length} steps ran{#if report.applied_at}, {report.applied_at}{/if}. The report is kept in the
    database.
  </p>
  <ul class="mt-2 flex flex-col gap-1 text-sm">
    {#each lines as line (line.step)}
      <li class="flex justify-between gap-3" data-step={line.step} data-skipped={line.skipped}>
        <span>{line.label}</span>
        <span class="shrink-0 text-right {line.skipped ? 'text-fg-muted' : ''}">{line.outcome}</span>
      </li>
    {/each}
  </ul>
</section>
