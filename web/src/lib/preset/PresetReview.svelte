<script lang="ts">
  // The review screen's body: everything importing a preset would do on this
  // computer, in order, and what must be fixed first. Everything in it comes
  // from a file someone sent: it is shown as plain text, never as HTML.
  import type { ImportReview, ImportStep } from '../api'

  let { review }: { review: ImportReview } = $props()

  const RELOAD: Record<string, string> = {
    auto: 'Smart Reload on',
    restart: 'Smart Reload restarts the server on every change',
    off: 'Smart Reload off',
  }

  function describe(step: ImportStep): string {
    switch (step.kind) {
      case 'create_project':
        return `Create the project ${step.name} in ${step.folder}, using the source ${step.community}${
          step.enterprise ? ` and the Enterprise source ${step.enterprise}` : ''
        }`
      case 'clone_repo':
        return `Clone ${step.url} (branch ${step.branch}) into ${step.folder}`
      case 'postgres_container':
        return `Create a PostgreSQL ${step.major} container, or use the one you have`
      case 'odoo_container':
        return `Build the Odoo container image (Python ${step.python})`
      case 'python_env':
        return step.python
          ? `Create the project's Python ${step.python} environment`
          : "Create the project's Python environment with the newest supported Python on this computer"
      case 'install_packages':
        return "Install Odoo's Python packages (the source's requirements.txt) into it"
      case 'write_options': {
        const sections = step.sections.length > 0 ? ` and ${step.section_entries} in ${step.sections.join(', ')}` : ''
        return `Write ${step.options} Odoo setting${step.options === 1 ? '' : 's'}${sections} to odoo.conf`
      }
      case 'dev_settings':
        return `${RELOAD[step.reload] ?? step.reload}; mail catcher ${step.mail_catcher ? 'on' : 'off'}`
    }
  }
</script>

<div data-testid="preset-review">
  <p class="text-sm">
    Odoo {review.odoo_version}
    {review.edition === 'enterprise' ? 'Enterprise' : 'Community'}, Odoo runs {review.odoo_run === 'container'
      ? 'in a container'
      : 'on this computer'}, PostgreSQL {review.postgres_run === 'container' ? 'in a container' : 'on this computer'}.
  </p>
  {#if review.description}
    <p class="mt-2 whitespace-pre-line text-sm text-fg-muted" data-testid="preset-description">{review.description}</p>
  {/if}
  <h3 class="mt-3 text-sm font-medium">What the import will do</h3>
  <ol class="mt-1 list-decimal pl-5 text-sm">
    {#each review.steps as step, i (i)}
      <li class="break-all">{describe(step)}</li>
    {/each}
  </ol>
  <p class="mt-2 text-xs text-fg-muted">
    Nothing runs until you confirm. A preset never runs scripts or hooks, and git runs no hooks while cloning.
  </p>
  {#if review.blockers.length > 0}
    <div role="alert" class="mt-3 rounded-md border border-line p-3">
      <h3 class="text-sm font-medium">Fix these first</h3>
      <ul class="mt-1 list-disc pl-5 text-sm">
        {#each review.blockers as blocker, i (i)}
          <li>{blocker}</li>
        {/each}
      </ul>
    </div>
  {/if}
</div>
