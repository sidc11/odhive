// Types of the OdHive REST API. `schema.d.ts` and `openapi.json` are
// generated from the server (`pnpm api:gen`); never edit them by hand.
import type { components, operations, paths } from './schema'

export type { components, operations, paths }

type Schemas = components['schemas']

/** Every API route is below this prefix. */
export const API_PREFIX = '/api/v1'

/** Header (value `1`) every request other than GET/HEAD must carry. */
export const MUTATION_HEADER = 'X-OdHive'

export type ApiError = Schemas['ErrorBody']
export type Health = Schemas['Health']
/** A question an AI tool asks the developer through `odhive mcp`. */
export type McpAsk = Schemas['Ask']
/** One AI tool call `odhive mcp` handled, arguments masked. */
export type McpActivity = Schemas['McpActivity']
/** What AI tools may do: `[mcp]` in `config.toml`. */
export type McpAccess = Schemas['McpSettings']
/** How to connect one AI tool to `odhive mcp`: command and config snippet. */
export type McpSetup = Schemas['McpSetup']
export type SourceEntry = Schemas['SourceEntry']
export type NewSource = Schemas['NewSource']
export type SchemaInfo = Schemas['SchemaInfo']
export type OdooOption = Schemas['OdooOption']
export type Project = Schemas['Project']
export type ModuleEntry = Schemas['ModuleEntry']
/** The module browser: every module of a project's addons path. */
export type ModuleIndexList = Schemas['ModuleIndexList']
export type ModuleSummary = Schemas['ModuleSummary']
export type ModuleDetail = Schemas['ModuleDetail']
export type ModuleDatabase = Schemas['ModuleDatabase']
export type ModuleDbState = Schemas['ModuleDbState']
export type DependencyNode = Schemas['DependencyNode']
export type IndexedModule = Schemas['IndexedModule']
export type ModuleSource = Schemas['ModuleSource']
export type ModuleState = Schemas['ModuleState']
export type DependencyProblem = Schemas['DependencyProblem']
export type CreateProject = Schemas['CreateProject']
export type NewInstance = Schemas['NewInstance']
export type PythonList = Schemas['PythonList']
export type PythonInfo = Schemas['PythonInfo']
/** Environment check: PostgreSQL, Python, wkhtmltopdf, git, uv. */
export type EnvCheckReport = Schemas['EnvCheckReport']
export type EnvCheck = Schemas['EnvCheck']
export type EnvStatus = Schemas['EnvStatus']
export type EnvFix = Schemas['EnvFix']
export type EnvCheckId = Schemas['EnvCheckId']
export type EnvContainerOption = Schemas['EnvContainerOption']
/** Projects' Odoo in a container (`/odoo-containers`). */
export type OdooContainers = Schemas['OdooContainers']
export type OdooProjectView = Schemas['OdooProjectView']
export type OdooContainerView = Schemas['OdooContainerView']
export type InstanceView = Schemas['InstanceView']
export type InstanceInfo = Schemas['InstanceInfo']
export type InstanceUsage = Schemas['InstanceUsage']
export type PortChange = Schemas['PortChange']
export type GitHead = Schemas['GitHead']
export type ExternalRun = Schemas['ExternalRun']
export type Status = Schemas['Status']
export type StopResult = Schemas['StopResult']
export type ExitInfo = Schemas['ExitInfo']
export type Candidate = Schemas['Candidate']
export type ReloadMode = Schemas['ReloadMode']
export type AutofixMode = Schemas['AutofixMode']
/** Per-instance settings edited in the settings drawer. */
export type InstanceSettings = Schemas['InstanceSettings']
export type InstanceSettingsInfo = Schemas['InstanceSettingsInfo']
export type ProjectOptions = Schemas['ProjectOptions']
export type OptionsUpdate = Schemas['OptionsUpdate']
export type ConfPreview = Schemas['ConfPreview']
export type ImportedOptions = Schemas['ImportedOptions']
export type LogPage = Schemas['LogPage']
export type LogRecord = Schemas['Record']
/** The PostgreSQL server log of a project's server. */
export type PostgresLog = Schemas['PostgresLog']
export type PostgresActivity = Schemas['Activity']
export type PostgresSession = Schemas['Session']
export type PostgresLogStatus = Schemas['PostgresLogStatus']
export type PostgresLogSource = Schemas['PostgresLogSource']

/** WebSocket of live logs and instance events (below the API prefix). */
export const WS_PATH = `${API_PREFIX}/ws`

