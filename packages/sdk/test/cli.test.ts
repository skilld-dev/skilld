import type { CliRunner } from '../src/cli/index'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { createSkilldCli } from '../src/cli/index'

const repoRoot = resolve(fileURLToPath(new URL('../../..', import.meta.url)))
const nativeBinary = join(
  repoRoot,
  'target',
  'debug',
  process.platform === 'win32' ? 'skilld.exe' : 'skilld',
)

describe('skilld-sdk/cli runner contract', () => {
  it('routes multi-skill refs and glob selectors to add and returns typed results', async () => {
    const calls: { executable: string, args: readonly string[] }[] = []
    const runner: CliRunner = async (executable, args) => {
      calls.push({ executable, args })
      return {
        exitCode: 0,
        stdout: JSON.stringify({
          schemaVersion: 1,
          _tag: 'Success',
          command: 'add',
          data: {
            scope: 'project',
            installed: [{
              name: 'core-lint',
              targetPaths: ['/project/.agents/skills/core-lint'],
              source: {
                type: 'remote',
                source: 'skilld:acme/skills/core-lint',
                commitSha: '1'.repeat(40),
                skillPath: 'skills/core-lint',
              },
              sourceStatus: 'verified',
            }],
            failed: [],
          },
          notices: [],
        }),
        stderr: '',
      }
    }

    const cli = createSkilldCli({ executable: '/fake/skilld', runner })
    const result = await cli.installSkills('acme/skills', {
      agents: ['codex'],
      skills: ['core-*'],
    })

    expect(result._tag).toBe('Ok')
    if (result._tag === 'Ok') {
      expect(result.value.installed[0]?.name).toBe('core-lint')
      expect(result.value.failed).toEqual([])
    }
    expect(calls[0]?.args).toEqual([
      'add',
      '--agent',
      'codex',
      '--skill',
      'core-*',
      '--json',
      '--',
      'acme/skills',
    ])
  })

  it('decodes CommandFailure when retryable is omitted and ProcessFailure for spawn errors', async () => {
    const errorRunner: CliRunner = async () => ({
      exitCode: 2,
      stdout: '',
      stderr: JSON.stringify({
        schemaVersion: 1,
        _tag: 'UsageError',
        error: {
          code: 'INVALID_TARGET',
          message: 'unknown Agent target: curser. Did you mean cursor?',
        },
      }),
    })

    const cli = createSkilldCli({ executable: '/fake/skilld', runner: errorRunner })
    const invalid = await cli.installSkills('./local', { agents: ['curser'] })
    expect(invalid).toEqual({
      _tag: 'Err',
      error: {
        _tag: 'CommandFailure',
        command: 'install',
        code: 'INVALID_TARGET',
        message: 'unknown Agent target: curser. Did you mean cursor?',
        retryable: false,
        nextStep: undefined,
        exitCode: 2,
      },
    })

    const missingRunner: CliRunner = async () => {
      const error = Object.assign(new Error('spawn ENOENT'), { code: 'ENOENT' })
      throw error
    }
    const missingCli = createSkilldCli({ executable: '/missing/skilld', runner: missingRunner })
    const missing = await missingCli.getSupportedAgents()
    expect(missing._tag).toBe('Err')
    if (missing._tag === 'Err') {
      expect(missing.error._tag).toBe('ProcessFailure')
      if (missing.error._tag === 'ProcessFailure')
        expect(missing.error.reason).toBe('not-found')
    }
  })

  it('places -- before leading-dash positional args and rejects non-zero add with empty failed', async () => {
    const calls: (readonly string[])[] = []
    const runner: CliRunner = async (_bin, args) => {
      calls.push(args)
      return {
        exitCode: 1,
        stdout: JSON.stringify({
          schemaVersion: 1,
          _tag: 'Success',
          command: 'add',
          data: {
            scope: 'project',
            installed: [],
            failed: [],
          },
          notices: [],
        }),
        stderr: '',
      }
    }
    const cli = createSkilldCli({ executable: '/fake/skilld', runner })
    const maskedFailure = await cli.installSkills('acme/skills', { all: true })
    expect(maskedFailure._tag).toBe('Err')
    if (maskedFailure._tag === 'Err')
      expect(maskedFailure.error._tag).toBe('ProcessFailure')

    await cli.installSkills('--global')
    expect(calls[1]).toEqual(['install', '--json', '--', '--global'])

    await cli.searchSkills('--help', { limit: 5 })
    expect(calls[2]).toEqual(['search', '--limit', '5', '--json', '--', '--help'])

    await cli.installSkills('gh:acme/skills')
    expect(calls[3]).toEqual(['add', '--all', '--json', '--', 'gh:acme/skills'])

    await cli.installSkills('github:acme/skills')
    expect(calls[4]).toEqual(['add', '--all', '--json', '--', 'github:acme/skills'])

    await cli.installSkills('github:acme/skills/core-lint')
    expect(calls[5]).toEqual(['install', '--json', '--', 'github:acme/skills/core-lint'])
  })

  it('reports mid-flight AbortSignal cancellations as ProcessFailure with reason aborted', async () => {
    const dir = await mkdtemp(join(tmpdir(), 'skilld-sdk-abort-'))
    const script = join(dir, 'hang.mjs')
    try {
      await writeFile(script, 'setTimeout(() => {}, 10_000)\n')
      const cli = createSkilldCli({ executable: script })
      const controller = new AbortController()
      const pending = cli.getSupportedAgents({ signal: controller.signal })
      setTimeout(() => controller.abort(new Error('cancelled by caller')), 50)
      const result = await pending
      expect(result._tag).toBe('Err')
      if (result._tag === 'Err') {
        expect(result.error._tag).toBe('ProcessFailure')
        if (result.error._tag === 'ProcessFailure')
          expect(result.error.reason).toBe('aborted')
      }
    }
    finally {
      await rm(dir, { recursive: true, force: true })
    }
  })

  it('collects per-skill CommandFailure items in removeSkills', async () => {
    const runner: CliRunner = async (_bin, args) => {
      const skill = args.at(-1)
      if (skill === 'present') {
        return {
          exitCode: 0,
          stdout: JSON.stringify({
            schemaVersion: 1,
            _tag: 'Success',
            command: 'remove',
            data: { scope: 'project', removed: ['present'] },
            notices: [],
          }),
          stderr: '',
        }
      }
      return {
        exitCode: 1,
        stdout: '',
        stderr: JSON.stringify({
          schemaVersion: 1,
          _tag: 'OperationError',
          error: {
            code: 'SKILL_NOT_FOUND',
            message: 'Skill absent is not installed',
          },
        }),
      }
    }
    const cli = createSkilldCli({ executable: '/fake/skilld', runner })
    const result = await cli.removeSkills(['present', 'absent'])
    expect(result).toEqual({
      _tag: 'Ok',
      value: {
        scope: 'project',
        removed: ['present'],
        failed: [{
          skill: 'absent',
          code: 'SKILL_NOT_FOUND',
          message: 'Skill absent is not installed',
        }],
      },
    })
  })
})

