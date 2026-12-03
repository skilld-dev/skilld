import type {
  AgentsResult,
  CheckUpdatesOptions,
  CliCallOptions,
  CliProcessOutput,
  CliResult,
  CliRunOptions,
  CliRunner,
  DetectAgentsOptions,
  InstallSkillsOptions,
  InstallSkillsResult,
  ListSkillsOptions,
  ListSkillsResult,
  RemoveSkillFailure,
  RemoveSkillsOptions,
  RemoveSkillsResult,
  RestoreSkillsOptions,
  RestoreSkillsResult,
  RunSkillOptions,
  RunSkillResult,
  SearchSkillsOptions,
  SearchSkillsResult,
  SkilldCliFailure,
  SkilldCliOptions,
  UpdateCheckResult,
  VerifySkillsOptions,
  VerifySkillsResult,
} from './types'
import { spawn } from 'node:child_process'
import { createRequire } from 'node:module'
import { z } from 'zod'
import {
  agentsDataSchema,
  failureEnvelopeSchema,
  installDataSchema,
  listDataSchema,
  removeDataSchema,
  searchDataSchema,
  successEnvelopeSchema,
  updateCheckDataSchema,
  verifyDataSchema,
} from './types'

export type * from './types'

function ok<T>(value: T): CliResult<T> {
  return { _tag: 'Ok', value }
}

function err(error: SkilldCliFailure): CliResult<never> {
  return { _tag: 'Err', error }
}

function safeJsonParse(raw: string): { _tag: 'Ok', value: unknown } | { _tag: 'Err' } {
  const trimmed = raw.trim()
  if (!trimmed)
    return { _tag: 'Err' }
  return (() => {
    try {
      return { _tag: 'Ok' as const, value: JSON.parse(trimmed) as unknown }
    }
    catch {
      return { _tag: 'Err' as const }
    }
  })()
}

/** Resolve the native `skilld` executable without invoking a shell. */
export function resolveSkilldExecutable(explicit?: string): string {
  if (explicit?.trim())
    return explicit.trim()
  if (process.env.SKILLD_BIN?.trim())
    return process.env.SKILLD_BIN.trim()
  try {
    const require = createRequire(import.meta.url)
    return require.resolve('skilld/bin/skilld.mjs')
  }
  catch {
    // Fall back to `skilld` on PATH when the optional JS launcher package is not co-installed.
    return 'skilld'
  }
}

