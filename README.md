<h1 align="center">
<a href="https://skilld.dev"><picture>
<source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/skilld-dev/skilld/main/.github/logos/logo.svg">
<img alt="skilld" src="https://raw.githubusercontent.com/skilld-dev/skilld/main/.github/logos/logo-light.svg" width="260">
</picture></a>
</h1>

<p align="center">
Find, preview, run, and watch Agent Skills.<br>The open-source CLI behind <a href="https://skilld.dev">skilld.dev</a>.
</p>

<p align="center">
<a href="https://npmjs.com/package/skilld"><img alt="npm version" src="https://img.shields.io/npm/v/skilld?style=flat&labelColor=1c1917&color=e11d48"></a>
<a href="https://npm.chart.dev/skilld"><img alt="npm downloads" src="https://img.shields.io/npm/dm/skilld?style=flat&labelColor=1c1917&color=e11d48"></a>
<a href="https://github.com/skilld-dev/skilld/blob/main/LICENSE"><img alt="license" src="https://img.shields.io/github/license/skilld-dev/skilld?style=flat&labelColor=1c1917&color=e11d48"></a>
<a href="https://skilld.dev/gh/skilld-dev/skilld/skilld"><picture>
<source media="(prefers-color-scheme: dark)" srcset="https://skilld.dev/b/skilld-dev/skilld/skilld?theme=dark">
<source media="(prefers-color-scheme: light)" srcset="https://skilld.dev/b/skilld-dev/skilld/skilld?theme=light">
<img alt="Agent skill on skilld.dev" src="https://skilld.dev/b/skilld-dev/skilld/skilld?theme=light">
</picture></a>
</p>

<div align="center">
<table>
<tbody>
<tr>
<td align="center">
<sub>Made possible by my <a href="https://github.com/sponsors/harlan-zw">Sponsor Program 💖</a><br> Follow me <a href="https://twitter.com/harlan_zw">@harlan_zw</a> 🐦 • Join <a href="https://discord.gg/275MBUBvgP">Discord</a> for help</sub>
</td>
</tr>
</tbody>
</table>
</div>

## Why skilld