describe.runIf(existsSync(nativeBinary))('skilld-sdk/cli end-to-end against native binary', () => {
  it('detects agents, installs with rename, lists status/targets, verifies, checks restore, and removes', async () => {
    const root = await mkdtemp(join(tmpdir(), 'skilld-sdk-cli-'))
    const project = join(root, 'project')
    const dataDir = join(root, 'data')
    const homeDir = join(root, 'home')
    const sourceDir = join(root, 'source', 'demo-skill')
    try {
      await mkdir(join(project, '.cursor'), { recursive: true })
      await mkdir(homeDir, { recursive: true })
      await mkdir(sourceDir, { recursive: true })
      await writeFile(
        join(sourceDir, 'SKILL.md'),
        '---\nname: demo-skill\ndescription: SDK CLI test fixture.\n---\n\nFollow these steps.\n',
      )

      const cli = createSkilldCli({
        executable: nativeBinary,
        cwd: project,
        env: {
          HOME: homeDir,
          SKILLD_DATA_DIR: dataDir,
          SKILLD_NO_UPGRADE: '1',
          SKILLD_NO_WEEKLY: '1',
        },
      })

      const supported = await cli.getSupportedAgents()
      expect(supported._tag).toBe('Ok')
      if (supported._tag === 'Ok') {
        expect(supported.value.agents.length).toBeGreaterThanOrEqual(79)
        expect(supported.value.agents.some(agent => agent.id === 'universal')).toBe(true)
      }

      const detected = await cli.detectAgents()
      expect(detected._tag).toBe('Ok')
      if (detected._tag === 'Ok') {
        expect(detected.value.agents.map(agent => agent.id)).toContain('cursor')
      }

      const installed = await cli.installSkills(sourceDir, {
        agents: ['codex'],
        rename: 'custom-demo',
      })
      expect(installed._tag).toBe('Ok')
      if (installed._tag === 'Ok') {
        expect(installed.value.installed[0]?.name).toBe('custom-demo')
        expect(installed.value.installed[0]?.renamedFrom).toBe('demo-skill')
      }

      const listed = await cli.listSkills()
      expect(listed._tag).toBe('Ok')
      if (listed._tag === 'Ok') {
        expect(listed.value.skills).toHaveLength(1)
        expect(listed.value.skills[0]?.name).toBe('custom-demo')
        expect(listed.value.skills[0]?.status).toBe('tracked')
        expect(listed.value.skills[0]?.renamedFrom).toBe('demo-skill')
        expect(listed.value.skills[0]?.targets[0]?.agent).toBe('codex')
        expect(listed.value.lockFiles.project.endsWith('skilld-lock.yaml')).toBe(true)
      }

      const verified = await cli.verifySkills()
      expect(verified._tag).toBe('Ok')
      if (verified._tag === 'Ok')
        expect(verified.value.skills[0]?.status).toBe('checked')

      const dryRun = await cli.restoreSkills({ dryRun: true })
      expect(dryRun._tag).toBe('Ok')
      if (dryRun._tag === 'Ok') {
        expect(dryRun.value.dryRun).toBe(true)
        expect(dryRun.value.entries[0]?.status).toBe('current')
      }

      const frozen = await cli.restoreSkills({ frozenLockfile: true })
      expect(frozen._tag).toBe('Ok')

      const invalidAgent = await cli.installSkills(sourceDir, { agents: ['curser'] })
      expect(invalidAgent._tag).toBe('Err')
      if (invalidAgent._tag === 'Err') {
        expect(invalidAgent.error._tag).toBe('CommandFailure')
        if (invalidAgent.error._tag === 'CommandFailure') {
          expect(invalidAgent.error.code).toBe('INVALID_TARGET')
          expect(invalidAgent.error.retryable).toBe(false)
          expect(invalidAgent.error.message).toContain('Did you mean cursor?')
        }
      }

      const dashSource = await cli.installSkills('--global')
      expect(dashSource._tag).toBe('Err')
      if (dashSource._tag === 'Err') {
        expect(dashSource.error._tag).toBe('CommandFailure')
        if (dashSource.error._tag === 'CommandFailure')
          expect(dashSource.error.code).toBe('INVALID_SOURCE')
      }

      const removed = await cli.removeSkills(['custom-demo', 'nonexistent'])
      expect(removed._tag).toBe('Ok')
      if (removed._tag === 'Ok') {
        expect(removed.value.removed).toEqual(['custom-demo'])
        expect(removed.value.failed).toHaveLength(1)
        expect(removed.value.failed[0]?.skill).toBe('nonexistent')
        expect(removed.value.failed[0]?.code).toBe('SKILL_NOT_FOUND')
      }
    }
    finally {
      await rm(root, { recursive: true, force: true })
    }
  })
})
