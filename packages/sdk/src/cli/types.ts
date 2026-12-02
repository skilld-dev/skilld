import { z } from 'zod'

export type CliResult<TValue, TError = SkilldCliFailure>
  = | { readonly _tag: 'Ok', readonly value: TValue }
    | { readonly _tag: 'Err', readonly error: TError }

export type InstallScope = 'project' | 'global'
export type InstallMode = 'copy' | 'symlink'
export type SkillStatus = 'tracked' | 'modified' | 'missing'
export type SourceStatus = 'verified' | 'local' | 'unverified'

/** The skilld CLI returned a structured error envelope. */
export interface CommandFailure {
  readonly _tag: 'CommandFailure'
  readonly command: string
  readonly code: string
  readonly message: string
  readonly retryable: boolean
  readonly nextStep?: string
  readonly exitCode: number
}

/** Spawning or decoding the skilld CLI process failed before a typed answer arrived. */
export interface ProcessFailure {
  readonly _tag: 'ProcessFailure'
  readonly command: string
  readonly reason: 'not-found' | 'aborted' | 'spawn' | 'invalid-output'
  readonly message: string
  readonly exitCode?: number
  readonly cause?: unknown
}

export type SkilldCliFailure = CommandFailure | ProcessFailure

export interface CliProcessOutput {
  readonly exitCode: number
  readonly stdout: string
  readonly stderr: string
}

export interface CliRunOptions {
  readonly cwd?: string
  readonly env?: Readonly<Record<string, string | undefined>>
  readonly signal?: AbortSignal
}

export type CliRunner = (
  executable: string,
  args: readonly string[],
  options: CliRunOptions,
) => Promise<CliProcessOutput>

export interface SkilldCliOptions {
  /** Path to the native `skilld` executable. Defaults to `SKILLD_BIN` or `skilld` on PATH. */
  readonly executable?: string
  /** Working directory for project-scoped operations. Defaults to `process.cwd()`. */
  readonly cwd?: string
  /** Additional environment variables passed to the CLI process (e.g. `SKILLD_DATA_DIR`, `SKILLD_TOKEN`). */
  readonly env?: Readonly<Record<string, string | undefined>>
  /** Custom process runner for testing or alternative host bindings. */
  readonly runner?: CliRunner
}

export interface CliCallOptions {
  readonly cwd?: string
  readonly env?: Readonly<Record<string, string | undefined>>
  readonly signal?: AbortSignal
  readonly executable?: string
  readonly runner?: CliRunner
}

export interface AgentInfo {
  readonly id: string
  readonly displayName: string
  readonly projectSkillsDir: string
  readonly globalSkillsDir: string | null
  readonly detection: 'detected' | 'explicit'
  readonly detected: boolean
}

export interface AgentsResult {
  readonly scope: InstallScope
  readonly detectedOnly: boolean
  readonly agents: readonly AgentInfo[]
}

export interface LockedSourceLocal {
  readonly type: 'local'
  readonly path: string
}

export interface LockedSourceBundled {
  readonly type: 'bundledSkilld'
}

export interface LockedSourceRemote {
  readonly type: 'remote'
  readonly source: string
  readonly commitSha: string
  readonly skillPath: string
}

export type LockedSource = LockedSourceLocal | LockedSourceBundled | LockedSourceRemote

export interface InstalledSkillTarget {
  readonly agent: string
  readonly mode: InstallMode
  readonly path: string
}

export interface InstalledSkillInfo {
  readonly name: string
  readonly scope: InstallScope
  readonly path: string
  readonly status: SkillStatus
  readonly source: LockedSource
  readonly sourceStatus: SourceStatus
  readonly renamedFrom?: string
  readonly targets: readonly InstalledSkillTarget[]
}

export interface LockFilePaths {
  readonly project: string
  readonly global: string
}

export interface ListSkillsOptions extends CliCallOptions {
  readonly scope?: InstallScope | 'all'
  readonly agents?: readonly string[]
}

