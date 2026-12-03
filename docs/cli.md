# skilld CLI reference

Detailed reference for selectors, multi-skill refs, Skill behaviors, Artifact delivery, registry and account commands, JSON output, and environment variables.

## Selectors

- `OWNER/REPOSITORY/SKILL` names one Skill in the registry.
- `OWNER/REPOSITORY` names every Skill in one repository.
- `@LOGIN` names a curator's Skills.
- `@LOGIN/SLUG` names a curator's collection.

`skilld search` prints the selector for each result. In `skilld-dev/skills/find-skill`, `skilld-dev/skills` is the repository and `find-skill` is the Skill directory inside it.

The CLI still accepts the older `skilld:OWNER/REPOSITORY/SKILL` and `gh:OWNER/REPOSITORY` prefixes.

## Multi-skill refs and `skilld add`

`skilld run` with a repository, curator, or collection ref prints an index with one line per Skill and its run command. It loads no Skill.

`skilld add` installs Skills from the same ref and accepts the `skilld install` flags:

```sh
skilld add antfu/skills --all --agent codex
skilld add antfu/skills --skill 'vue*' --agent codex
skilld add antfu/skills --skill vue --rename my-vue --agent codex
```

- When several Skills match, a terminal asks which ones to install.
- Agents, pipes, CI, and `--plain` require `--all` or `--skill <pattern>` when several Skills match.
- A single matching Skill installs without a picker.
- `--rename <name>` installs one Skill under a custom local name, updates its `SKILL.md` frontmatter `name`, and records `sourceName` in `.skills/skilld-lock.yaml` so restores and updates keep the custom name.

If skilld.dev does not list a repository yet, `skilld add` falls back to its public GitHub tree without requesting registry indexing. Listed GitHub paths still use hosted Artifact delivery by default. If delivery fails, the CLI prints an explicit `--direct` command rather than switching source paths automatically.

`skilld add ./PATH` installs one local Skill whose directory contains `SKILL.md`. It does not scan a local repository for multiple Skills.

## Agent targets

skilld manages 79 Agent targets. List every supported or detected target with `skilld agents`:

```sh
skilld agents
skilld agents --detected
skilld agents --global --json
```

Use `--agent` to choose targets explicitly. Repeat `--agent` for multiple targets, or pass `--agent all` (or `--agent '*'`). `-g` is the short form of `--global`.

```sh
skilld install skilld -g --agent codex
skilld install skilld -g --agent kiro --agent zed
skilld install skilld -g --agent all
```

Targets that share a directory with an earlier target (such as `warp` and `pi` with `.agents/skills`) are skipped during auto-detection, so name them with `--agent`. Project-only targets reject explicit `--global` installs with `GLOBAL_INSTALL_UNSUPPORTED` and are skipped under `--agent all`.

## Supporting files

`skilld run` lists the supporting files a Skill carries and prints none of them. Read one file when the instructions ask for it:

```sh
skilld run skilld-dev/skills/find-skill --revision <commit> --file agents/openai.yaml
```

Use the revision and file-read command from the initial `skilld run` output. The CLI never prints executable or binary files; a Skill that runs its own scripts needs an install.

## Lockfile restores and filtered updates

```sh
# Preview what a lockfile restore would do without writing files
skilld install --dry-run --json

# Fail with FROZEN_LOCKFILE if disk files or Agent targets differ from the lockfile
skilld install --frozen-lockfile

# Check or apply updates for one source repository only
skilld update --check --source antfu/skills --json
skilld update --source antfu/skills
```

Project installs write `.skills/skilld-lock.yaml` and the selected Agent targets. Use `--mode copy` or `--mode symlink` to control target writes.

## Skill behaviors

Every run lists what a Skill's files ask an Agent to do, with file and line numbers. The CLI matches the fixed patterns in [`packages/protocol/rules/skill-behaviors.json`](../packages/protocol/rules/skill-behaviors.json).

Markdown that forbids a command does not count as that behavior (for example, `"Don't read: id_rsa"`, a table row marked **rejected**, or a list under an "Anti-patterns" heading). Text patterns miss obfuscated code, so an empty list never proves a Skill does nothing.

Five behaviors stop a remote `run`, `install`, or `add` until you approve them:

| id | Skill behavior |
| --- | --- |
| `remote-code` | Runs code downloaded from the network |
| `privilege` | Runs commands as root |
| `credentials` | Reads credential files or tokens |
| `destructive` | Deletes system or home directories |
| `hidden-text` | Contains invisible characters |

A terminal asks you directly. An Agent, pipe, or CI gets `BEHAVIOR_CONFIRMATION_REQUIRED` with the exact pinned approval command:

```sh
skilld run 'github:OWNER/REPOSITORY/SKILL#commit:COMMIT' --allow remote-code
```

- Local and bundled Skills list their behaviors and never stop.
- A hosted Skill can include a model reading for each match (`SKILL.md:7 (model reading: quoted example. REASON)`). A model reading changes no approval rule.
- `install`, `add`, and `update` stop the same way and write nothing until rerun with `--allow`.
- `add` still installs every other Skill the ref names.
- `update` stops only when the new version adds an ask behavior the installed copy lacks.
- Lockfile restores and `skilld sync` install commits already recorded in the lockfile, so they never stop.