Most Skill directories rank by install count or ship generated documentation dumps. [skilld.dev](https://skilld.dev) is a curated registry of [Agent Skills](https://agentskills.io) written by maintainers in their own GitHub repositories. Every listing credits the author, links the exact `SKILL.md` file, and records the source commit so you can read a Skill before your Agent follows it.

| Step | What you do | Where |
| --- | --- | --- |
| 🔥 **Find** | See the Skills developers talk about this week. | [Trending Skills](https://skilld.dev/skills/trending), `skilld trending`, `skilld search` |
| 🧑‍🎨 **Preview** | Inspect recorded runs before loading a Skill. | [Skill demos](https://skilld.dev/skills/demos) |
| 🏃‍♂️ **Run** | Load a transient Skill once, fork it, or install it. | `skilld run`, `skilld install` |
| 👀 **Watch** | Get a digest when watched repositories change. | `skilld watch`, `skilld changes` |

The `skilld` CLI searches, runs, installs, updates, verifies, and removes Skills. It contains no generation logic and no Agent runtime; authoring lives in visible [skilld-maintained Skills](#author-a-skill) and [Harness](#programmatic-usage).

## Features

- 💬 **Agent-first discovery:** install the `skilld` Skill once, then describe your task. Your Agent searches the registry and loads a Skill for you.
- 📖 **Transient Skill runs:** pass a Skill page or run `skilld run` to load instructions for one session without writing files.
- 🎯 **79 Agent targets:** install Skills across Claude Code, Codex, Cursor, Gemini CLI, Zed, and 74 more targets with one lockfile.
- 🔏 **Verifiable provenance and behavior checks:** remote installs verify signed Artifact attestations, pin the exact commit, and ask before high-impact behaviors.
- 🛡️ **No telemetry:** the CLI sends no analytics and stores account credentials in your operating system keychain.

## Setup

### Start with your Agent

Install the [`skilld` Skill](https://skilld.dev/gh/skilld-dev/skilld/skilld) globally for your detected Agent targets:

```sh
npx skilld install skilld --global
```

Start a new Agent session and ask in plain language:

> Find me a good Skill for reviewing my Vue app.

> Run this Skill: https://skilld.dev/gh/antfu/skills/vue

Your Agent searches the registry, reads the Skill, and follows it for that task. To adapt a Skill locally, ask your Agent to fork it; to keep it across sessions, ask your Agent to install it.

To set up skilld through your Agent directly, paste:

> Read https://skilld.dev/agent.md and follow it to set up skilld for me.

### Install the CLI

Every command works through `npx skilld` with no install. For a native binary without Node.js:

macOS and Linux:

```sh
curl -fsSL https://skilld.dev/install.sh | sh
```

Windows PowerShell:

```powershell
irm https://skilld.dev/install.ps1 | iex
```

Global npm install (requires Node.js 22+ and selects the same native binary):

```sh
npm install --global skilld
```

The installer places `skilld` in `~/.skilld/bin` and adds it to `PATH` (set `SKILLD_NO_MODIFY_PATH=1` on macOS and Linux to skip shell profile edits). In interactive terminals, the CLI checks once a day for newer releases and asks before upgrading; set `SKILLD_NO_UPGRADE=1` to turn this off. See [SECURITY.md](./SECURITY.md#how-the-cli-upgrades-itself) for signature checks.

### Claude Code plugin

Install the skilld-maintained Skills and the skilld.dev MCP server inside Claude Code:

```sh
/plugin marketplace add skilld-dev/skilld
/plugin install skilld@skilld
```

The MCP server searches the registry and returns `run` and `install` commands; it never runs a Skill. For ChatGPT, Claude, Codex, Cursor, and VS Code setup, see [skilld.dev/developers](https://skilld.dev/developers).

## Run vs. install

Start with `skilld run`. Install when you reach for the same Skill in every session.

| | `skilld run` | `skilld install` |
| --- | --- | --- |
| Best for | One task in this session | Every session in this project |
| Files written | None | `.skills/`, `.skills/skilld-lock.yaml`, and Agent targets |
| Updates | Loads the current source each time | `skilld update` |
| Skill scripts | Never printed or executed | On disk for the Skill to use |
| Cleanup | None | `skilld remove` |

Add `.md` to any Skill page on skilld.dev to read the raw `SKILL.md` directly.

## Commands

```sh
# Find Skills
skilld search vue --limit 5
skilld trending

# Run a transient Skill (writes no files) or read one supporting file
skilld run antfu/skills/vue
skilld run skilld-dev/skills/find-skill --revision <commit> --file agents/openai.yaml

# Install one Skill, install from a repository/curator/collection, or restore lockfile
skilld install antfu/skills/vue --agent codex
skilld install antfu/skills/vue --rename my-vue
skilld add antfu/skills --skill 'vue*' --agent codex
skilld add @harlan-zw/agent-workflow-stack --all
skilld install --dry-run
skilld install --frozen-lockfile

# Inspect, update, verify, and clean up
skilld agents --detected
skilld list --json
skilld view antfu/skills/vue
skilld outdated
skilld update --check --source antfu/skills --json
skilld verify
skilld doctor
skilld remove vue

# Watch repositories for digest changes (requires `skilld auth login`)
skilld auth login
skilld watch antfu/skills
skilld changes
```

Pass `--global` (`-g`) for account-level Agent targets, `--mode copy|symlink` to control target writes, and `--json` for structured output across commands.

### Deep guides

- **[CLI reference](./docs/cli.md):** selectors, multi-skill refs, Agent targets, supporting files, behavior approval (`--allow`), `--direct` mode, registry and account commands, `--json`, and environment variables.
- **[Skill cleanup with `skilld doctor`](./docs/doctor.md):** interactive TUI controls, scan exclusions, `skills.sh` migrations, and backup recovery.
- **[Security and provenance](./SECURITY.md):** Artifact attestation checks, `verified`/`local`/`unverified` source statuses, CLI upgrades, and keychain storage.

## Author a Skill

Run a skilld-maintained Skill to draft a Skill you commit and own in your repository:

```sh
skilld run skilld-dev/skilld/generate-project-skill
skilld run skilld-dev/skilld/generate-package-skill
```

Visible skilld-maintained Skills in this repository:

- [`skilld`](./skills/skilld): search, run, and install Skills with the CLI
- [`generate-package-skill`](./skills/generate-package-skill): draft a Skill for a package you maintain
- [`update-package-skill`](./skills/update-package-skill): update that Skill after a release, testing only what changed
- [`generate-project-skill`](./skills/generate-project-skill): draft a Skill from a project you maintain
- [`review-skill`](./skills/review-skill): review a Skill before publishing
- [`skilld-tui-design`](./skills/skilld-tui-design): design and verify terminal output and interactive CLI flows

## Programmatic usage

- **[`skilld-sdk`](./packages/sdk/README.md):** typed TypeScript client for the skilld.dev public API (`skilld-sdk`) and a Node.js wrapper over the native CLI (`skilld-sdk/cli`).
- **[`skilld-harness`](./packages/harness/README.md):** AI SDK Harness for running skilld-maintained Skills with strict output checks in applications or CI.

## Privacy

The skilld CLI sends no telemetry or analytics. Network requests run only for explicit commands (registry lookups, hosted Artifact delivery, `--direct` GitHub fetches, `skilld update`, and account actions) plus a once-daily terminal CLI upgrade check against GitHub Releases or npm. Upgrade checks never run in CI or inside an Agent.

Set `SKILLD_NO_UPGRADE=1` to disable upgrade checks and `SKILLD_NO_WEEKLY=1` to disable the signed-out note about the weekly.

## Upgrade from v2

v3 does not import v2 configuration or lockfiles. Back up v2 state and follow the [v2 to v3 migration guide](./docs/migrate-v2-to-v3.md).

## Development

```sh
pnpm install
pnpm test:run
pnpm lint
pnpm typecheck
pnpm build
```

The Rust workspace (`crates/`) owns the skilld CLI. `packages/protocol` owns the Artifact wire contract, `packages/sdk` publishes `skilld-sdk`, `packages/harness` publishes `skilld-harness`, and `skills/` holds the skilld-maintained Skills.

## License

[MIT](./LICENSE)
