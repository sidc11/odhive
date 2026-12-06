<script lang="ts">
  import { onMount } from 'svelte'
  import CommandPalette from './lib/palette/CommandPalette.svelte'
  import ProductionCheckDialog from './lib/databases/ProductionCheckDialog.svelte'
  import { router } from './lib/router.svelte'
  import SettingsDrawer from './lib/settings/SettingsDrawer.svelte'
  import AppShell from './lib/shell/AppShell.svelte'
  import Toaster from './lib/shell/Toaster.svelte'
  import { actions, api, connectStores, featureDialogs, features, mcpAsks, projects, toasts, updateDialog } from './lib/stores'
  import AskDialog from './lib/mcp/AskDialog.svelte'
  import SwitchFeatureDialog from './lib/features/SwitchFeatureDialog.svelte'
  import ShortcutsDialog from './lib/shortcuts/ShortcutsDialog.svelte'
  import UpdateModuleDialog from './lib/update/UpdateModuleDialog.svelte'
  import ConfigPage from './pages/ConfigPage.svelte'
  import Dashboard from './pages/Dashboard.svelte'
  import DatabasesPage from './pages/DatabasesPage.svelte'
  import FeaturesPage from './pages/FeaturesPage.svelte'
  import Environment from './pages/Environment.svelte'
  import AiActivityPage from './pages/AiActivityPage.svelte'
  import HelpPage from './pages/HelpPage.svelte'
  import AboutPage from './pages/AboutPage.svelte'
  import { helpTopic } from './lib/help/topics'
  import InstancePage from './pages/InstancePage.svelte'
  import LogsPage from './pages/LogsPage.svelte'
  import MailPage from './pages/MailPage.svelte'
  import ModulesPage from './pages/ModulesPage.svelte'
  import NewFromPreset from './pages/NewFromPreset.svelte'
  import NewProject from './pages/NewProject.svelte'
  import NotFound from './pages/NotFound.svelte'
  import ProjectPage from './pages/ProjectPage.svelte'
  import TestsPage from './pages/TestsPage.svelte'

  const route = $derived(router.route)

  const title = $derived.by(() => {
    switch (route.name) {
      case 'dashboard':
        return 'OdHive'
      case 'new_project':
        return 'New project · OdHive'
      case 'new_from_preset':
        return 'New project from preset · OdHive'
      case 'environment':
        return 'Environment · OdHive'
      case 'ai_activity':
        return 'AI activity · OdHive'
      case 'project':
        return `${route.project} · OdHive`
      case 'instance':
        return `${route.project}/${route.instance} · OdHive`
      case 'config':
        return `${route.project} options · OdHive`
      case 'databases':
        return `${route.project} databases · OdHive`
      case 'mail':
        return `${route.project} mail · OdHive`
      case 'modules':
        return `${route.project} modules · OdHive`
      case 'tests':
        return `${route.project} tests · OdHive`
      case 'features':
        return `${route.project} features · OdHive`
      case 'logs':
        return 'Logs · OdHive'
      case 'help':
        return route.topic === null ? 'Help · OdHive' : `${helpTopic(route.topic).title} · Help · OdHive`
      case 'about':
        return 'About · OdHive'
      case 'not_found':
        return 'Not found · OdHive'
    }
  })

  onMount(() => {
    const disconnect = connectStores()
    const stopAsks = mcpAsks.start()
    return () => {
      disconnect()
      stopAsks()
    }
  })
</script>

<svelte:head>
  <title>{title}</title>
</svelte:head>

<AppShell>
  {#if route.name === 'dashboard'}
    <Dashboard />
  {:else if route.name === 'new_project'}
    <NewProject />
  {:else if route.name === 'new_from_preset'}
    {#key route.from}<NewFromPreset from={route.from} />{/key}
  {:else if route.name === 'environment'}
    <Environment />
  {:else if route.name === 'ai_activity'}
    <AiActivityPage />
  {:else if route.name === 'project'}
    <ProjectPage name={route.project} />
  {:else if route.name === 'instance'}
    <InstancePage project={route.project} instance={route.instance} />
  {:else if route.name === 'config'}
    {#key route.project}
      <ConfigPage project={route.project} />
    {/key}
  {:else if route.name === 'databases'}
    {#key route.project}
      <DatabasesPage project={route.project} />
    {/key}
  {:else if route.name === 'mail'}
    {#key route.project}
      <MailPage project={route.project} />
    {/key}
  {:else if route.name === 'modules'}
    {#key route.project}
      <ModulesPage project={route.project} />
    {/key}
  {:else if route.name === 'tests'}
    {#key route.project}
      <TestsPage project={route.project} />
    {/key}
  {:else if route.name === 'features'}
    {#key route.project}
      <FeaturesPage project={route.project} />
    {/key}
  {:else if route.name === 'logs'}
    <LogsPage panes={route.panes} />
  {:else if route.name === 'help'}
    <HelpPage topic={route.topic} />
  {:else if route.name === 'about'}
    <AboutPage />
  {:else}
    <NotFound path={route.path} />
  {/if}
</AppShell>

<CommandPalette />
<SettingsDrawer />
<ShortcutsDialog />
{#if updateDialog.target}
  {#key updateDialog.target}
    <UpdateModuleDialog server={updateDialog.target} onclose={() => updateDialog.hide()} {api} {projects} {actions} />
  {/key}
{/if}
{#if featureDialogs.target}
  {#key featureDialogs.target}
    <SwitchFeatureDialog
      project={featureDialogs.target.project}
      to={featureDialogs.target.to}
      store={features}
      onclose={() => featureDialogs.hide()}
    />
  {/key}
{/if}
{#if actions.productionWarning}
  {#key actions.productionWarning}
    <ProductionCheckDialog
      warning={actions.productionWarning}
      onmakesafe={() => void actions.makeSafeNow()}
      onanyway={() => void actions.startAnyway()}
      oncancel={() => actions.cancelProductionWarning()}
    />
  {/key}
{/if}
{#if mcpAsks.current}
  {#key mcpAsks.current.ask.id}
    <AskDialog store={mcpAsks} item={mcpAsks.current} />
  {/key}
{/if}
<Toaster {toasts} />
