<script lang="ts">
  // The client-safe level of a restore, a copy or a make-safe: one radio per
  // level, and in advanced mode the steps the chosen level runs.
  import {
    SAFETY_LEVEL_HELP,
    SAFETY_LEVEL_LABELS,
    SAFETY_LEVELS,
    SAFETY_STEP_LABELS,
    safetySteps,
    type SafetyChoice,
  } from './safety'

  let {
    choice = $bindable(),
    offerNone = true,
    noneLabel = 'Keep its links to the outside',
    noneHelp = 'Mail servers, scheduled actions and payment providers stay as they are. Only for a database that is not a client’s.',
    showSteps = false,
    disabled = false,
  }: {
    choice: SafetyChoice
    /** Whether "keep as is" is one of the choices. */
    offerNone?: boolean
    noneLabel?: string
    noneHelp?: string
    /** Lists the steps of the chosen level (advanced mode). */
    showSteps?: boolean
    disabled?: boolean
  } = $props()

  const steps = $derived(choice === 'none' ? [] : safetySteps(choice))
  const check = 'mt-0.5 accent-accent'
</script>

<fieldset class="flex flex-col gap-2" data-testid="safety-choice">
  <legend class="mb-2 text-sm font-medium" title="Safety level">Make it client-safe</legend>
  {#each SAFETY_LEVELS as level (level)}
    <label class="flex items-start gap-2 text-sm">
      <input type="radio" name="safety-level" value={level} class={check} bind:group={choice} {disabled} />
      <span>
        <span class="block font-medium">{SAFETY_LEVEL_LABELS[level]}</span>
        <span class="block text-fg-muted">{SAFETY_LEVEL_HELP[level]}</span>
      </span>
    </label>
  {/each}
  {#if offerNone}
    <label class="flex items-start gap-2 text-sm">
      <input type="radio" name="safety-level" value="none" class={check} bind:group={choice} {disabled} />
      <span>
        <span class="block font-medium">{noneLabel}</span>
        <span class="block text-fg-muted">{noneHelp}</span>
      </span>
    </label>
  {/if}
  {#if showSteps && choice !== 'none'}
    <div class="rounded-md border border-line p-3" data-testid="safety-steps">
      <p class="text-sm font-medium">After Odoo's neutralize, OdHive runs {steps.length} steps in one transaction:</p>
      <ol class="mt-1 list-decimal pl-5 text-sm text-fg-muted">
        {#each steps as step (step)}<li data-step={step}>{SAFETY_STEP_LABELS[step]}</li>{/each}
      </ol>
      <p class="mt-1 text-sm text-fg-muted">A step whose module is not installed is skipped and the report says so.</p>
    </div>
  {/if}
</fieldset>