export interface ListSkillsResult {
  readonly scope: InstallScope | 'all'
  readonly skills: readonly InstalledSkillInfo[]
  readonly lockFiles: LockFilePaths
}

export interface InstalledSkillSummary {
  readonly name: string
  readonly targetPaths: readonly string[]
  readonly source: LockedSource
  readonly sourceStatus: SourceStatus
  readonly renamedFrom?: string
  readonly pageUrl?: string
  readonly nameWarning?: string
}

export interface InstallFailureEntry {
  readonly skill: string
  readonly code: string
  readonly message: string
}

export interface InstallSkillsOptions extends CliCallOptions {
  readonly scope?: InstallScope
  readonly agents?: readonly string[]
  readonly mode?: InstallMode
  readonly direct?: boolean
  readonly allow?: readonly string[]
  readonly rename?: string
  /** Skill names or glob patterns when installing from a repository, curator, or collection ref. */
  readonly skills?: readonly string[]
  /** Install every listed Skill from a multi-skill ref without prompts. */
  readonly all?: boolean
}

export interface InstallSkillsResult {
  readonly scope: InstallScope
  readonly installed: readonly InstalledSkillSummary[]
  readonly failed: readonly InstallFailureEntry[]
}

export interface RestoreSkillsOptions extends CliCallOptions {
  readonly scope?: InstallScope
  readonly agents?: readonly string[]
  readonly mode?: InstallMode
  readonly direct?: boolean
  readonly dryRun?: boolean
  readonly frozenLockfile?: boolean
}

export interface RestorePlanEntry {
  readonly name: string
  readonly status: 'current' | 'modified' | 'missing'
  readonly source: LockedSource
  readonly sourceStatus: SourceStatus
  readonly renamedFrom?: string
  readonly targets: readonly InstalledSkillTarget[]
}

export interface RestoreSkillsResult {
  readonly scope: InstallScope
  readonly dryRun: boolean
  readonly frozenLockfile: boolean
  readonly installed: readonly InstalledSkillSummary[]
  readonly entries: readonly RestorePlanEntry[]
}

export interface RemoveSkillsOptions extends CliCallOptions {
  readonly scope?: InstallScope
}

export interface RemoveSkillFailure {
  readonly skill: string
  readonly code: string
  readonly message: string
}

export interface RemoveSkillsResult {
  readonly scope: InstallScope
  readonly removed: readonly string[]
  readonly failed: readonly RemoveSkillFailure[]
}

export interface SearchSkillsOptions extends CliCallOptions {
  readonly limit?: number
}

export interface SearchSkillHit {
  readonly name: string
  readonly selector: string
  readonly description: string | null
  readonly owner: string
  readonly repository: string
  readonly stargazerCount: number
  readonly pageUrl: string | null
}

export interface SearchSkillsResult {
  readonly query: string
  readonly items: readonly SearchSkillHit[]
  readonly total: number
}

export interface VerifySkillsOptions extends CliCallOptions {
  readonly skill?: string
}

export interface VerifySkillEntry {
  readonly name: string
  readonly sourceStatus: SourceStatus
  readonly status: 'verified' | 'checked'
}

export interface VerifySkillsResult {
  readonly skills: readonly VerifySkillEntry[]
}

export interface CheckUpdatesOptions extends CliCallOptions {
  readonly skill?: string
  readonly source?: string
}

export interface UpdateCheckResult {
  readonly items: readonly Record<string, unknown>[]
}

export interface RunSkillOptions extends CliCallOptions {
  readonly files?: readonly string[]
  readonly revision?: string
  readonly direct?: boolean
  readonly allow?: readonly string[]
}

export type RunSkillResult = Record<string, unknown>

export interface DetectAgentsOptions extends CliCallOptions {
  readonly scope?: InstallScope
}