/** Spawn the native `skilld` executable directly with `shell: false`. */
export const defaultCliRunner: CliRunner = (
  executable: string,
  args: readonly string[],
  options: CliRunOptions,
): Promise<CliProcessOutput> => {
  return new Promise((resolve, reject) => {
    if (options.signal?.aborted) {
      reject(options.signal.reason ?? new Error('Operation aborted'))
      return
    }
    const isJsLauncher = executable.endsWith('.mjs') || executable.endsWith('.js')
    const bin = isJsLauncher ? process.execPath : executable
    const argv = isJsLauncher ? [executable, ...args] : [...args]
    const child = spawn(bin, argv, {
      cwd: options.cwd,
      env: options.env ? { ...process.env, ...options.env } : process.env,
      shell: false,
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    const stdoutChunks: Buffer[] = []
    const stderrChunks: Buffer[] = []
    child.stdout?.on('data', (chunk: Buffer) => stdoutChunks.push(chunk))
    child.stderr?.on('data', (chunk: Buffer) => stderrChunks.push(chunk))

    let settled = false
    const settleReject = (reason: unknown) => {
      if (settled)
        return
      settled = true
      options.signal?.removeEventListener('abort', onAbort)
      reject(reason)
    }
    const settleResolve = (output: CliProcessOutput) => {
      if (settled)
        return
      settled = true
      options.signal?.removeEventListener('abort', onAbort)
      resolve(output)
    }

    const onAbort = () => {
      child.kill('SIGTERM')
      settleReject(options.signal?.reason ?? new Error('Operation aborted'))
    }
    options.signal?.addEventListener('abort', onAbort, { once: true })

    child.on('error', error => settleReject(error))
    child.on('close', (code) => {
      if (options.signal?.aborted) {
        settleReject(options.signal.reason ?? new Error('Operation aborted'))
        return
      }
      settleResolve({
        exitCode: code ?? 1,
        stdout: Buffer.concat(stdoutChunks).toString('utf8'),
        stderr: Buffer.concat(stderrChunks).toString('utf8'),
      })
    })
  })
}

function parseEnvelope<T>(
  command: string,
  output: CliProcessOutput,
  schema: z.ZodType<T>,
  acceptNonZero?: (data: T) => boolean,
): CliResult<T> {
  const stdoutJson = safeJsonParse(output.stdout)
  if (stdoutJson._tag === 'Ok') {
    const parsedSuccess = successEnvelopeSchema.safeParse(stdoutJson.value)
    if (parsedSuccess.success && (output.exitCode === 0 || acceptNonZero)) {
      const data = schema.safeParse(parsedSuccess.data.data)
      if (!data.success) {
        return err({
          _tag: 'ProcessFailure',
          command,
          reason: 'invalid-output',
          message: `skilld ${command} returned data that did not match the expected schema`,
          exitCode: output.exitCode,
          cause: data.error.issues,
        })
      }
      if (output.exitCode === 0 || acceptNonZero?.(data.data))
        return ok(data.data)
    }
  }

  const stderrJson = safeJsonParse(output.stderr)
  if (stderrJson._tag === 'Ok') {
    const parsedFailure = failureEnvelopeSchema.safeParse(stderrJson.value)
    if (parsedFailure.success) {
      return err({
        _tag: 'CommandFailure',
        command,
        code: parsedFailure.data.error.code,
        message: parsedFailure.data.error.message,
        retryable: parsedFailure.data.error.retryable,
        nextStep: parsedFailure.data.error.nextStep,
        exitCode: output.exitCode,
      })
    }
  }

  const detail = output.stderr.trim() || output.stdout.trim() || `exit code ${output.exitCode}`
  return err({
    _tag: 'ProcessFailure',
    command,
    reason: 'invalid-output',
    message: `skilld ${command} failed without a structured JSON answer: ${detail}`,
    exitCode: output.exitCode,
  })
}

interface ExecJsonRequest<T> {
  readonly command: string
  readonly args: readonly string[]
  readonly positionals?: readonly string[]
  readonly schema: z.ZodType<T>
  readonly base: SkilldCliOptions
  readonly call: CliCallOptions | undefined
  readonly acceptNonZero?: (data: T) => boolean
}

async function execJson<T>(request: ExecJsonRequest<T>): Promise<CliResult<T>> {
  const { command, args, positionals, schema, base, call, acceptNonZero } = request
  const executable = resolveSkilldExecutable(call?.executable ?? base.executable)
  const runner = call?.runner ?? base.runner ?? defaultCliRunner
  const mergedEnv = base.env || call?.env ? { ...base.env, ...call?.env } : undefined
  const runOptions: CliRunOptions = {
    cwd: call?.cwd ?? base.cwd,
    env: mergedEnv,
    signal: call?.signal,
  }
  const cliArgs = positionals && positionals.length > 0
    ? [...args, '--json', '--', ...positionals]
    : [...args, '--json']

  const outcome = await runner(executable, cliArgs, runOptions).then(
    output => ({ _tag: 'Ok' as const, output }),
    (cause: unknown) => ({ _tag: 'Err' as const, cause }),
  )
  if (outcome._tag === 'Err') {
    const aborted = call?.signal?.aborted === true
    const errorCode = (outcome.cause as { code?: string } | undefined)?.code
    const reason = aborted
      ? 'aborted'
      : errorCode === 'ENOENT'
        ? 'not-found'
        : 'spawn'
    return err({
      _tag: 'ProcessFailure',
      command,
      reason,
      message: outcome.cause instanceof Error ? outcome.cause.message : String(outcome.cause),
      cause: outcome.cause,
    })
  }
  return parseEnvelope(command, outcome.output, schema, acceptNonZero)
}

function isTwoSegmentRepo(value: string): boolean {
  const withoutRef = value.split('#')[0] ?? ''
  const parts = withoutRef.split('/')
  return parts.length === 2 && Boolean(parts[0]) && Boolean(parts[1])
}

function isMultiSkillRef(source: string): boolean {
  const trimmed = source.trim()
  if (trimmed.startsWith('@'))
    return true
  if (trimmed.startsWith('gh:'))
    return isTwoSegmentRepo(trimmed.slice('gh:'.length))
  if (trimmed.startsWith('github:'))
    return isTwoSegmentRepo(trimmed.slice('github:'.length))
  if (trimmed.startsWith('.') || trimmed.startsWith('/') || trimmed.startsWith('~') || trimmed.includes(':'))
    return false
  return isTwoSegmentRepo(trimmed)
}

export interface SkilldCli {
  getSupportedAgents: (options?: DetectAgentsOptions) => Promise<CliResult<AgentsResult>>
  detectAgents: (options?: DetectAgentsOptions) => Promise<CliResult<AgentsResult>>
  installSkills: (source: string, options?: InstallSkillsOptions) => Promise<CliResult<InstallSkillsResult>>
  restoreSkills: (options?: RestoreSkillsOptions) => Promise<CliResult<RestoreSkillsResult>>
  listSkills: (options?: ListSkillsOptions) => Promise<CliResult<ListSkillsResult>>
  removeSkills: (names: readonly string[], options?: RemoveSkillsOptions) => Promise<CliResult<RemoveSkillsResult>>
  searchSkills: (query: string, options?: SearchSkillsOptions) => Promise<CliResult<SearchSkillsResult>>
  verifySkills: (options?: VerifySkillsOptions) => Promise<CliResult<VerifySkillsResult>>
  checkUpdates: (options?: CheckUpdatesOptions) => Promise<CliResult<UpdateCheckResult>>
  runSkill: (source: string, options?: RunSkillOptions) => Promise<CliResult<RunSkillResult>>
}

/**
 * Programmatic TypeScript client over the native `skilld` CLI (`--json`).
 * Every call returns a tagged `CliResult` and never prompts or writes to stdout/stderr.
 */
export function createSkilldCli(base: SkilldCliOptions = {}): SkilldCli {
  return {
    getSupportedAgents(options?: DetectAgentsOptions) {
      const args = ['agents']
      if (options?.scope === 'global')
        args.push('--global')
      return execJson({ command: 'agents', args, schema: agentsDataSchema, base, call: options })
    },

    detectAgents(options?: DetectAgentsOptions) {
      const args = ['agents', '--detected']
      if (options?.scope === 'global')
        args.push('--global')
      return execJson({ command: 'agents', args, schema: agentsDataSchema, base, call: options })
    },

    async installSkills(source: string, options?: InstallSkillsOptions): Promise<CliResult<InstallSkillsResult>> {
      const useAdd = Boolean(options?.skills?.length || options?.all || isMultiSkillRef(source))
      const subcommand = useAdd ? 'add' : 'install'
      const args = [subcommand]
      if (options?.scope === 'global')
        args.push('--global')
      for (const agent of options?.agents ?? [])
        args.push('--agent', agent)
      if (options?.mode)
        args.push('--mode', options.mode)
      if (options?.direct)
        args.push('--direct')
      if (options?.allow?.length)
        args.push('--allow', options.allow.join(','))
      if (options?.rename)
        args.push('--rename', options.rename)
      if (useAdd) {
        if (options?.skills?.length) {
          for (const pattern of options.skills)
            args.push('--skill', pattern)
        }
        else if (options?.all !== false) {
          args.push('--all')
        }
      }
      const result = await execJson({
        command: subcommand,
        args,
        positionals: [source],
        schema: installDataSchema,
        base,
        call: options,
        acceptNonZero: useAdd ? data => (data.failed?.length ?? 0) > 0 : undefined,
      })
      if (result._tag === 'Err')
        return result
      return ok({
        scope: result.value.scope,
        installed: result.value.installed ?? [],
        failed: result.value.failed ?? [],
      })
    },

    async restoreSkills(options?: RestoreSkillsOptions): Promise<CliResult<RestoreSkillsResult>> {
      const args = ['install']
      if (options?.scope === 'global')
        args.push('--global')
      for (const agent of options?.agents ?? [])
        args.push('--agent', agent)
      if (options?.mode)
        args.push('--mode', options.mode)
      if (options?.direct)
        args.push('--direct')
      if (options?.dryRun)
        args.push('--dry-run')
      if (options?.frozenLockfile)
        args.push('--frozen-lockfile')
      const result = await execJson({ command: 'install', args, schema: installDataSchema, base, call: options })
      if (result._tag === 'Err')
        return result
      return ok({
        scope: result.value.scope,
        dryRun: result.value.dryRun ?? Boolean(options?.dryRun),
        frozenLockfile: result.value.frozenLockfile ?? Boolean(options?.frozenLockfile),
        installed: result.value.installed ?? [],
        entries: result.value.entries ?? [],
      })
    },

    listSkills(options?: ListSkillsOptions) {
      const args = ['list']
      if (options?.scope === 'global')
        args.push('--global')
      else if (options?.scope === 'all')
        args.push('--all')
      for (const agent of options?.agents ?? [])
        args.push('--agent', agent)
      return execJson({ command: 'list', args, schema: listDataSchema, base, call: options })
    },

    async removeSkills(names: readonly string[], options?: RemoveSkillsOptions): Promise<CliResult<RemoveSkillsResult>> {
      const scope = options?.scope ?? 'project'
      const removed: string[] = []
      const failed: RemoveSkillFailure[] = []
      for (const name of names) {
        const args = ['remove']
        if (scope === 'global')
          args.push('--global')
        const result = await execJson({
          command: 'remove',
          args,
          positionals: [name],
          schema: removeDataSchema,
          base,
          call: options,
        })
        if (result._tag === 'Ok') {
          removed.push(...result.value.removed)
        }
        else if (result.error._tag === 'CommandFailure') {
          failed.push({
            skill: name,
            code: result.error.code,
            message: result.error.message,
          })
        }
        else {
          return result
        }
      }
      return ok({ scope, removed, failed })
    },

    searchSkills(query: string, options?: SearchSkillsOptions) {
      const args = ['search']
      if (options?.limit !== undefined)
        args.push('--limit', String(options.limit))
      return execJson({ command: 'search', args, positionals: [query], schema: searchDataSchema, base, call: options })
    },

    verifySkills(options?: VerifySkillsOptions) {
      const args = ['verify']
      return execJson({
        command: 'verify',
        args,
        positionals: options?.skill ? [options.skill] : undefined,
        schema: verifyDataSchema,
        base,
        call: options,
      })
    },

    checkUpdates(options?: CheckUpdatesOptions) {
      const args = ['update', '--check']
      if (options?.source)
        args.push('--source', options.source)
      return execJson({
        command: 'update',
        args,
        positionals: options?.skill ? [options.skill] : undefined,
        schema: updateCheckDataSchema,
        base,
        call: options,
        acceptNonZero: () => true,
      })
    },

    runSkill(source: string, options?: RunSkillOptions) {
      const args = ['run']
      for (const file of options?.files ?? [])
        args.push('--file', file)
      if (options?.revision)
        args.push('--revision', options.revision)
      if (options?.direct)
        args.push('--direct')
      if (options?.allow?.length)
        args.push('--allow', options.allow.join(','))
      return execJson({ command: 'run', args, positionals: [source], schema: zRecordSchema, base, call: options })
    },
  }
}

const zRecordSchema = z.record(z.string(), z.unknown())

const defaultCli = createSkilldCli()

export const getSupportedAgents = defaultCli.getSupportedAgents
export const detectAgents = defaultCli.detectAgents
export const installSkills = defaultCli.installSkills
export const restoreSkills = defaultCli.restoreSkills
export const listSkills = defaultCli.listSkills
export const removeSkills = defaultCli.removeSkills
export const searchSkills = defaultCli.searchSkills
export const verifySkills = defaultCli.verifySkills
export const checkUpdates = defaultCli.checkUpdates
export const runSkill = defaultCli.runSkill