## Artifact delivery and direct mode

By default, remote Skills resolve through the skilld.dev API. GitHub remains the source of truth. skilld.dev builds an immutable Artifact from one exact Git commit, and the CLI verifies its digest, attestation, check results, and archive before installing. Pending Artifact creation stops after at most 60 seconds.

Private repository delivery requires both `skilld auth login` and access through the skilld GitHub App installation. Private Artifact responses use short-lived, one-time grants and never expose private storage addresses.

Use `--direct` to fetch a public GitHub repository without the skilld.dev API:

```sh
skilld install github:skilld-dev/skilld/skills/skilld --direct --agent codex
```

Direct mode records `unverified` as the source status, checks no attestation, never handles private repositories, and never falls back to skilld.dev. Curator and collection refs require hosted delivery.

See [SECURITY.md](../SECURITY.md) for every verification check and source status definition.

## Registry commands

These commands read skilld.dev and need no account:

```sh
# View one Skill, repository, curator, or collection with its provenance
skilld view vercel-labs/agent-skills/web-design-guidelines
skilld view vercel-labs/agent-skills
skilld view @harlan-zw
skilld view @harlan-zw/design-engineering-essentials

# Browse by owner, tag, and order
skilld browse --owner vercel-labs --sort likes

# Trending Skills, tracks, curators, and index requests
skilld trending
skilld tracks
skilld tracks design
skilld curators
skilld index vercel-labs/agent-skills
```

`skilld view <name>` with a bare name shows an installed Skill. A name containing `/` or `@` reads the registry instead.

## Account commands

Run `skilld auth login` first.

```sh
# Settings: email, digest, weekly, likes-public, repository-indexing
skilld account
skilld account set digest off

# Likes (a like also watches the repository for your digest)
skilld like vercel-labs/agent-skills/web-design-guidelines
skilld unlike vercel-labs/agent-skills/web-design-guidelines
skilld likes
skilld likes @harlan-zw

# Watches and digest changes
skilld watch vercel-labs/agent-skills
skilld watch @harlan-zw/design-engineering-essentials
skilld unwatch vercel-labs/agent-skills
skilld watches
skilld changes --since 2026-09-01

# GitHub stars that hold Skills
skilld stars import
skilld stars

# Collections
skilld collection create picks --title "My picks"
skilld collection add @you/picks vercel-labs/agent-skills/web-design-guidelines --reason "Catches UI mistakes"
skilld collection remove @you/picks vercel-labs/agent-skills/web-design-guidelines

# Own repositories
skilld account scan
skilld account unpublish you/skills

# skilld tokens for CI
skilld tokens
skilld tokens create --label "CI deploy" --ttl-days 90
skilld tokens revoke 412
```

`skilld tokens create` prints the token once and never shows it again. Account deletion requires skilld.dev in a browser.

## JSON output

Add `--json` for structured output on:

`agents`, `doctor`, `sync`, `search`, `run`, `install`, `add`, `list`, `remove`, `verify`, `update --check`, `view` with a registry ref, `browse`, `trending`, `tracks`, `index`, `curators`, `account`, `like`, `unlike`, `likes`, `watch`, `unwatch`, `watches`, `changes`, `stars`, `collection`, and `tokens`.

Read `data` when `_tag` is `Success`. Commands whose API response has no body return `"data": null`. Other commands answer in text and accept `--plain` for stable output.

For typed Node.js access over these JSON commands, use [`skilld-sdk/cli`](../packages/sdk/README.md).

## Account, configuration, and environment variables

```sh
skilld auth login
skilld auth status
skilld auth logout

skilld config get agent.targets
skilld config set agent.targets codex,claude-code
skilld config list
```

Native builds store credentials in your operating system keychain, never in environment variables or plain text files. For headless scripts and CI, create a token at `skilld.dev/me/cli-tokens/new` or via `skilld tokens create` and set `SKILLD_TOKEN`. The CLI reads `SKILLD_TOKEN` for that run only and never stores or refreshes it.

| Variable | Effect |
| --- | --- |
| `SKILLD_DATA_DIR` | Directory for global Skills and configuration. Defaults to `~/.skilld` (or `%LOCALAPPDATA%\skilld` on Windows). |
| `SKILLD_API_URL` | skilld.dev origin the CLI talks to. Defaults to `https://skilld.dev`. Accepts HTTPS, or HTTP on `localhost` or `127.0.0.1`. |
| `SKILLD_TOKEN` | skilld token sent instead of stored sign-in. For scripts and CI. |
| `SKILLD_NO_UPGRADE` | Set to `1` to disable daily CLI upgrade checks. |
| `SKILLD_NO_WEEKLY` | Set to `1` to disable the signed-out note about the weekly. |
| `SKILLD_NO_MODIFY_PATH` | Set to `1` during `install.sh` on macOS and Linux to leave your shell profile unchanged. |

Each `SKILLD_API_URL` origin keeps its own sign-in, so a skilld.dev token never goes to another origin.
