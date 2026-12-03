# Skill cleanup with `skilld doctor`

`skilld doctor` scans your machine for installed Skills, flags ownership conflicts or duplicate copies, and guides reversible migrations and removals.

```sh
skilld doctor
skilld doctor ./apps --json
skilld doctor --exclude '**/archive/**'
```

Pass one or more root directories to narrow the scan. Add `--json` or `--plain` for a read-only report. Exit code `1` means some files could not be checked; the report retains those scan problems.

## Scan scope and exclusions

- The default scan searches your home directory and skips links or ownership metadata outside it. Pass explicit roots when you need locations outside your home directory.
- Hidden `.claude/skills` directories are scanned; `CLAUDE.md` and `.claude/commands` files are listed separately.
- Default exclude globs skip dependencies, build directories, caches, plugin staging, sessions, backups, and fixtures before descending into them.
- General `~/.local` discovery (including worker homes and cached bundles) is skipped, while configured Agent target directories and the skilld store remain included. Symlinks that resolve into `~/.local` are read without scanning neighboring directories.
- Git worktrees (including explicit roots and links into worktrees) are skipped by default; main checkouts and submodules remain included. Use `--include-worktrees` or `--include-excluded` to opt in.
- Repeat `--exclude GLOB` to add exclusions. Git internals always stay excluded.

## Interactive terminal UI

Progress shows the current phase, directory counts, and elapsed time. The first screen recommends reviewing skills.sh migrations, unknown installs, ownership problems, and duplicate copies. Managed installs, plugin Skills, and source directories stay in separate groups.

| Key | Action |
| --- | --- |
| `Enter` | Open a recommendation, project, or Skill; confirm a review prompt |
| `Esc` | Go back or cancel |
| `Tab` | Cycle between all paths, symlinks, and directories |
| `/` | Filter by name, owner, or path |
| `Left` / `Right` | Switch focus between the list and details |
| `m` | Plan migration for the selected Skill |
| `d` | Plan removal for the selected Skill |
| `p` | Show scan problems |
| `n` | Show the full notice |
| `?` | Show keyboard help |

Details show symlink destinations and identical copy paths. Symlinks are never counted as duplicate copies; the Symlinks view also includes Skills reached through a linked parent folder. Filters change only the view; cleanup actions always review every target for the selected install.

## Migrations, removals, and backups

- **Migrate (`m`)**: preserves the scope and copy or link mode of each observed target, verifies source contents, preserves recorded branches, commits, and renamed `skills-lock.json` v2 entries, and asks for Skill behavior approval when needed. When a recorded Git tree matches the installed files, migration can replace them with the displayed source commit. If provenance cannot establish the replacement, migration stops before changing any files.
- **Remove (`d`)**: backs up the selected targets and removes only their `skills.sh` lockfile entry. Unknown Agent targets can also be removed after review. Declared skilld installs, plugin files, and source directories keep their existing owner's workflow.
- **Backups**: original targets, lockfile metadata, and `recovery.json` are saved under `.skilld-doctor-backups` beside the skilld store. Quitting prints each completed action and its backup path.

## Source checks

`--check-sources` checks up to 20 source candidates through skilld.dev. An exact directory match checks supporting files and executable modes; a name match alone never establishes provenance.

Historical commit searches and project-to-global deduplication are outside `skilld doctor`'s current actions.