const lockedSourceSchema: z.ZodType<LockedSource> = z.discriminatedUnion('type', [
  z.object({ type: z.literal('local'), path: z.string() }),
  z.object({ type: z.literal('bundledSkilld') }),
  z.object({
    type: z.literal('remote'),
    source: z.string(),
    commitSha: z.string(),
    skillPath: z.string(),
  }),
])

const sourceStatusSchema = z.enum(['verified', 'local', 'unverified'])
const installScopeSchema = z.enum(['project', 'global'])
const installModeSchema = z.enum(['copy', 'symlink'])

const targetSchema: z.ZodType<InstalledSkillTarget> = z.object({
  agent: z.string(),
  mode: installModeSchema,
  path: z.string(),
})

export const agentsDataSchema: z.ZodType<AgentsResult> = z.object({
  scope: installScopeSchema,
  detectedOnly: z.boolean(),
  agents: z.array(z.object({
    id: z.string(),
    displayName: z.string(),
    projectSkillsDir: z.string(),
    globalSkillsDir: z.string().nullable(),
    detection: z.enum(['detected', 'explicit']),
    detected: z.boolean(),
  })),
})

export const listDataSchema: z.ZodType<ListSkillsResult> = z.object({
  scope: z.enum(['project', 'global', 'all']),
  skills: z.array(z.object({
    name: z.string(),
    scope: installScopeSchema,
    path: z.string(),
    status: z.enum(['tracked', 'modified', 'missing']),
    source: lockedSourceSchema,
    sourceStatus: sourceStatusSchema,
    renamedFrom: z.string().optional(),
    targets: z.array(targetSchema),
  })),
  lockFiles: z.object({
    project: z.string(),
    global: z.string(),
  }),
})

export const installedSummarySchema: z.ZodType<InstalledSkillSummary> = z.object({
  name: z.string(),
  targetPaths: z.array(z.string()),
  source: lockedSourceSchema,
  sourceStatus: sourceStatusSchema,
  renamedFrom: z.string().optional(),
  pageUrl: z.string().optional(),
  nameWarning: z.string().optional(),
})

export const installDataSchema = z.object({
  scope: installScopeSchema,
  dryRun: z.boolean().optional(),
  frozenLockfile: z.boolean().optional(),
  installed: z.array(installedSummarySchema).optional(),
  failed: z.array(z.object({
    skill: z.string(),
    code: z.string(),
    message: z.string(),
  })).optional(),
  entries: z.array(z.object({
    name: z.string(),
    status: z.enum(['current', 'modified', 'missing']),
    source: lockedSourceSchema,
    sourceStatus: sourceStatusSchema,
    renamedFrom: z.string().optional(),
    targets: z.array(targetSchema),
  })).optional(),
})

export const removeDataSchema = z.object({
  scope: installScopeSchema,
  removed: z.array(z.string()),
})

export const searchDataSchema: z.ZodType<SearchSkillsResult> = z.object({
  query: z.string(),
  items: z.array(z.object({
    name: z.string(),
    selector: z.string(),
    description: z.string().nullable(),
    owner: z.string(),
    repository: z.string(),
    stargazerCount: z.number(),
    pageUrl: z.string().nullable(),
  })),
  total: z.number(),
})

export const verifyDataSchema: z.ZodType<VerifySkillsResult> = z.object({
  skills: z.array(z.object({
    name: z.string(),
    sourceStatus: sourceStatusSchema,
    status: z.enum(['verified', 'checked']),
  })),
})

export const updateCheckDataSchema: z.ZodType<UpdateCheckResult> = z.object({
  items: z.array(z.record(z.string(), z.unknown())),
})

export const successEnvelopeSchema = z.object({
  schemaVersion: z.literal(1),
  _tag: z.literal('Success'),
  command: z.string(),
  data: z.unknown(),
})

export const failureEnvelopeSchema = z.object({
  schemaVersion: z.literal(1),
  _tag: z.enum(['UsageError', 'OperationError']),
  error: z.object({
    code: z.string(),
    message: z.string(),
    retryable: z.boolean().default(false),
    nextStep: z.string().optional(),
  }),
})