/** What the web UI sends over the WebSocket. */
export type ClientMessage = Schemas['ClientMessage']
/** What the server sends over the WebSocket. */
export type ServerMessage = Schemas['ServerMessage']
export type ManagerEvent = Schemas['ManagerEvent']
/** What to install for a missing system library, as text. */
export type Hint = Schemas['Hint']

/** Background work (source clones, project setups) and its progress. */
export type Job = Schemas['Job']
export type JobEvent = Schemas['JobEvent']
export type JobStep = Schemas['JobStep']
export type CloneSource = Schemas['CloneSource']
export type SetupRequest = Schemas['SetupRequest']

/** Databases of a project, their backups and snapshots. */
export type Database = Schemas['Database']
export type DatabaseList = Schemas['DatabaseList']
export type CreateDatabase = Schemas['CreateDatabase']
export type DeleteDatabase = Schemas['DeleteDatabase']
export type DuplicateDatabase = Schemas['DuplicateDatabase']
/** How far a database was made client-safe, and what that changed. */
export type SafetyLevel = Schemas['SafetyLevel']
export type SafetyStep = Schemas['SafetyStep']
export type SafetyReport = Schemas['SafetyReport']
export type DatabaseSafety = Schemas['DatabaseSafety']
/** What is still live in a database an instance is about to start on. */
export type ProductionCheck = Schemas['ProductionCheck']
export type BackupFormat = Schemas['BackupFormat']
export type Backup = Schemas['Backup']
export type BackupSettings = Schemas['BackupSettings']
export type Snapshot = Schemas['Snapshot']
export type JobKind = Schemas['JobKind']

/** PostgreSQL servers OdHive runs in Docker / Podman. */
export type Containers = Schemas['Containers']
export type OdooImageView = Schemas['OdooImageView']
export type OdooRuntimeSwitched = Schemas['OdooRuntimeSwitched']
export type ContainerView = Schemas['ContainerView']
export type PgVersion = Schemas['PgVersion']
export type EngineView = Schemas['EngineView']
export type JobResult = Schemas['JobResult']

/** Mail caught by a project's mail catcher. */
export type MailList = Schemas['MailList']
export type MailMessage = Schemas['MailMessage']
export type StoredMail = Schemas['StoredMail']
export type Mailbox = Schemas['Mailbox']
export type MailSettings = Schemas['MailSettings']
export type MailEvent = Schemas['MailEvent']

/** One-time code that signs a browser in at `path` (`/login?t=…`). */
export type LoginCode = Schemas['LoginCode']

/** Test runs of a project (`/test-runs`) and watch mode (`/test-watch`). */
export type RunRecord = Schemas['RunRecord']
export type RunStatus = Schemas['RunStatus']
export type TestScope = Schemas['Scope']
export type StartTestRun = Schemas['StartTestRun']
export type TestResults = Schemas['TestResults']
export type TestResult = Schemas['TestResult']
export type TestStatus = Schemas['TestStatus']
export type TestCounts = Schemas['Counts']
export type TestFailure = Schemas['Failure']
export type TestEvent = Schemas['TestEvent']
export type TestStep = Schemas['TestStep']
export type TestWatchInfo = Schemas['TestWatchInfo']
export type SourceLocation = Schemas['Location']

/** Features of a project (`/features`): a branch with its own database. */
export type Feature = Schemas['Feature']
export type FeatureInfo = Schemas['FeatureInfo']
export type FeatureRepo = Schemas['FeatureRepo']
export type FeatureList = Schemas['FeatureList']
export type FeatureDatabase = Schemas['FeatureDatabase']
export type FeatureStep = Schemas['FeatureStep']
export type CreateFeature = Schemas['CreateFeature']
export type FinishFeature = Schemas['FinishFeature']
export type SwitchFeature = Schemas['SwitchFeature']
export type SwitchPreview = Schemas['SwitchPreview']
export type SwitchStep = Schemas['SwitchStep']
export type SwitchOutcome = Schemas['SwitchOutcome']
export type RepoPreview = Schemas['RepoPreview']
export type RepoState = Schemas['RepoState']
export type DirtyFile = Schemas['DirtyFile']
/** What importing a preset would do on this machine (nothing has run). */
export type ImportReview = Schemas['ImportReview']
export type RepoPreset = Schemas['RepoPreset']
export type ImportStep = Schemas['ImportStep']
