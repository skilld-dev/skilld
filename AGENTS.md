# AGENTS.md

Read `GLOSSARY.md` before changing public names, commands, errors, routes, or documentation.

## Verify changes
Use the [package scripts](package.json) and [test workflow](.github/workflows/test.yml). For a public API contract change, regenerate the SDK and run the Rust `api_contract` test. Read the [eval guide](evals/README.md) before changing cases or graders. Eval cases run real Agent sessions and cost money.

## Product boundary

The native `skilld` CLI searches, runs, installs, lists, views, removes, updates, and verifies Skills.
It also manages account authentication and Agent target configuration.
It reads the skilld.dev registry and acts for a skilld.dev account through the public API.

`skilld run` loads a transient Skill: it prints the Skill and installs nothing.
The calling Agent follows the instructions. The CLI never executes them.

The skilld CLI contains no Skill generation logic or Agent runtime.

`skilld-harness` runs visible skilld-maintained Skills for generation and review.
Agents can run the same Skill files directly without the Harness.

Direct runs remain user reviewed.
Harness and CI runs enforce strict output checks.

Use the [Rust workspace](Cargo.toml) and [pnpm workspace](pnpm-workspace.yaml) for the package map.

The npm package has no JavaScript CLI fallback.
The WASIp2 package remains private until write behavior reaches native parity.

## Artifact delivery

The skilld CLI uses the skilld.dev API for remote Skills.
GitHub remains the source of truth.

The CLI verifies exact statement bytes, signatures, digests, and archive structure.
Production verification must start from a compiled trusted root key.
If no root key exists, fail with `TRUSTED_ROOT_UNCONFIGURED`.

Private Repository delivery requires account authentication and a GitHub App installation.
Direct mode supports public GitHub Repositories only.
Direct mode records the `unverified` source status.

## Change rules

- Keep generation code outside every CLI crate and the root npm loader.
- Use tagged results for expected failures.
- Parse untrusted input once at its boundary.
- Pass clients, clocks, keys, and storage as explicit dependencies.
- Test exported behavior.
- Keep direct instructions visible in `skills`.
- Keep Harness enforcement in `packages/harness`.
- Never add a JavaScript CLI engine or fallback.

<!-- skilld -->
Before modifying code, evaluate each installed skill against the current task.
For each skill, determine YES or NO relevance and invoke all YES skills before proceeding.
<!-- /skilld -->
