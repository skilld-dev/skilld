mod account;
mod config;
mod dependencies;
mod discover;
pub mod doctor;
pub mod doctor_actions;
pub mod doctor_metadata;
pub use dependencies::{ExternalReference, external_references};
mod local_store;
mod outdated;
mod pnpm;
pub use outdated::{NoOutdatedProgress, OutdatedProgress, ancestor_roots};
mod output;
mod provenance;
mod remote;
mod run;
mod sync;
pub use sync::{SyncReport, SyncRequest};
pub mod upgrade;
pub mod weekly;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::builder::styling::{AnsiColor, Styles};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, Parser, Subcommand};
pub use config::{ConfigStore, LocalConfig};
pub use local_store::{
    AllowTransaction, LocalStore, PreparedStoreInstall, PreparedStoreUpdate, ResolvedTarget,
    SkillView, StoreDeclaration, StoreError, TargetInstall, TransactionGate,
};
pub use output::{CommandPlatform, OutputContext};
pub use provenance::{RemoteProvenance, search_result_page_url};
pub use remote::{ApiAnswer, ApiPage, BrowseQuery, BrowseSort, SkilldApi, TrendingWindow};
pub use remote::{
    Cancellation, HeaderValue, HttpAdapter, HttpHeader, HttpMethod, HttpRequest, HttpResponse,
    INDEX_POLL_ATTEMPTS, NativeRemoteConfig, NeverCancelled, NoRemoteProgress, NoTokenProvider,
    OmittedFile, PreparedRemoteSkill, RemoteComparisonAccess, RemoteComparisonOutcome,
    RemoteComparisonRelation, RemoteLatestCommit, RemoteProgress, RemoteProgressStage,
    RemoteProvider, RemoteSourceState, RemoteUpdateComparison, RemoteUpdateResult, SecretValue,
    SkilldRemote, Sleeper, ThreadSleeper, TokenProvider,
};
pub use run::{
    BEHAVIOR_CAVEAT, BehaviorDecision, FileContent, FileKind, PulledFile, RunOutcome, SkillOrigin,
    SupportingFile, TransientSkill, describe_behavior, held_behaviors,
};
use serde::Serialize;
use skilld_core::{
    AGENT_TARGETS, AgentTargetId, CommitHistory, CommitSha, DomainError, GlobalTargetPath,
    InstallMode, InstallOperation, InstallRequest, InstallScope, InstallSource, ListedSkill,
    LockedSource, MultiSkillRef, NotTrackedReason, SkillListing, SkillRef, SourceRef,
    UpdateFailure, UpdateLatestCommit, UpdateModelError, UpdatePlan, UpdatePlanItem, UpdatePlanV1,
    UpdateRelation, UpdateRetryAfter, VERSION, classify_update_comparison, parse_agent_targets,
    select_target_ids,
};
use skilld_ui::text::is_unsafe_terminal;
use skilld_ui::{Detail, Line, Marker, Screen};

use output::{
    OutputMode, SearchItem, SearchOutcome, render_error, render_run, render_search,
    render_update_check, resolve_mode, screen_message, shell_command,
};

/// An Agent without the skilld Skill reads `--help` first. It names every command
/// that answers in JSON; a test keeps it in step with `supports_json`.
const JSON_COMMANDS_HELP: &str = "Agents: add --json to agents, doctor, sync, search, run, install, add, list, remove,\nverify, update --check, view with a registry ref, browse, trending, tracks, index,\ncurators, account, like, unlike, likes, watch, unwatch, watches, changes, stars,\ncollection, and tokens. Read data when _tag is Success.\nOther commands answer in text. Add --plain to them for stable text.";

/// How many Skills `skilld search` asks for without `--limit`.
const DEFAULT_SEARCH_LIMIT: u8 = 20;

/// Refuses a `--limit` skilld.dev would reject, before any request.
fn search_limit(value: &str) -> Result<u8, &'static str> {
    match value.parse() {
        Ok(limit @ 1..=50) => Ok(limit),
        _ => Err("give a number from 1 to 50"),
    }
}

/// The deepest `--offset` skilld.dev serves on every paged list.
const MAX_OFFSET: u32 = 10_000;

/// Refuses a page `--limit` outside 1 to `MAX` before skilld.dev has to.
fn page_limit<const MAX: u32>(value: &str) -> Result<u32, String> {
    match value.parse() {
        Ok(limit) if (1..=MAX).contains(&limit) => Ok(limit),
        _ => Err(format!("give a number from 1 to {MAX}")),
    }
}

/// Refuses an `--offset` past the last page skilld.dev serves.
fn page_offset(value: &str) -> Result<u32, String> {
    match value.parse() {
        Ok(offset) if offset <= MAX_OFFSET => Ok(offset),
        _ => Err(format!("give a number from 0 to {MAX_OFFSET}")),
    }
}

const DIRECT_SOURCE_GUIDANCE: &str = "--direct requires a github:OWNER/REPOSITORY/SKILL_PATH source or a GitHub tree URL. Remove --direct, then run the same command again.";

#[derive(Debug, Parser)]
#[command(
    name = "skilld",
    version = VERSION,
    about = "Search, run, install, and keep Skills current",
    after_help = JSON_COMMANDS_HELP,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Output stable JSON for Agents and automation.
    #[arg(long, global = true, conflicts_with = "plain")]
    json: bool,
    /// Output stable text without terminal formatting.
    #[arg(long, global = true, conflicts_with = "json")]
    plain: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List supported or detected Agent targets.
    Agents {
        /// Check Agent target detection in the global scope.
        #[arg(short = 'g', long)]
        global: bool,
        /// Show only Agent targets detected in this environment.
        #[arg(long)]
        detected: bool,
    },
    /// Sweep Skill files and review source ownership, copies, and cleanup actions.
    Doctor {
        #[command(flatten)]
        options: doctor::DoctorOptions,
    },
    /// Sync declared Skills and their required Skills to Agent targets.
    ///
    /// Sync also removes each Skill it installed that no declaration names.
    Sync {
        /// Read declarations from this JSON file.
        #[arg(long, default_value = ".skills/skilld.json")]
        manifest: PathBuf,
        /// Check declarations, local sources, and installed content without installing.
        #[arg(long)]
        check: bool,
        /// Adopt unmanaged links only when their files match the declared source.
        #[arg(long, conflicts_with = "check")]
        adopt: bool,
        /// Sync to account-level Agent targets.
        #[arg(short = 'g', long)]
        global: bool,
    },
    /// Search for Skills.
    Search {
        /// The search text, up to 200 bytes.
        query: Vec<String>,
        /// Skills to show, from 1 to 50. The default is 20.
        #[arg(long, value_name = "N", value_parser = search_limit)]
        limit: Option<u8>,
    },
    /// Install a Skill, or restore the Skills in your lockfile.
    #[command(
        long_about = "Install a Skill, or restore the Skills in your lockfile.\n\nGive SOURCE as:\n  OWNER/REPOSITORY/SKILL\n      Install a hosted Artifact.\n  github:OWNER/REPOSITORY/SKILL_PATH\n  github:OWNER/REPOSITORY/SKILL_PATH#branch:BRANCH\n  github:OWNER/REPOSITORY/SKILL_PATH#tag:TAG\n  github:OWNER/REPOSITORY/SKILL_PATH#commit:SHA\n  https://github.com/OWNER/REPOSITORY/tree/REF/SKILL_PATH\n      Install a hosted Artifact from an explicit GitHub selector.\n      Add --direct to fetch a public GitHub Repository instead.\n  ./RELATIVE_PATH or ABSOLUTE_PATH\n      Install a local Skill.\n  skilld\n      Install the skilld-maintained Skill with --global.\n\nRun skilld install without SOURCE to restore .skills/skilld-lock.yaml.\nVerified remote Skills restore the exact locked Git commit.",
        after_long_help = "Examples:\n  skilld install skilld-dev/skills/find-skill --agent codex\n  skilld install github:skilld-dev/skilld/skills/skilld --direct --agent codex\n  skilld install"
    )]
    Install {
        /// The Skill source to install. Omit SOURCE to restore .skills/skilld-lock.yaml.
        #[arg(value_name = "SOURCE")]
        source: Option<String>,
        #[arg(
            short = 'g',
            long,
            long_help = "Install to your account-level Agent targets. The default is the current project."
        )]
        global: bool,
        #[arg(
            long = "agent",
            value_name = "AGENT",
            long_help = "Select an Agent target. Repeat --agent to select several.\nValues: claude-code, cursor, windsurf, cline, codex, github-copilot,\n        gemini-cli, goose, amp, opencode, roo, antigravity, openclaw,\n        hermes, kiro, kilo, droid, trae, zed, aider-desk,\n        antigravity-cli, astrbot, augment, bob, codearts-agent,\n        codebuddy, codemaker, codestudio, command-code, continue,\n        cortex, crush, deepagents, devin, dexto, firebender, forgecode,\n        fx, inference-sh, jazz, junie, iflow-cli, kimchi, kimi-code-cli,\n        kode, lingma, loaf, mcpjam, minimax-code, moxby, mux, openhands,\n        ona, pi, posit-assistant, qoder, qoder-cn, qwen-code, replit,\n        reasonix, rovodev, sarvam-code, tabnine-cli, terramind,\n        tinycloud, trae-cn, warp, zcode, zencoder, zenflow, neovate,\n        pochi, adal, autohand-code, eve, grok, mistral-vibe,\n        promptscript, universal.\nUse --agent all to select every Agent target. '*' is an alias for all.\nDefault: every Agent target skilld detects. If skilld detects none, it uses agent.targets.\nDetection skips targets that share a directory with an earlier target.\nSelect them with --agent: antigravity-cli, deepagents, dexto,\n        firebender, fx, kimi-code-cli, loaf, pi, qoder-cn, replit,\n        sarvam-code, trae-cn, warp, zenflow, promptscript, universal."
        )]
        agents: Vec<String>,
        #[arg(
            long,
            value_name = "MODE",
            long_help = "Choose how each Agent target receives the Skill.\nValues: copy, symlink. The default comes from install.mode. A fresh configuration sets install.mode to copy."
        )]
        mode: Option<String>,
        #[arg(
            long,
            long_help = "Fetch a public GitHub Repository without going through skilld.dev.\nGive an explicit github: source or a GitHub tree URL.\nWithout --direct, these selectors use hosted Artifact delivery.\nA direct install records the unverified source status."
        )]
        direct: bool,
        #[arg(
            long = "allow",
            value_name = "BEHAVIORS",
            value_delimiter = ',',
            long_help = "Approve Skill behaviors that need the user's approval. Separate ids with commas.\nA remote install stops before it writes a Skill with an unapproved behavior.\nOnly give this flag after the user approves those behaviors."
        )]
        allow: Vec<String>,
        #[arg(
            long,
            value_name = "NAME",
            long_help = "Install the Skill under a new name. Updates the folder, lockfile key, and SKILL.md name."
        )]
        rename: Option<String>,
        /// Show what a lockfile restore would do without changing files.
        #[arg(long)]
        dry_run: bool,
        /// Verify locked Skills match recorded hashes without changing files.
        #[arg(long, conflicts_with = "dry_run")]
        frozen_lockfile: bool,
    },
    /// Install Skills from a Repository, curator, or collection.
    #[command(
        long_about = "Install Skills from a GitHub Repository or collection.\n\nGive REF as:\n  OWNER/REPOSITORY\n      Choose Skills from the Repository.\n  @LOGIN\n      Choose Skills from the curator's collections.\n  @LOGIN/SLUG\n      Choose Skills from one collection.\n  Any SOURCE skilld install accepts\n      Install that one Skill.\n\nA normal terminal asks which Skills to install.\nIf selection cannot run, use --all or --skill to choose listed Skills.\n\nFiles install in the current project for detected agents.\nUse --agent to choose an agent. Use --global for all projects.\n\nUse skilld run OWNER/REPOSITORY to list the Skills first.\nListing and installation never request registry indexing.\nDelivery failures never switch to direct installation.",
        after_long_help = "Examples:\n  skilld add skilld-dev/skills\n  skilld add skilld-dev/skills --all --agent codex\n  skilld add skilld-dev/skills --skill 'core-*' --agent codex\n  skilld add skilld-dev/skills --all --direct\n  skilld add @harlan-zw/nuxt --all --global"
    )]
    Add {
        /// The Repository, curator, collection, or Skill source to install.
        #[arg(value_name = "REF")]
        reference: String,
        #[arg(
            long,
            long_help = "Install for your agents across projects. The default is the current project."
        )]
        global: bool,
        #[arg(
            long = "agent",
            value_name = "AGENT",
            long_help = "Select an Agent target. Repeat --agent to select several.\nDefault: every Agent target skilld detects. If skilld detects none, it uses agent.targets."
        )]
        agents: Vec<String>,
        #[arg(
            long,
            value_name = "MODE",
            long_help = "Choose how each Agent target receives the Skill.\nValues: copy, symlink. The default comes from install.mode."
        )]
        mode: Option<String>,
        #[arg(
            long,
            long_help = "Read a public GitHub Repository or one explicit Skill source without skilld.dev.\nDirect installation records unverified and skips the Artifact attestation.\nCurator and collection refs need hosted delivery."
        )]
        direct: bool,
        #[arg(
            long,
            long_help = "Install every listed Skill without asking which ones.\nIf selection cannot run, several Skills require this flag.\nSkill behavior approval still applies."
        )]
        all: bool,
        #[arg(
            short = 's',
            long = "skill",
            value_name = "PATTERN",
            long_help = "Install listed Skills whose name matches PATTERN (supports globs such as 'core-*'). Repeat --skill for several."
        )]
        skills: Vec<String>,
        #[arg(
            long = "allow",
            value_name = "BEHAVIORS",
            value_delimiter = ',',
            long_help = "Approve Skill behaviors that need the user's approval. Separate ids with commas.\nEach Skill with an unapproved behavior stays uninstalled. The rest install.\nOnly give this flag after the user approves those behaviors."
        )]
        allow: Vec<String>,
        #[arg(
            long,
            value_name = "NAME",
            long_help = "Install the single selected Skill under a new name. Updates the folder, lockfile key, and SKILL.md name."
        )]
        rename: Option<String>,
    },
    /// Load a Skill for this session without installing it.
    #[command(
        long_about = "Load a Skill for this session without installing it.\n\nskilld run prints SKILL.md so the calling Agent follows it now.\nA remote run retains no Skill files. It creates no lockfile entry, Agent target,\nor project file.\n\nskilld names the supporting files and prints none of them.\nUse --file to read one. Remote file reads also require the returned --revision.\nUse skilld install to put supporting files on disk.\n\nGive SOURCE in the same forms skilld install accepts.\n\nGive a ref that names several Skills to list them instead:\n  OWNER/REPOSITORY, @LOGIN, or @LOGIN/SLUG\nskilld prints one line per Skill with its run command and loads none of them.",
        after_long_help = "Examples:\n  npx skilld run skilld-dev/skills/find-skill\n  npx skilld run skilld-dev/skills\n  npx skilld run @harlan-zw/nuxt\n  skilld run ./skills/my-skill --file references/api.md\n  skilld run github:skilld-dev/skilld/skills/skilld --direct\n  skilld run ./skills/my-skill"
    )]
    Run {
        /// The Skill source to load, or a ref that names several Skills.
        #[arg(value_name = "SOURCE")]
        source: String,
        #[arg(
            long = "file",
            value_name = "PATH",
            long_help = "Read one supporting file the Skill carries. Repeat --file for several.\nGive the path exactly as the Skill inventory reports it.\nRemote reads require --revision. Local and bundled reads do not.\nskilld never prints executable or binary files. Install the Skill to use one."
        )]
        files: Vec<String>,
        #[arg(
            long,
            value_name = "COMMIT",
            requires = "files",
            long_help = "Read supporting files from one exact remote Git commit.\nUse the revision that an earlier skilld run returned."
        )]
        revision: Option<String>,
        #[arg(
            long,
            long_help = "Fetch a public GitHub Repository without going through skilld.dev.\nGive a github: source or a GitHub tree URL.\nA direct run carries the unverified source status."
        )]
        direct: bool,
        #[arg(
            long = "allow",
            value_name = "BEHAVIORS",
            value_delimiter = ',',
            long_help = "Approve Skill behaviors that need the user's approval. Separate ids with commas.\nA remote run stops before it loads a Skill with an unapproved behavior.\nThe stopped run names the behaviors and the exact command to approve them.\nOnly give this flag after the user approves those behaviors."
        )]
        allow: Vec<String>,
    },
    /// List installed Skills.
    List {
        /// List Skills in the global scope.
        #[arg(short = 'g', long)]
        global: bool,
        /// List Skills from both project and global scopes.
        #[arg(long, conflicts_with = "global")]
        all: bool,
        /// Filter Skills installed for these Agent targets. Repeat --agent for several.
        #[arg(long = "agent", value_name = "AGENT")]
        agents: Vec<String>,
    },
    /// View an installed Skill, or a Skill, Repository, curator, or collection on skilld.dev.
    #[command(
        long_about = "View an installed Skill, or a Skill, Repository, curator, or collection on skilld.dev.\n\nGive REF as:\n  NAME\n      An installed Skill: its path, source, source status, and Agent targets.\n  OWNER/REPOSITORY/SKILL\n      One registry Skill: its author, the exact SKILL.md, and the run and install commands.\n  OWNER/REPOSITORY\n      One Repository and every Skill the registry holds from it.\n  @LOGIN\n      One curator and their collections.\n  @LOGIN/SLUG\n      One collection and the Skills it names.",
        after_long_help = "Examples:\n  skilld view vue\n  skilld view vercel-labs/agent-skills/web-design-guidelines\n  skilld view vercel-labs/agent-skills\n  skilld view @harlan-zw/nuxt"
    )]
    View {
        /// An installed Skill name, or a registry ref.
        #[arg(value_name = "REF")]
        skill: String,
        /// View an installed Skill in the global scope.
        #[arg(short = 'g', long)]
        global: bool,
    },
    /// Remove an installed Skill.
    Remove {
        /// The installed Skill name.
        skill: String,
        /// Remove a Skill from the global scope.
        #[arg(short = 'g', long)]
        global: bool,
    },
    /// Update installed Skills to their current source commit.
    Update {
        /// One installed Skill name. Without it, every installed Skill updates.
        skill: Option<String>,
        /// Only check or update Skills from this source (e.g. OWNER/REPOSITORY).
        #[arg(long, value_name = "SOURCE", conflicts_with = "skill")]
        source: Option<String>,
        /// Check update relations without changing files.
        #[arg(long)]
        check: bool,
        /// Select Skill updates in a terminal.
        #[arg(
            long,
            conflicts_with_all = ["skill", "source", "check", "json", "plain"]
        )]
        interactive: bool,
        /// Update Skills in the global scope.
        #[arg(short = 'g', long)]
        global: bool,
        #[arg(
            long = "allow",
            value_name = "BEHAVIORS",
            value_delimiter = ',',
            long_help = "Approve Skill behaviors that need the user's approval. Separate ids with commas.\nAn update stops before it writes a Skill version that adds an unapproved behavior.\nOnly give this flag after the user approves those behaviors."
        )]
        allow: Vec<String>,
    },
    /// Verify a Skill source and report its source status.
    Verify {
        /// One installed Skill name. Without it, skilld verifies every Skill in this project.
        skill: Option<String>,
    },
    /// Report outdated and unmanaged Skills.
    Outdated {
        /// Check both scopes and every Agent target directory.
        #[arg(long)]
        all: bool,
    },
    /// Browse the registry by owner, tag, and order.
    #[command(
        after_long_help = "Examples:\n  skilld browse\n  skilld browse testing --sort likes\n  skilld browse --owner vercel-labs --limit 50"
    )]
    Browse {
        /// Rank Skills by relevance to this text. Without it, --sort orders them.
        #[arg(value_name = "QUERY")]
        query: Vec<String>,
        /// Only Skills from Repositories this GitHub account owns.
        #[arg(long, value_name = "OWNER")]
        owner: Option<String>,
        /// Only Skills with this tag.
        #[arg(long, value_name = "TAG")]
        tag: Option<String>,
        /// Order by stars, likes, or the last SKILL.md change. The default is stars.
        #[arg(long, value_name = "ORDER", value_parser = ["stars", "likes", "updated"])]
        sort: Option<String>,
        /// Skills per page, from 1 to 100. The default is 20.
        #[arg(long, value_name = "N", value_parser = page_limit::<100>)]
        limit: Option<u32>,
        /// Skip this many Skills, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset)]
        offset: Option<u32>,
    },
    /// List trending Skills and why each one trends.
    Trending {
        /// The board window: week or month. The default is week.
        #[arg(long, value_name = "WINDOW", value_parser = ["week", "month"])]
        window: Option<String>,
        /// Rows to show, from 1 to 30. The default is 30.
        #[arg(long, value_name = "N", value_parser = page_limit::<30>)]
        limit: Option<u32>,
    },
    /// List tracks, or the Skills of one track.
    Tracks {
        /// One track slug, such as design.
        #[arg(value_name = "SLUG")]
        slug: Option<String>,
        /// Skills per page, from 1 to 100. The default is 20.
        #[arg(long, value_name = "N", value_parser = page_limit::<100>, requires = "slug")]
        limit: Option<u32>,
        /// Skip this many Skills, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset, requires = "slug")]
        offset: Option<u32>,
    },
    /// Ask skilld.dev to index a GitHub Repository, then wait for its Skills.
    #[command(
        long_about = "Ask skilld.dev to index a GitHub Repository, then wait for its Skills.\n\nGive REPOSITORY as OWNER/REPOSITORY or a https://github.com URL.\nskilld waits about a minute. A Repository still indexing after that keeps indexing;\nrun the same command again to check.",
        after_long_help = "Examples:\n  skilld index vercel-labs/agent-skills\n  skilld index https://github.com/vercel-labs/agent-skills"
    )]
    Index {
        /// The Repository as OWNER/REPOSITORY or a https://github.com URL.
        #[arg(value_name = "REPOSITORY")]
        repository: String,
    },
    /// List the curators who publish collections on skilld.dev.
    Curators {
        /// Curators per page, from 1 to 60. The default is 30.
        #[arg(long, value_name = "N", value_parser = page_limit::<60>)]
        limit: Option<u32>,
        /// Skip this many curators, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset)]
        offset: Option<u32>,
    },
    /// Show your skilld.dev account, or change one setting.
    #[command(
        args_conflicts_with_subcommands = true,
        long_about = "Show your skilld.dev account, or change one setting.\n\nEvery account command needs skilld auth login first.\nAccount deletion needs skilld.dev in a browser.",
        after_long_help = "Examples:\n  skilld account\n  skilld account set digest off\n  skilld account set email you@example.com\n  skilld account scan\n  skilld account unpublish harlan-zw/skills"
    )]
    Account {
        #[command(subcommand)]
        command: Option<AccountCommand>,
    },
    /// Like a Skill. skilld.dev also watches its Repository for your digest.
    Like {
        /// The Skill as OWNER/REPOSITORY/SKILL.
        #[arg(value_name = "SKILL")]
        skill: String,
    },
    /// Remove your like of a Skill.
    Unlike {
        /// The Skill as OWNER/REPOSITORY/SKILL.
        #[arg(value_name = "SKILL")]
        skill: String,
    },
    /// List the Skills you like, or the public likes of one curator.
    Likes {
        /// A curator as @LOGIN. Without it, skilld lists your own likes.
        #[arg(value_name = "@LOGIN")]
        login: Option<String>,
        /// Skills per page: up to 50 of yours, or 100 of a curator's. The default is 20 for yours and 50 for a curator's.
        #[arg(long, value_name = "N")]
        limit: Option<u32>,
        /// Skip this many Skills, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset)]
        offset: Option<u32>,
    },
    /// Watch a Repository or a collection, so your digest reports its changes.
    Watch {
        /// A Repository as OWNER/REPOSITORY, or a collection as @LOGIN/SLUG.
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Stop watching a Repository.
    Unwatch {
        /// The Repository as OWNER/REPOSITORY.
        #[arg(value_name = "REPOSITORY")]
        reference: String,
    },
    /// List the Repositories you watch.
    Watches {
        /// Repositories per page, from 1 to 100. The default is 50.
        #[arg(long, value_name = "N", value_parser = page_limit::<100>)]
        limit: Option<u32>,
        /// Skip this many Repositories, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset)]
        offset: Option<u32>,
    },
    /// List what changed in the Repositories you watch: your digest.
    Changes {
        /// Start at this date or timestamp. The default is 30 days ago.
        #[arg(long, value_name = "DATE")]
        since: Option<String>,
    },
    /// List your starred GitHub Repositories that hold Skills, or import them again.
    #[command(args_conflicts_with_subcommands = true)]
    Stars {
        #[command(subcommand)]
        command: Option<StarsCommand>,
        /// Repositories per page, from 1 to 100. The default is 50.
        #[arg(long, value_name = "N", value_parser = page_limit::<100>)]
        limit: Option<u32>,
        /// Skip this many Repositories, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset)]
        offset: Option<u32>,
    },
    /// Create a collection, or add and remove its Skills.
    Collection {
        #[command(subcommand)]
        command: CollectionCommand,
    },
    /// List, create, or revoke the skilld tokens that act for your account.
    #[command(args_conflicts_with_subcommands = true)]
    Tokens {
        #[command(subcommand)]
        command: Option<TokensCommand>,
        /// Tokens per page, from 1 to 100. The default is 50.
        #[arg(long, value_name = "N", value_parser = page_limit::<100>)]
        limit: Option<u32>,
        /// Skip this many tokens, for the next page.
        #[arg(long, value_name = "N", value_parser = page_offset)]
        offset: Option<u32>,
    },
    /// Log in, check, or log out of your account.
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// Read, set, or list configuration values.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Debug, Subcommand)]
enum AuthCommand {
    /// Log in to your skilld.dev account.
    Login {
        /// Print the authorization URL without launching a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Show whether you are logged in, and as which account.
    Status,
    /// Log out and remove the stored sign-in.
    Logout,
}

#[derive(Debug, Subcommand)]
enum AccountCommand {
    /// Change one account setting.
    #[command(
        long_about = "Change one account setting.\n\nKEY and VALUE:\n  email ADDRESS\n      The address skilld emails. It takes effect at once.\n  digest on|off\n      The email that reports changes to your watched Repositories.\n  weekly on|off\n      The weekly email: Skills you liked that changed, plus what trended.\n  likes-public on|off\n      Whether anyone can read your liked Skills at /@LOGIN/liked.\n  repository-indexing on|off\n      Whether skilld.dev may scan your public Repositories for Skills."
    )]
    Set {
        /// The setting, such as digest.
        #[arg(value_name = "KEY")]
        key: String,
        /// The new value, such as off.
        #[arg(value_name = "VALUE")]
        value: String,
    },
    /// Scan your public GitHub Repositories for Skills and index them.
    Scan,
    /// Remove every Skill of one of your Repositories from the registry.
    Unpublish {
        /// Your Repository as OWNER/REPOSITORY.
        #[arg(value_name = "REPOSITORY")]
        repository: String,
    },
}

#[derive(Debug, Subcommand)]
enum StarsCommand {
    /// Import your GitHub stars again, every page.
    Import,
}

#[derive(Debug, Subcommand)]
enum CollectionCommand {
    /// Create a collection at skilld.dev/@LOGIN/SLUG.
    Create {
        /// Lowercase letters, digits, and hyphens.
        #[arg(value_name = "SLUG")]
        slug: String,
        /// The collection title.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// Your introduction to the collection.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
    },
    /// Add a Skill to one of your collections.
    Add {
        /// The collection as @LOGIN/SLUG.
        #[arg(value_name = "@LOGIN/SLUG")]
        collection: String,
        /// The Skill as OWNER/REPOSITORY/SKILL.
        #[arg(value_name = "SKILL")]
        skill: String,
        /// Why you picked the Skill. Without it, a stored reason stays.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Remove a Skill from one of your collections.
    Remove {
        /// The collection as @LOGIN/SLUG.
        #[arg(value_name = "@LOGIN/SLUG")]
        collection: String,
        /// The Skill as OWNER/REPOSITORY/SKILL.
        #[arg(value_name = "SKILL")]
        skill: String,
    },
}

#[derive(Debug, Subcommand)]
enum TokensCommand {
    /// Create a token. skilld prints its secret once.
    Create {
        /// A name that says where the token works, such as CI deploy.
        #[arg(long, value_name = "LABEL")]
        label: String,
        /// Days until the token stops working. Without it, the token has no set end.
        #[arg(long, value_name = "DAYS")]
        ttl_days: Option<u32>,
    },
    /// Revoke one token. It stops working at once.
    Revoke {
        /// The token ID skilld tokens prints.
        #[arg(value_name = "ID")]
        id: u64,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print one configuration value.
    Get {
        /// agent.targets or install.mode.
        key: String,
    },
    /// Save one configuration value for later commands.
    Set {
        /// agent.targets or install.mode.
        key: String,
        /// Agent target ids separated by commas, or copy or symlink for install.mode.
        value: String,
    },
    /// Print every configuration value.
    List,
}

/// One Skill an install wrote, with the source the lockfile now records.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledSkill {
    pub name: String,
    /// The installed Skill directory for each selected Agent target.
    pub target_paths: Vec<PathBuf>,
    pub source: LockedSource,
    /// `verified`, `local`, or `unverified`.
    pub source_status: &'static str,
    /// The Skill page skilld.dev named for this delivery. `None` when it named
    /// none. The lockfile never records it.
    pub page_url: Option<String>,
    pub external_references: Vec<ExternalReference>,
    /// Set when SKILL.md declares another name than the installed folder.
    pub name_warning: Option<String>,
    /// Original upstream Skill name when installed with `--rename`.
    pub renamed_from: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportEntry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub project_skills_dir: &'static str,
    pub global_skills_dir: Option<String>,
    pub detection: &'static str,
    pub detected: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsReport {
    pub scope: &'static str,
    pub detected_only: bool,
    pub agents: Vec<AgentReportEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedSkillTarget {
    pub agent: AgentTargetId,
    pub mode: InstallMode,
    pub path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JsonLockedSource {
    Local {
        path: String,
    },
    BundledSkilld,
    Remote {
        source: String,
        #[serde(rename = "commitSha")]
        commit_sha: String,
        #[serde(rename = "skillPath")]
        skill_path: String,
    },
}

impl From<&LockedSource> for JsonLockedSource {
    fn from(source: &LockedSource) -> Self {
        match source {
            LockedSource::Local { path } => Self::Local { path: path.clone() },
            LockedSource::BundledSkilld => Self::BundledSkilld,
            LockedSource::Remote {
                source,
                commit_sha,
                skill_path,
            } => Self::Remote {
                source: source.clone(),
                commit_sha: commit_sha.clone(),
                skill_path: skill_path.clone(),
            },
        }
    }
}

impl From<LockedSource> for JsonLockedSource {
    fn from(source: LockedSource) -> Self {
        match source {
            LockedSource::Local { path } => Self::Local { path },
            LockedSource::BundledSkilld => Self::BundledSkilld,
            LockedSource::Remote {
                source,
                commit_sha,
                skill_path,
            } => Self::Remote {
                source,
                commit_sha,
                skill_path,
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedInstalledSkill {
    pub name: String,
    pub scope: &'static str,
    pub path: String,
    pub status: &'static str,
    pub source: JsonLockedSource,
    pub source_status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    pub targets: Vec<ListedSkillTarget>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockFilePaths {
    pub project: String,
    pub global: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListReport {
    pub scope: &'static str,
    pub skills: Vec<ListedInstalledSkill>,
    pub lock_files: LockFilePaths,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePlanEntry {
    pub name: String,
    pub status: &'static str,
    pub source: JsonLockedSource,
    pub source_status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    pub targets: Vec<ListedSkillTarget>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePlan {
    pub scope: &'static str,
    pub dry_run: bool,
    pub frozen_lockfile: bool,
    pub entries: Vec<RestorePlanEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReportEntry {
    pub name: String,
    pub source_status: &'static str,
    pub status: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub skills: Vec<VerifyReportEntry>,
    #[serde(skip)]
    pub lines: Vec<Line>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonInstalledSkill<'a> {
    name: &'a str,
    target_paths: Vec<String>,
    source: JsonLockedSource,
    source_status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    renamed_from: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name_warning: Option<&'a str>,
}

impl<'a> From<&'a InstalledSkill> for JsonInstalledSkill<'a> {
    fn from(skill: &'a InstalledSkill) -> Self {
        Self {
            name: &skill.name,
            target_paths: skill
                .target_paths
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
            source: JsonLockedSource::from(&skill.source),
            source_status: skill.source_status,
            renamed_from: skill.renamed_from.as_deref(),
            page_url: skill.page_url.as_deref(),
            name_warning: skill.name_warning.as_deref(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonAddFailure<'a> {
    skill: &'a str,
    code: &'static str,
    message: &'a str,
}

pub trait Host {
    fn doctor(
        &self,
        _options: &doctor::DoctorOptions,
    ) -> Result<doctor::DoctorReport, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill discovery is unavailable on this host",
        ))
    }
    fn sync(&self, _request: SyncRequest) -> Result<SyncReport, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill sync is unavailable on this host",
        ))
    }
    fn list(&self, scope: InstallScope) -> Result<Vec<String>, CommandError>;

    fn install(
        &self,
        source: InstallSource,
        scope: InstallScope,
    ) -> Result<InstalledSkill, CommandError>;

    fn install_request(
        &self,
        request: InstallRequest,
    ) -> Result<Vec<InstalledSkill>, CommandError> {
        if !request.targets.is_empty() || request.mode.is_some() {
            return Err(CommandError::unsupported_host(
                "Agent target selection is unavailable on this host",
            ));
        }
        let InstallOperation::Install(source) = request.operation else {
            return Err(CommandError::unsupported_host(
                "lockfile restore is unavailable",
            ));
        };
        self.install(source, request.scope).map(|skill| vec![skill])
    }

    fn run_skill(
        &self,
        _source: InstallSource,
        _files: &[String],
        _revision: Option<&CommitSha>,
    ) -> Result<RunOutcome, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill runs are unavailable on this host",
        ))
    }

    fn list_skills(&self, _reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill listings are unavailable on this host",
        ))
    }

    fn list_direct_skills(&self, _reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
        Err(CommandError::unsupported_host(
            "Direct Skill listings are unavailable on this host",
        ))
    }

    /// Ask the person to approve the behaviors a remote run holds.
    ///
    /// A host that cannot ask answers `Unavailable`, and the run stops.
    fn confirm_behaviors(
        &self,
        _skill: &str,
        _behaviors: &[&skilld_core::Behavior],
    ) -> Result<BehaviorDecision, CommandError> {
        Ok(BehaviorDecision::Unavailable)
    }

    /// Choose which listed Skills to install.
    ///
    /// A host that cannot ask requires --all when several Skills are listed.
    fn choose_skills(&self, listing: &SkillListing) -> Result<Vec<ListedSkill>, CommandError> {
        RequireSkillSelection.choose(listing)
    }

    fn view(&self, _name: &str, _scope: InstallScope) -> Result<SkillView, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill details are unavailable on this host",
        ))
    }

    fn remove(&self, _name: &str, _scope: InstallScope) -> Result<(), CommandError> {
        Err(CommandError::unsupported_host(
            "Skill removal is unavailable on this host",
        ))
    }

    fn search(
        &self,
        _query: &str,
        _limit: u8,
    ) -> Result<skilld_core::SearchResponse, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill search is unavailable on this host",
        ))
    }

    fn verify(&self, _name: Option<&str>) -> Result<Vec<Line>, CommandError> {
        Err(CommandError::unsupported_host(
            "source verification is unavailable on this host",
        ))
    }

    fn verify_detailed(&self, name: Option<&str>) -> Result<VerifyReport, CommandError> {
        let lines = self.verify(name)?;
        Ok(VerifyReport {
            skills: Vec::new(),
            lines,
        })
    }

    fn agents_report(
        &self,
        scope: InstallScope,
        detected_only: bool,
    ) -> Result<AgentsReport, CommandError> {
        let agents = if detected_only {
            Vec::new()
        } else {
            AGENT_TARGETS
                .iter()
                .map(|target| AgentReportEntry {
                    id: target.id.as_str(),
                    display_name: target.display_name,
                    project_skills_dir: target.project_skills_dir,
                    global_skills_dir: None,
                    detection: match target.detection {
                        skilld_core::TargetDetection::Detected => "detected",
                        skilld_core::TargetDetection::ExplicitOnly => "explicit",
                    },
                    detected: false,
                })
                .collect()
        };
        Ok(AgentsReport {
            scope: scope.as_str(),
            detected_only,
            agents,
        })
    }

    fn list_detailed(
        &self,
        scope: Option<InstallScope>,
        _agents: &[AgentTargetId],
    ) -> Result<ListReport, CommandError> {
        let active_scope = scope.unwrap_or(InstallScope::Project);
        let names = self.list(active_scope)?;
        Ok(ListReport {
            scope: scope.map_or("all", InstallScope::as_str),
            skills: names
                .into_iter()
                .map(|name| ListedInstalledSkill {
                    name,
                    scope: active_scope.as_str(),
                    path: String::new(),
                    status: "tracked",
                    source: JsonLockedSource::BundledSkilld,
                    source_status: "local",
                    renamed_from: None,
                    targets: Vec::new(),
                })
                .collect(),
            lock_files: LockFilePaths {
                project: String::new(),
                global: String::new(),
            },
        })
    }

    fn restore_check(
        &self,
        _scope: InstallScope,
        _dry_run: bool,
        _frozen_lockfile: bool,
    ) -> Result<RestorePlan, CommandError> {
        Err(CommandError::unsupported_host(
            "Lockfile restore check is unavailable on this host",
        ))
    }

    fn update(
        &self,
        _name: Option<&str>,
        _scope: InstallScope,
        _allowed: &[String],
    ) -> Result<Vec<Line>, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill update is unavailable on this host",
        ))
    }

    fn update_filtered(
        &self,
        name: Option<&str>,
        source: Option<&str>,
        scope: InstallScope,
        allowed: &[String],
    ) -> Result<Vec<Line>, CommandError> {
        if source.is_some() {
            return Err(CommandError::unsupported_host(
                "Filtered Skill update is unavailable on this host",
            ));
        }
        self.update(name, scope, allowed)
    }

    fn update_selected(&self, items: &[UpdatePlanItem]) -> Result<Vec<Line>, CommandError> {
        validate_update_selection(items)?;
        Err(CommandError::unsupported_host(
            "Selected Skill updates are unavailable on this host",
        ))
    }

    fn update_check(&self, _name: Option<&str>) -> Result<UpdatePlanV1, CommandError> {
        Err(CommandError::unsupported_host(
            "Skill update checks are unavailable on this host",
        ))
    }

    fn update_check_filtered(
        &self,
        name: Option<&str>,
        source: Option<&str>,
    ) -> Result<UpdatePlanV1, CommandError> {
        if source.is_some() {
            return Err(CommandError::unsupported_host(
                "Filtered Skill update checks are unavailable on this host",
            ));
        }
        self.update_check(name)
    }

    fn outdated(&self, _all: bool, _platform: CommandPlatform) -> Result<Vec<Line>, CommandError> {
        Err(CommandError::unsupported_host(
            "Outdated Skill reports are unavailable on this host",
        ))
    }

    fn config_get(&self, _key: &str) -> Result<String, CommandError> {
        Err(CommandError::unsupported_host(
            "configuration is unavailable on this host",
        ))
    }

    fn config_set(&self, _key: &str, _value: &str) -> Result<(), CommandError> {
        Err(CommandError::unsupported_host(
            "configuration is unavailable on this host",
        ))
    }

    fn config_list(&self) -> Result<Vec<Line>, CommandError> {
        Err(CommandError::unsupported_host(
            "configuration is unavailable on this host",
        ))
    }

    fn auth_status(&self) -> Result<bool, CommandError> {
        Err(CommandError::unsupported_host(
            "credential access is unavailable on this host",
        ))
    }

    /// The skilld.dev public API, for discovery and account commands.
    fn api(&self) -> Result<&dyn SkilldApi, CommandError> {
        Err(CommandError::unsupported_host(
            "the skilld.dev API is unavailable on this host",
        ))
    }

    fn auth_login(&self) -> Result<(), CommandError> {
        Err(CommandError::unsupported_host(
            "browser access is unavailable on this host",
        ))
    }

    fn auth_login_without_browser(&self) -> Result<(), CommandError> {
        Err(CommandError::unsupported_host(
            "manual authorization is unavailable on this host",
        ))
    }

    fn auth_logout(&self) -> Result<(), CommandError> {
        Err(CommandError::unsupported_host(
            "credential access is unavailable on this host",
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandErrorKind {
    Usage,
    Operation,
    /// The same command can pass later: a network fault, a timeout, or a
    /// service that is busy or deploying.
    Retryable,
}

/// The exit code of a failure that the same command can pass later.
///
/// It is `EX_TEMPFAIL` from sysexits.h. A usage error exits with 2, and every
/// other failure with 1.
pub const RETRYABLE_EXIT_CODE: u8 = 75;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandError {
    pub kind: CommandErrorKind,
    pub code: &'static str,
    pub message: String,
    /// What the Agent that reads the failure does next.
    pub next_step: Option<String>,
}

impl CommandError {
    pub fn usage(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: CommandErrorKind::Usage,
            code,
            message: message.into(),
            next_step: None,
        }
    }

    pub fn operation(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: CommandErrorKind::Operation,
            code,
            message: message.into(),
            next_step: None,
        }
    }

    pub fn unsupported_host(message: impl Into<String>) -> Self {
        Self::operation("UNSUPPORTED_HOST", message)
    }

    pub fn service(message: impl Into<String>) -> Self {
        Self::operation("SERVICE_UNAVAILABLE", message)
    }

    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::operation("NOT_IMPLEMENTED", message)
    }

    pub fn input(message: impl Into<String>) -> Self {
        Self::usage("INVALID_SOURCE", message)
    }

    fn direct_local_install_source() -> Self {
        Self::usage(
            "DIRECT_SOURCE_REQUIRED",
            "--direct cannot install a local Skill. Remove --direct, then run the same command again.",
        )
    }

    fn direct_bundled_install_source() -> Self {
        Self::usage(
            "DIRECT_SOURCE_REQUIRED",
            "--direct cannot install the skilld-maintained Skill. Run skilld install skilld --global instead",
        )
    }

    fn direct_local_run_source() -> Self {
        Self::usage(
            "DIRECT_SOURCE_REQUIRED",
            "--direct cannot run a local Skill. Remove --direct, then run the same command again.",
        )
    }

    fn direct_bundled_run_source() -> Self {
        Self::usage(
            "DIRECT_SOURCE_REQUIRED",
            "--direct cannot run the skilld-maintained Skill. Run skilld run skilld without --direct.",
        )
    }

    fn direct_multi_skill_ref(reference: &MultiSkillRef) -> Self {
        Self::usage(
            "DIRECT_SOURCE_REQUIRED",
            format!(
                "--direct needs one Skill source. {reference} names several Skills. Remove --direct, then run the same command again."
            ),
        )
    }

    fn remote_file_revision() -> Self {
        Self::input(
            "Remote --file reads require --revision. Run the Skill without --file first. Then repeat this run with the returned revision.",
        )
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::usage("INVALID_CONFIG", message)
    }

    pub fn filesystem(message: impl Into<String>) -> Self {
        Self::operation("SERVICE_UNAVAILABLE", message)
    }

    pub fn domain(error: DomainError) -> Self {
        Self::usage(error.code(), error.to_string())
    }

    pub fn store(error: StoreError) -> Self {
        Self::operation(error.code(), error.to_string())
    }

    pub fn remote(error: skilld_core::RemoteError) -> Self {
        let kind = if matches!(
            error.code,
            "INVALID_SEARCH" | "INVALID_SOURCE" | "DIRECT_SOURCE_REQUIRED" | "INVALID_REQUEST"
        ) {
            CommandErrorKind::Usage
        } else {
            CommandErrorKind::Operation
        };
        Self {
            kind,
            code: error.code,
            message: error.message,
            next_step: error.next_step,
        }
    }

    /// A failed remote run, with the next step for the Agent that reads it.
    ///
    /// The remote layer names the step when it knows more than the code, such
    /// as the retries it made or a source URL. Otherwise the code decides it.
    /// A failure that the same command can pass later exits with
    /// [`RETRYABLE_EXIT_CODE`].
    pub fn remote_run(error: skilld_core::RemoteError) -> Self {
        let retryable = is_retryable_remote(error.code);
        let next_step = error
            .next_step
            .clone()
            .unwrap_or_else(|| remote_next_step(error.code).to_owned());
        let mut command = Self::remote(error);
        if retryable {
            command.kind = CommandErrorKind::Retryable;
        }
        command.next_step = Some(next_step);
        command
    }

    fn exit_code(&self) -> u8 {
        match self.kind {
            CommandErrorKind::Usage => 2,
            CommandErrorKind::Operation => 1,
            CommandErrorKind::Retryable => RETRYABLE_EXIT_CODE,
        }
    }
}

/// A remote failure that the same command can pass later.
fn is_retryable_remote(code: &str) -> bool {
    matches!(
        code,
        "HTTP_TRANSPORT"
            | "RESOLUTION_TIMEOUT"
            | "SERVICE_UNAVAILABLE"
            | "RATE_LIMITED"
            | "SOURCE_UNAVAILABLE"
            | "SIGNER_UNAVAILABLE"
            | "CHECK_UNAVAILABLE"
            | "ARTIFACT_SIZE_MISMATCH"
            | "ARTIFACT_DIGEST_MISMATCH"
            | "ARTIFACT_EXPIRED"
            | "ATTESTATION_EXPIRED"
            | "SIGNING_KEY_UNKNOWN"
    )
}

/// The next step for a remote failure, from its code alone.
fn remote_next_step(code: &str) -> &'static str {
    match code {
        "HTTP_TRANSPORT" => {
            "The Skill did not cause this failure. Run the same command once more. If it fails again, tell the user to check the network connection."
        }
        "RESOLUTION_TIMEOUT" => {
            "The Skill did not cause this failure. Run the same command once more."
        }
        "SOURCE_NOT_FOUND" => {
            "Do not retry this ref. Check the owner, Repository, and Skill name. To find the Skill, run skilld search with words from its name."
        }
        "CANCELLED" => "The run stopped before it finished. Run it again only if the user asks.",
        code if is_retryable_remote(code) => {
            "skilld already repeated the request. Run the same command again in a minute."
        }
        _ => {
            "Do not retry. The same command gives the same result. Tell the user why skilld stopped, from the message above."
        }
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CommandError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommandResult {
    pub exit_code: u8,
}

pub fn interactive_update_requested<I, T>(args: I) -> Result<bool, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::try_parse_from(args).map(|cli| {
        matches!(
            cli.command,
            Command::Update {
                interactive: true,
                ..
            }
        )
    })
}

pub fn interactive_doctor_requested<I, T>(
    args: I,
) -> Result<Option<doctor::DoctorOptions>, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::try_parse_from(args).map(|cli| match cli.command {
        Command::Doctor { options } if !cli.json && !cli.plain => Some(options),
        _ => None,
    })
}

enum CommandOutput {
    Doctor(doctor::DoctorReport),
    Sync(SyncReport),
    Screen(Screen),
    /// One command with both a rendered screen and a structured JSON payload.
    Structured {
        command: &'static str,
        screen: Screen,
        data: serde_json::Value,
        exit_code: u8,
    },
    /// One public API answer: JSON carries the answer, text carries the screen.
    Api(discover::ApiOutput),
    Search(SearchOutcome),
    UpdateCheck(UpdatePlanV1),
    Run(RunOutcome),
}

pub fn run<I, T, H, O, E>(args: I, host: &H, stdout: &mut O, stderr: &mut E) -> CommandResult
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
    H: Host,
    O: Write,
    E: Write,
{
    run_with_output(
        args,
        host,
        OutputContext::Plain {
            platform: CommandPlatform::current(),
        },
        stdout,
        stderr,
    )
}

pub fn run_with_output<I, T, H, O, E>(
    args: I,
    host: &H,
    context: OutputContext,
    stdout: &mut O,
    stderr: &mut E,
) -> CommandResult
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
    H: Host,
    O: Write,
    E: Write,
{
    let args = args.into_iter().map(Into::into).collect::<Vec<OsString>>();
    let (requested_json, requested_plain) = requested_output(&args);
    let requested_mode = if requested_json && requested_plain {
        OutputMode::Plain {
            platform: context.platform(),
        }
    } else {
        resolve_mode(requested_json, requested_plain, context)
    };
    let args = match v2_command(args) {
        V2Command::Current(args) => args,
        V2Command::Removed(error) => {
            let _ = stderr.write_all(&render_error(&error, requested_mode));
            return CommandResult {
                exit_code: error.exit_code(),
            };
        }
    };
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            let display = matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            );
            let target: &mut dyn Write = if display { stdout } else { stderr };
            let rendered = if requested_mode == OutputMode::JsonV1 {
                if display {
                    output::render_display(
                        error.kind(),
                        &display_path(&args),
                        error.to_string().trim(),
                    )
                } else {
                    render_error(&parse_error(&error, &args, requested_mode), requested_mode)
                }
            } else if display || matches!(requested_mode, OutputMode::Human { .. }) {
                terminal_safe_clap_text(&args, error.kind(), requested_mode).into_bytes()
            } else {
                render_error(&parse_error(&error, &args, requested_mode), requested_mode)
            };
            if target.write_all(&rendered).is_err() {
                return CommandResult {
                    exit_code: if display { 1 } else { 2 },
                };
            }
            return CommandResult {
                exit_code: if display { 0 } else { 2 },
            };
        }
    };

    let mode = resolve_mode(cli.json, cli.plain, context);
    if matches!(&cli.command, Command::Update { check: true, .. }) && mode != OutputMode::JsonV1 {
        let error = CommandError::usage("UNSUPPORTED_OUTPUT", "Skill update checks need --json");
        if stderr.write_all(&render_error(&error, mode)).is_err() {
            return CommandResult { exit_code: 2 };
        }
        return CommandResult { exit_code: 2 };
    }
    if mode == OutputMode::JsonV1 && !supports_json(&cli.command) {
        let error = CommandError::usage(
            "UNSUPPORTED_OUTPUT",
            "JSON output is available for agents, doctor, sync, search, run, install, add, list, remove, verify, update --check, view of a registry ref, and every skilld.dev account and discovery command",
        );
        if stderr.write_all(&render_error(&error, mode)).is_err() {
            return CommandResult { exit_code: 2 };
        }
        return CommandResult { exit_code: 2 };
    }

    match dispatch(cli.command, host, context.platform()) {
        Ok(CommandOutput::Doctor(report)) => {
            let bytes = if mode == OutputMode::JsonV1 {
                output::render_api(
                    "doctor",
                    &serde_json::to_value(&report).expect("serializable report"),
                )
            } else {
                Ok(doctor::render_plain(&report).into_bytes())
            };
            match bytes {
                Ok(bytes) => write_success_with_exit(
                    &bytes,
                    mode,
                    stdout,
                    stderr,
                    u8::from(!report.problems.is_empty()),
                ),
                Err(error) => {
                    let _ = stderr.write_all(&render_error(&error, mode));
                    CommandResult { exit_code: 2 }
                }
            }
        }
        Ok(CommandOutput::Screen(screen)) => {
            let bytes = match mode {
                OutputMode::Human { color, width, .. } => screen.render_human_width(color, width),
                OutputMode::Plain { .. } | OutputMode::JsonV1 => screen.render_plain(),
            };
            write_success(bytes.as_bytes(), mode, stdout, stderr)
        }
        Ok(CommandOutput::Structured {
            command,
            screen,
            data,
            exit_code,
        }) => {
            let bytes = match mode {
                OutputMode::Human { color, width, .. } => {
                    screen.render_human_width(color, width).into_bytes()
                }
                OutputMode::Plain { .. } => screen.render_plain().into_bytes(),
                OutputMode::JsonV1 => match output::render_api(command, &data) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let _ = stderr.write_all(&render_error(&error, mode));
                        return CommandResult {
                            exit_code: error.exit_code(),
                        };
                    }
                },
            };
            write_success_with_exit(&bytes, mode, stdout, stderr, exit_code)
        }
        Ok(CommandOutput::Sync(report)) => {
            let screen = Screen::new(report.lines());
            let bytes = match mode {
                OutputMode::Human { color, width, .. } => {
                    screen.render_human_width(color, width).into_bytes()
                }
                OutputMode::Plain { .. } => screen.render_plain().into_bytes(),
                OutputMode::JsonV1 => {
                    match output::render_api("sync", &serde_json::json!(report)) {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            let _ = stderr.write_all(&render_error(&error, mode));
                            return CommandResult {
                                exit_code: error.exit_code(),
                            };
                        }
                    }
                }
            };
            write_success_with_exit(&bytes, mode, stdout, stderr, u8::from(!report.current))
        }
        Ok(CommandOutput::Api(output)) => {
            let bytes = match mode {
                OutputMode::Human { color, width, .. } => {
                    output.human.render_human_width(color, width).into_bytes()
                }
                OutputMode::Plain { .. } => output.plain.into_bytes(),
                OutputMode::JsonV1 => match output::render_api(output.command, &output.data) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let _ = stderr.write_all(&render_error(&error, mode));
                        return CommandResult {
                            exit_code: error.exit_code(),
                        };
                    }
                },
            };
            write_success(&bytes, mode, stdout, stderr)
        }
        Ok(CommandOutput::Search(outcome)) => match render_search(&outcome, mode) {
            Ok(bytes) => write_success(&bytes, mode, stdout, stderr),
            Err(error) => {
                if stderr.write_all(&render_error(&error, mode)).is_err() {
                    return CommandResult {
                        exit_code: error.exit_code(),
                    };
                }
                CommandResult {
                    exit_code: error.exit_code(),
                }
            }
        },
        Ok(CommandOutput::Run(outcome)) => match render_run(&outcome, mode) {
            Ok(bytes) => write_success(&bytes, mode, stdout, stderr),
            Err(error) => {
                if stderr.write_all(&render_error(&error, mode)).is_err() {
                    return CommandResult {
                        exit_code: error.exit_code(),
                    };
                }
                CommandResult {
                    exit_code: error.exit_code(),
                }
            }
        },
        Ok(CommandOutput::UpdateCheck(outcome)) => match render_update_check(&outcome, mode) {
            Ok(bytes) => {
                let exit_code = if outcome.is_incomplete() {
                    2
                } else if outcome.has_changes() {
                    1
                } else {
                    0
                };
                write_success_with_exit(&bytes, mode, stdout, stderr, exit_code)
            }
            Err(error) => {
                if stderr.write_all(&render_error(&error, mode)).is_err() {
                    return CommandResult {
                        exit_code: error.exit_code(),
                    };
                }
                CommandResult {
                    exit_code: error.exit_code(),
                }
            }
        },
        Err(error) => {
            if stderr.write_all(&render_error(&error, mode)).is_err() {
                return CommandResult {
                    exit_code: error.exit_code(),
                };
            }
            CommandResult {
                exit_code: error.exit_code(),
            }
        }
    }
}

const MIGRATION_GUIDE: &str =
    "https://github.com/skilld-dev/skilld/blob/main/docs/migrate-v2-to-v3.md";

enum V2Command {
    Current(Vec<OsString>),
    Removed(CommandError),
}

/// Maps a skilld v2 command to its v3 replacement, or names why v3 removed it.
fn v2_command(mut args: Vec<OsString>) -> V2Command {
    let Some(index) = args
        .iter()
        .skip(1)
        .position(|argument| !argument.to_string_lossy().starts_with('-'))
        .map(|position| position + 1)
    else {
        return V2Command::Current(args);
    };
    let replacement: &[&str] = match args[index].to_str() {
        Some("login") => &["auth", "login"],
        Some("logout") => &["auth", "logout"],
        Some("whoami") => &["auth", "status"],
        Some("info") => &["list"],
        Some("prepare") => &["install"],
        Some("author") => {
            return V2Command::Removed(CommandError::usage(
                "REMOVED_COMMAND",
                format!(
                    "skilld v3 has no author command. Ask your Agent to run the generate-package-skill, generate-project-skill, or review-skill Skill, or use skilld-harness. See {MIGRATION_GUIDE}"
                ),
            ));
        }
        // v3 brings back watch, unwatch, and changes on the skilld.dev API.
        Some(command @ ("cache" | "setup" | "uninstall" | "pull")) => {
            return V2Command::Removed(CommandError::usage(
                "REMOVED_COMMAND",
                format!("skilld v3 removed the {command} command. See {MIGRATION_GUIDE}"),
            ));
        }
        _ => return V2Command::Current(args),
    };
    args.splice(index..=index, replacement.iter().map(OsString::from));
    V2Command::Current(args)
}

fn terminal_safe_clap_text(
    args: &[OsString],
    expected_kind: ErrorKind,
    mode: OutputMode,
) -> String {
    let styles = Styles::styled()
        .header(AnsiColor::Cyan.on_default().bold())
        .usage(AnsiColor::Cyan.on_default().bold())
        .literal(AnsiColor::Cyan.on_default().bold())
        .error(AnsiColor::Red.on_default().bold())
        .invalid(AnsiColor::Yellow.on_default())
        .valid(AnsiColor::Green.on_default());
    let mut command = Cli::command().styles(styles);
    let color = matches!(mode, OutputMode::Human { color: true, .. });
    if let OutputMode::Human { width, .. } = mode {
        command = command.term_width(usize::from(width));
    }
    let safe_args = args.iter().map(terminal_safe_argument);
    let text = match command.try_get_matches_from(safe_args) {
        Err(error) if error.kind() == expected_kind => {
            if color {
                // Arguments are escaped before Clap formats them. Only Clap's
                // own styles may contain terminal control sequences here.
                return error.render().ansi().to_string();
            }
            error.to_string()
        }
        _ => "error: invalid command arguments\n\nFor more information, try '--help'.\n".to_owned(),
    };
    let mut safe = String::new();
    for character in text.chars() {
        match character {
            '\n' | '\t' => safe.push(character),
            '\r' => safe.push_str("\\r"),
            character if is_unsafe_terminal(character) => {
                safe.push_str(&format!("\\u{{{:04X}}}", u32::from(character)));
            }
            character => safe.push(character),
        }
    }
    safe
}

/// A parse error as one record: Clap's summary and the name it would suggest.
fn parse_error(error: &clap::Error, args: &[OsString], mode: OutputMode) -> CommandError {
    let text = error.to_string();
    let summary = text
        .split("\n\n")
        .next()
        .unwrap_or_default()
        .trim()
        .trim_start_matches("error: ");
    let message = if mode == OutputMode::JsonV1 {
        // Detail from Clap's context, so a raw newline in an argument stays out.
        let first = summary.lines().next().unwrap_or_default();
        match parse_error_detail(error) {
            Some(detail) => format!("{first} {detail}"),
            None => first.to_owned(),
        }
    } else {
        // Clap's indented detail joins the summary line.
        summary.replace("\n  ", " ")
    };
    let message = if message.is_empty() {
        "invalid command arguments".to_owned()
    } else {
        message
    };
    let suggestion = [
        ContextKind::SuggestedSubcommand,
        ContextKind::SuggestedArg,
        ContextKind::SuggestedValue,
    ]
    .into_iter()
    .find_map(|kind| match error.get(kind) {
        Some(ContextValue::String(name)) => Some(name.clone()),
        Some(ContextValue::Strings(names)) if !names.is_empty() => Some(names.join(" or ")),
        _ => None,
    });
    let help = format!("{} --help", display_path(args));
    let next_step = match suggestion {
        Some(name) => format!(
            "Did you mean {name}? Fix the arguments, then run the same command again. {help} lists them."
        ),
        None => format!("Fix the arguments, then run the same command again. {help} lists them."),
    };
    CommandError {
        next_step: Some(next_step),
        ..CommandError::usage("INVALID_ARGUMENT", message)
    }
}

/// The names Clap lists under its summary: missing arguments or valid values.
fn parse_error_detail(error: &clap::Error) -> Option<String> {
    let names = |kind| match error.get(kind) {
        Some(ContextValue::Strings(names)) if !names.is_empty() => Some(names.join(", ")),
        _ => None,
    };
    match error.kind() {
        ErrorKind::MissingRequiredArgument => names(ContextKind::InvalidArg),
        ErrorKind::InvalidValue => {
            names(ContextKind::ValidValue).map(|values| format!("[possible values: {values}]"))
        }
        ErrorKind::MissingSubcommand => {
            names(ContextKind::ValidSubcommand).map(|values| format!("[subcommands: {values}]"))
        }
        _ => None,
    }
}

fn terminal_safe_argument(argument: &OsString) -> OsString {
    let mut safe = String::new();
    for character in argument.to_string_lossy().chars() {
        match character {
            '\n' => safe.push_str("\\n"),
            '\r' => safe.push_str("\\r"),
            '\t' => safe.push_str("\\t"),
            character if is_unsafe_terminal(character) => {
                safe.push_str(&format!("\\u{{{:04X}}}", u32::from(character)));
            }
            character => safe.push(character),
        }
    }
    OsString::from(safe)
}

fn requested_output(args: &[OsString]) -> (bool, bool) {
    let mut json = false;
    let mut plain = false;
    for argument in args.iter().skip(1) {
        if argument == "--" {
            break;
        }
        if argument == "--json" {
            json = true;
        } else if argument == "--plain" {
            plain = true;
        }
    }
    (json, plain)
}

/// Whether one command can answer `--json`.
fn supports_json(command: &Command) -> bool {
    match command {
        Command::Agents { .. }
        | Command::Doctor { .. }
        | Command::Sync { .. }
        | Command::Search { .. }
        | Command::Run { .. }
        | Command::Install { .. }
        | Command::Add { .. }
        | Command::List { .. }
        | Command::Remove { .. }
        | Command::Verify { .. }
        | Command::Update { check: true, .. }
        | Command::Browse { .. }
        | Command::Trending { .. }
        | Command::Tracks { .. }
        | Command::Index { .. }
        | Command::Curators { .. }
        | Command::Account { .. }
        | Command::Like { .. }
        | Command::Unlike { .. }
        | Command::Likes { .. }
        | Command::Watch { .. }
        | Command::Unwatch { .. }
        | Command::Watches { .. }
        | Command::Changes { .. }
        | Command::Stars { .. }
        | Command::Collection { .. }
        | Command::Tokens { .. } => true,
        // A registry ref answers from skilld.dev, and a malformed one fails
        // in JSON too. An installed Skill name keeps its text-only view.
        Command::View { skill, .. } => discover::is_registry_ref(skill),
        _ => false,
    }
}

fn display_path(args: &[OsString]) -> String {
    let commands = [
        "agents",
        "doctor",
        "sync",
        "search",
        "install",
        "add",
        "run",
        "list",
        "view",
        "remove",
        "update",
        "verify",
        "auth",
        "config",
        "browse",
        "trending",
        "tracks",
        "index",
        "curators",
        "account",
        "like",
        "unlike",
        "likes",
        "watch",
        "unwatch",
        "watches",
        "changes",
        "stars",
        "collection",
        "tokens",
    ];
    let mut path = vec!["skilld"];
    if let Some(command) = args
        .iter()
        .skip(1)
        .filter_map(|argument| argument.to_str())
        .find(|argument| commands.contains(argument))
    {
        path.push(command);
    }
    path.join(" ")
}

fn write_success<O: Write, E: Write>(
    bytes: &[u8],
    mode: OutputMode,
    stdout: &mut O,
    stderr: &mut E,
) -> CommandResult {
    write_success_with_exit(bytes, mode, stdout, stderr, 0)
}

fn write_success_with_exit<O: Write, E: Write>(
    bytes: &[u8],
    mode: OutputMode,
    stdout: &mut O,
    stderr: &mut E,
    exit_code: u8,
) -> CommandResult {
    match stdout.write_all(bytes) {
        Ok(()) => CommandResult { exit_code },
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            CommandResult { exit_code: 0 }
        }
        Err(_) => {
            let error =
                CommandError::operation("OUTPUT_WRITE_FAILED", "Skill output could not be written");
            let _ = stderr.write_all(&render_error(&error, mode));
            CommandResult { exit_code: 1 }
        }
    }
}

pub fn run_stdio_probe<R: Read, O: Write, E: Write>(
    stdin: &mut R,
    stdout: &mut O,
    stderr: &mut E,
) -> CommandResult {
    let mut input = String::new();
    match stdin.take(4096).read_to_string(&mut input) {
        Ok(_) => {
            if write!(stdout, "stdin:{input}").is_err() || writeln!(stderr, "stderr:probe").is_err()
            {
                return CommandResult { exit_code: 2 };
            }
            CommandResult { exit_code: 0 }
        }
        Err(error) => {
            if writeln!(stderr, "SERVICE_UNAVAILABLE: cannot read stdin: {error}").is_err() {
                return CommandResult { exit_code: 2 };
            }
            CommandResult { exit_code: 2 }
        }
    }
}

fn dispatch<H: Host>(
    command: Command,
    host: &H,
    platform: CommandPlatform,
) -> Result<CommandOutput, CommandError> {
    match command {
        Command::Agents { global, detected } => {
            let report = host.agents_report(scope(global), detected)?;
            let header = if detected {
                format!(
                    "Detected Agent targets · {} · {}",
                    report.scope,
                    report.agents.len()
                )
            } else {
                format!("Agent targets · {} · {}", report.scope, report.agents.len())
            };
            let lines = report
                .agents
                .iter()
                .map(|agent| {
                    let marker = if agent.detected { " (detected)" } else { "" };
                    Line::item(format!("{} · {}{marker}", agent.id, agent.display_name))
                })
                .collect();
            let screen = Screen::with_header(header, lines)
                .with_empty_hint("No Agent targets detected in this environment.");
            let data = serde_json::to_value(&report)
                .map_err(|_| CommandError::service("Agent target output could not be encoded"))?;
            Ok(CommandOutput::Structured {
                command: "agents",
                screen,
                data,
                exit_code: 0,
            })
        }
        Command::Doctor { options } => host.doctor(&options).map(CommandOutput::Doctor),
        Command::Sync {
            manifest,
            check,
            adopt,
            global,
        } => host
            .sync(SyncRequest {
                manifest,
                check,
                adopt,
                scope: if global {
                    InstallScope::Global
                } else {
                    InstallScope::Project
                },
            })
            .map(CommandOutput::Sync),
        Command::Add {
            reference,
            global,
            agents,
            mode,
            direct,
            all,
            skills,
            allow,
            rename,
        } => {
            let reference = SkillRef::parse(&reference).map_err(CommandError::remote)?;
            let rename = rename
                .map(skilld_core::SkillName::parse)
                .transpose()
                .map_err(CommandError::domain)?;
            let options = InstallOptions::parse(global, &agents, mode.as_deref())?
                .with_allowed_behaviors(approved_behaviors(allow)?)
                .with_rename(rename);
            match reference {
                SkillRef::Skill(source) => {
                    if !skills.is_empty() {
                        return Err(CommandError::usage(
                            "INVALID_ARGUMENT",
                            "--skill requires a Repository, curator, or collection ref that names several Skills.",
                        ));
                    }
                    install_with_command(host, Some(source), options, direct, false, false, "add")
                }
                SkillRef::Many(reference)
                    if direct && !matches!(reference, MultiSkillRef::Repository { .. }) =>
                {
                    Err(CommandError::usage(
                        "DIRECT_SOURCE_REQUIRED",
                        "Direct installation needs a public GitHub Repository or one explicit Skill source. Curator and collection refs use hosted delivery.",
                    ))
                }
                SkillRef::Many(reference) => {
                    let listing = if direct {
                        let listing = host.list_direct_skills(&reference)?;
                        require_listed_skills(listing)?
                    } else {
                        list_skills(host, &reference)?
                    };
                    let total = listing.items.len();
                    let listing = if !skills.is_empty() {
                        SkillListing {
                            items: filter_listed_by_globs(&listing.items, &skills)?,
                            ..listing
                        }
                    } else if all {
                        listing
                    } else {
                        SkillListing {
                            items: host.choose_skills(&listing)?,
                            ..listing
                        }
                    };
                    if listing.items.is_empty() {
                        let screen = Screen::new(vec![Line::item(format!(
                            "You chose no Skills of the {total} {reference} names. skilld installed none."
                        ))]);
                        let data = serde_json::json!({
                            "scope": options.scope.as_str(),
                            "installed": [],
                            "failed": [],
                        });
                        return Ok(CommandOutput::Structured {
                            command: "add",
                            screen,
                            data,
                            exit_code: 0,
                        });
                    }
                    if options.rename.is_some() && listing.items.len() != 1 {
                        return Err(CommandError::usage(
                            "INVALID_ARGUMENT",
                            "--rename requires selecting exactly one Skill.",
                        ));
                    }
                    let mut lines = Vec::with_capacity(listing.items.len());
                    // One Skill a ref names can fail on its own, such as a
                    // Skill a check blocks. The rest still install, and the
                    // failures print at the end.
                    let mut failures = Vec::new();
                    // A rate limit answers for the whole service, so every
                    // later Skill would fail the same way and spend the same
                    // budget. skilld stops and says how many are left.
                    let mut stopped = None;
                    let mut installed_skills = Vec::new();
                    for (index, item) in listing.items.iter().enumerate() {
                        match install_listed(host, item, &options, direct, platform) {
                            Ok(installed) => {
                                for skill in &installed {
                                    lines.extend(render_installed(skill)?);
                                }
                                installed_skills.extend(installed);
                            }
                            Err(error) if error.code == "RATE_LIMITED" => {
                                stopped = Some((index, listing.items.len() - index, error));
                                break;
                            }
                            Err(error) => failures.push((item.name.clone(), error)),
                        }
                    }
                    lines.extend(install_cautions(&installed_skills));
                    let json_installed: Vec<JsonInstalledSkill<'_>> =
                        installed_skills.iter().map(Into::into).collect();
                    let mut json_failures: Vec<JsonAddFailure<'_>> = failures
                        .iter()
                        .map(|(skill, error)| JsonAddFailure {
                            skill,
                            code: error.code,
                            message: &error.message,
                        })
                        .collect();
                    if let Some((start_index, _, ref error)) = stopped {
                        for item in &listing.items[start_index..] {
                            json_failures.push(JsonAddFailure {
                                skill: &item.name,
                                code: error.code,
                                message: &error.message,
                            });
                        }
                    }
                    let data = serde_json::json!({
                        "scope": options.scope.as_str(),
                        "installed": json_installed,
                        "failed": json_failures,
                    });
                    if failures.is_empty() && stopped.is_none() {
                        return Ok(CommandOutput::Structured {
                            command: "add",
                            screen: Screen::new(lines),
                            data,
                            exit_code: 0,
                        });
                    }
                    let remaining = stopped.as_ref().map_or(0, |(_, remaining, _)| *remaining);
                    lines.push(Line::warn(format!(
                        "skilld installed {} of {} Skills from {reference}.",
                        listing.items.len() - failures.len() - remaining,
                        listing.items.len()
                    )));
                    for (name, error) in &failures {
                        lines.push(Line::error(screen_message(&format!(
                            "{name}: {}: {}",
                            error.code, error.message
                        ))));
                    }
                    if let Some((_, remaining, error)) = stopped {
                        lines.push(Line::error(screen_message(&format!(
                            "{}: {}",
                            error.code, error.message
                        ))));
                        lines.push(Line::hint(format!(
                            "skilld left {remaining} Skills for later. Run the same command again to take them."
                        )));
                    }
                    Ok(CommandOutput::Structured {
                        command: "add",
                        screen: Screen::new(lines),
                        data,
                        exit_code: 1,
                    })
                }
            }
        }
        Command::Install {
            source,
            global,
            agents,
            mode,
            direct,
            allow,
            rename,
            dry_run,
            frozen_lockfile,
        } => {
            let rename = rename
                .map(skilld_core::SkillName::parse)
                .transpose()
                .map_err(CommandError::domain)?;
            let options = InstallOptions::parse(global, &agents, mode.as_deref())?
                .with_allowed_behaviors(approved_behaviors(allow)?)
                .with_rename(rename);
            install_with_command(
                host,
                source,
                options,
                direct,
                dry_run,
                frozen_lockfile,
                "install",
            )
        }
        Command::Run {
            source,
            files,
            revision,
            direct,
            allow,
        } => {
            let allow = approved_behaviors(allow)?;
            let reference = SkillRef::parse(&source).map_err(CommandError::remote)?;
            let source = match reference {
                SkillRef::Skill(source) => source,
                SkillRef::Many(reference) => {
                    if direct {
                        return Err(CommandError::direct_multi_skill_ref(&reference));
                    }
                    if !files.is_empty() || revision.is_some() || !allow.is_empty() {
                        return Err(CommandError::input(format!(
                            "--file, --revision, and --allow need one Skill source. {reference} names several Skills. Run skilld run {reference} to list them."
                        )));
                    }
                    return list_skills(host, &reference)
                        .map(|listing| CommandOutput::Run(RunOutcome::Index(listing)));
                }
            };
            run::reject_duplicate_files(&files)?;
            let revision = revision.map(CommitSha::parse).transpose().map_err(|_| {
                CommandError::input("--revision must use 40 lowercase hexadecimal characters")
            })?;
            let source = match (direct, InstallSource::parse(&source)) {
                (true, InstallSource::Remote(source) | InstallSource::DirectRemote(source)) => {
                    InstallSource::DirectRemote(source)
                }
                (true, InstallSource::Local(_)) => {
                    return Err(CommandError::direct_local_run_source());
                }
                (true, InstallSource::BundledSkilld) => {
                    return Err(CommandError::direct_bundled_run_source());
                }
                (false, source) => source,
            };
            if !files.is_empty()
                && revision.is_none()
                && matches!(
                    source,
                    InstallSource::Remote(_) | InstallSource::DirectRemote(_)
                )
            {
                return Err(CommandError::remote_file_revision());
            }
            if revision.is_some()
                && !matches!(
                    source,
                    InstallSource::Remote(_) | InstallSource::DirectRemote(_)
                )
            {
                return Err(CommandError::input(
                    "--revision requires a remote Skill source",
                ));
            }
            let outcome = host.run_skill(source, &files, revision.as_ref())?;
            if let RunOutcome::Load(skill) = &outcome {
                gate_behaviors(host, skill, &allow, platform)?;
            }
            Ok(CommandOutput::Run(outcome))
        }
        Command::List {
            global,
            all,
            agents,
        } => {
            let filter_agents = parse_agent_targets(&agents).map_err(CommandError::domain)?;
            let selected_scope = if all { None } else { Some(scope(global)) };
            let report = host.list_detailed(selected_scope, &filter_agents)?;
            let screen = Screen::with_header(
                format!(
                    "Installed Skills · {} · {}",
                    report.scope,
                    report.skills.len()
                ),
                report
                    .skills
                    .iter()
                    .map(|skill| {
                        let label = match (all, skill.status) {
                            (true, "tracked") => format!("{} ({})", skill.name, skill.scope),
                            (true, status) => {
                                format!("{} ({}, {status})", skill.name, skill.scope)
                            }
                            (false, "tracked") => skill.name.clone(),
                            (false, status) => format!("{} ({status})", skill.name),
                        };
                        Line::item(label)
                    })
                    .collect(),
            )
            .with_empty_hint("No Skills installed here. Find Skills with skilld search <query>.");
            let data = serde_json::to_value(&report)
                .map_err(|_| CommandError::service("Skill list output could not be encoded"))?;
            Ok(CommandOutput::Structured {
                command: "list",
                screen,
                data,
                exit_code: 0,
            })
        }
        Command::View { skill, global } => match discover::registry_ref(&skill)? {
            None => render_view(host.view(&skill, scope(global))?)
                .map(|lines| CommandOutput::Screen(Screen::new(lines))),
            Some(_) if global => Err(CommandError::input(
                "--global applies to an installed Skill name. Remove --global to view a registry ref.",
            )),
            Some(reference) => view_registry(host.api()?, reference, platform),
        },
        Command::Browse {
            query,
            owner,
            tag,
            sort,
            limit,
            offset,
        } => {
            let text = query.join(" ").trim().to_owned();
            if text.len() > 200 {
                return Err(CommandError::usage(
                    "INVALID_REQUEST",
                    "skilld browse needs a query up to 200 bytes",
                ));
            }
            let query = BrowseQuery {
                text: (!text.is_empty()).then_some(text),
                owner,
                tag,
                sort: sort.as_deref().map(|sort| match sort {
                    "likes" => BrowseSort::Likes,
                    "updated" => BrowseSort::Updated,
                    _ => BrowseSort::Stars,
                }),
                page: ApiPage { limit, offset },
            };
            discover::browse(host.api()?, &query, platform).map(CommandOutput::Api)
        }
        Command::Trending { window, limit } => {
            let window = window.as_deref().map(|window| match window {
                "month" => TrendingWindow::Month,
                _ => TrendingWindow::Week,
            });
            discover::trending(host.api()?, window, limit, platform).map(CommandOutput::Api)
        }
        Command::Tracks {
            slug: None,
            limit: _,
            offset: _,
        } => discover::tracks(host.api()?).map(CommandOutput::Api),
        Command::Tracks {
            slug: Some(slug),
            limit,
            offset,
        } => discover::track(host.api()?, &slug, ApiPage { limit, offset }, platform)
            .map(CommandOutput::Api),
        Command::Index { repository } => {
            discover::index(host.api()?, &repository, platform).map(CommandOutput::Api)
        }
        Command::Curators { limit, offset } => {
            discover::curators(host.api()?, ApiPage { limit, offset }, platform)
                .map(CommandOutput::Api)
        }
        Command::Account { command } => {
            let api = host.api()?;
            match command {
                None => account::view(api),
                Some(AccountCommand::Set { key, value }) => account::set(api, &key, &value),
                Some(AccountCommand::Scan) => account::scan(api),
                Some(AccountCommand::Unpublish { repository }) => {
                    account::unpublish(api, &repository)
                }
            }
            .map(CommandOutput::Api)
        }
        Command::Like { skill } => account::like(host.api()?, &skill).map(CommandOutput::Api),
        Command::Unlike { skill } => account::unlike(host.api()?, &skill).map(CommandOutput::Api),
        Command::Likes {
            login,
            limit,
            offset,
        } => {
            // Your own likes stop at 50 a page, a curator's at 100.
            let maximum = if login.is_some() { 100 } else { 50 };
            if let Some(limit) = limit.filter(|limit| !(1..=maximum).contains(limit)) {
                return Err(CommandError {
                    next_step: Some(
                        "Fix the arguments, then run the same command again. skilld likes --help lists them.".to_owned(),
                    ),
                    ..CommandError::usage(
                        "INVALID_ARGUMENT",
                        format!("invalid value '{limit}' for '--limit <N>': give a number from 1 to {maximum}"),
                    )
                });
            }
            account::likes(
                host.api()?,
                login.as_deref(),
                ApiPage { limit, offset },
                platform,
            )
            .map(CommandOutput::Api)
        }
        Command::Watch { reference } => {
            account::watch(host.api()?, &reference).map(CommandOutput::Api)
        }
        Command::Unwatch { reference } => {
            account::unwatch(host.api()?, &reference).map(CommandOutput::Api)
        }
        Command::Watches { limit, offset } => {
            account::watches(host.api()?, ApiPage { limit, offset }, platform)
                .map(CommandOutput::Api)
        }
        Command::Changes { since } => {
            account::changes(host.api()?, since.as_deref(), platform).map(CommandOutput::Api)
        }
        Command::Stars {
            command: Some(StarsCommand::Import),
            ..
        } => account::import_stars(host.api()?).map(CommandOutput::Api),
        Command::Stars {
            command: None,
            limit,
            offset,
        } => {
            account::stars(host.api()?, ApiPage { limit, offset }, platform).map(CommandOutput::Api)
        }
        Command::Collection { command } => {
            let api = host.api()?;
            match command {
                CollectionCommand::Create {
                    slug,
                    title,
                    description,
                } => {
                    account::create_collection(api, &slug, &title, description.as_deref(), platform)
                }
                CollectionCommand::Add {
                    collection,
                    skill,
                    reason,
                } => account::add_to_collection(
                    api,
                    &collection,
                    &skill,
                    reason.as_deref(),
                    platform,
                ),
                CollectionCommand::Remove { collection, skill } => {
                    account::remove_from_collection(api, &collection, &skill)
                }
            }
            .map(CommandOutput::Api)
        }
        Command::Tokens {
            command: None,
            limit,
            offset,
        } => account::tokens(host.api()?, ApiPage { limit, offset }).map(CommandOutput::Api),
        Command::Tokens {
            command: Some(TokensCommand::Create { label, ttl_days }),
            ..
        } => account::create_token(host.api()?, &label, ttl_days).map(CommandOutput::Api),
        Command::Tokens {
            command: Some(TokensCommand::Revoke { id }),
            ..
        } => account::revoke_token(host.api()?, id).map(CommandOutput::Api),
        Command::Remove { skill, global } => {
            let active_scope = scope(global);
            host.remove(&skill, active_scope)?;
            let data = serde_json::json!({
                "scope": active_scope.as_str(),
                "removed": [skill.clone()],
            });
            Ok(CommandOutput::Structured {
                command: "remove",
                screen: Screen::new(vec![Line::success(format!("Removed Skill {skill}."))]),
                data,
                exit_code: 0,
            })
        }
        Command::Auth {
            command: AuthCommand::Status,
        } => {
            if !host.auth_status()? {
                return Ok(CommandOutput::Screen(Screen::new(vec![Line::plain(
                    "Not authenticated.",
                )])));
            }
            // A host without the API keeps the local answer.
            let Ok(api) = host.api() else {
                return Ok(CommandOutput::Screen(Screen::new(vec![Line::success(
                    "Authenticated.",
                )])));
            };
            let lines = match account::signed_in_login(api) {
                Ok(login) => vec![Line::success(format!(
                    "Authenticated as @{}.",
                    screen_message(&login)
                ))],
                Err(error) if error.code == "AUTH_REQUIRED" => vec![
                    Line::warn("skilld.dev rejected the stored sign-in."),
                    Line::hint("Run skilld auth login to sign in again."),
                ],
                Err(error) => vec![
                    Line::success("Authenticated."),
                    Line::hint(format!(
                        "skilld.dev did not name the account: {}",
                        screen_message(&error.message)
                    )),
                ],
            };
            Ok(CommandOutput::Screen(Screen::new(lines)))
        }
        Command::Auth {
            command: AuthCommand::Login { no_browser },
        } => {
            if no_browser {
                host.auth_login_without_browser()?;
            } else {
                host.auth_login()?;
            }
            Ok(CommandOutput::Screen(Screen::new(vec![Line::plain(
                "Authentication started.",
            )])))
        }
        Command::Auth {
            command: AuthCommand::Logout,
        } => {
            host.auth_logout()?;
            Ok(CommandOutput::Screen(Screen::new(vec![Line::success(
                "Logged out.",
            )])))
        }
        Command::Config {
            command: ConfigCommand::Get { key },
        } => Ok(CommandOutput::Screen(Screen::new(vec![Line::plain(
            host.config_get(&key)?,
        )]))),
        Command::Config {
            command: ConfigCommand::Set { key, value },
        } => {
            host.config_set(&key, &value)?;
            Ok(CommandOutput::Screen(Screen::new(vec![Line::success(
                format!("Set {key}."),
            )])))
        }
        Command::Config {
            command: ConfigCommand::List,
        } => host
            .config_list()
            .map(|lines| CommandOutput::Screen(Screen::new(lines))),
        Command::Search { query, limit } => {
            let query = query.join(" ").trim().to_owned();
            if query.is_empty() || query.len() > 200 {
                return Err(CommandError::usage(
                    "INVALID_SEARCH",
                    "Skill search needs a query up to 200 bytes",
                ));
            }
            let response = host.search(&query, limit.unwrap_or(DEFAULT_SEARCH_LIMIT))?;
            let items = response
                .items
                .into_iter()
                .map(|result| {
                    let selector = result.selector().map_err(CommandError::remote)?;
                    Ok(SearchItem {
                        page_url: result.page_url.clone().or_else(|| {
                            search_result_page_url(
                                &result.source.owner,
                                &result.source.repository,
                                &result.name,
                            )
                        }),
                        name: result.name,
                        selector: selector.to_string(),
                        description: result.description,
                        owner: result.source.owner,
                        repository: result.source.repository,
                        stargazer_count: result.stargazer_count,
                    })
                })
                .collect::<Result<Vec<_>, CommandError>>()?;
            Ok(CommandOutput::Search(SearchOutcome {
                query,
                items,
                total: response.total,
            }))
        }
        Command::Update {
            skill,
            source,
            check,
            interactive,
            global,
            allow,
        } => {
            let allow = approved_behaviors(allow)?;
            if interactive {
                Err(CommandError::unsupported_host(
                    "Interactive Skill update needs a native terminal host",
                ))
            } else if check {
                host.update_check_filtered(skill.as_deref(), source.as_deref())
                    .map(CommandOutput::UpdateCheck)
            } else {
                host.update_filtered(skill.as_deref(), source.as_deref(), scope(global), &allow)
                    .map(|lines| CommandOutput::Screen(Screen::new(lines)))
            }
        }
        Command::Verify { skill } => {
            let report = host.verify_detailed(skill.as_deref())?;
            let data = serde_json::to_value(&report)
                .map_err(|_| CommandError::service("Skill verify output could not be encoded"))?;
            Ok(CommandOutput::Structured {
                command: "verify",
                screen: Screen::new(report.lines),
                data,
                exit_code: 0,
            })
        }
        Command::Outdated { all } => host
            .outdated(all, platform)
            .map(|lines| CommandOutput::Screen(Screen::new(lines))),
    }
}

/// The install flags `skilld install` and `skilld add` share, parsed once.
#[derive(Clone, Debug, Eq, PartialEq)]
struct InstallOptions {
    scope: InstallScope,
    targets: Vec<AgentTargetId>,
    mode: Option<InstallMode>,
    allowed_behaviors: Vec<String>,
    rename: Option<skilld_core::SkillName>,
}

impl InstallOptions {
    fn parse(global: bool, agents: &[String], mode: Option<&str>) -> Result<Self, CommandError> {
        let targets = parse_agent_targets(agents).map_err(CommandError::domain)?;
        let mode = mode
            .map(InstallMode::parse)
            .transpose()
            .map_err(CommandError::domain)?;
        Ok(Self {
            scope: scope(global),
            targets,
            mode,
            allowed_behaviors: Vec::new(),
            rename: None,
        })
    }

    fn with_allowed_behaviors(mut self, allowed_behaviors: Vec<String>) -> Self {
        self.allowed_behaviors = allowed_behaviors;
        self
    }

    fn with_rename(mut self, rename: Option<skilld_core::SkillName>) -> Self {
        self.rename = rename;
        self
    }
}

/// Install one Skill source, or restore the lockfile when SOURCE is absent.
fn install_with_command<H: Host>(
    host: &H,
    source: Option<String>,
    options: InstallOptions,
    direct: bool,
    dry_run: bool,
    frozen_lockfile: bool,
    command: &'static str,
) -> Result<CommandOutput, CommandError> {
    let scope = options.scope;
    if source.is_none() && options.rename.is_some() {
        return Err(CommandError::input(
            "--rename needs a Skill source. A restore keeps the names the lockfile records.",
        ));
    }
    if source.is_none() && !options.allowed_behaviors.is_empty() {
        return Err(CommandError::input(
            "--allow needs a Skill source. A restore installs the commits the lockfile names.",
        ));
    }
    if source.is_some() && (dry_run || frozen_lockfile) {
        return Err(CommandError::input(
            "--dry-run and --frozen-lockfile apply to lockfile restore. Omit SOURCE to restore .skills/skilld-lock.yaml.",
        ));
    }
    if source.is_none() && (dry_run || frozen_lockfile) {
        let plan = host.restore_check(scope, dry_run, frozen_lockfile)?;
        let header = if frozen_lockfile {
            format!(
                "Verified lockfile · {} · {}",
                plan.scope,
                plan.entries.len()
            )
        } else {
            format!("Restore plan · {} · {}", plan.scope, plan.entries.len())
        };
        let lines = plan
            .entries
            .iter()
            .map(|entry| Line::item(format!("{} ({})", entry.name, entry.status)))
            .collect();
        let data = serde_json::to_value(&plan)
            .map_err(|_| CommandError::service("Restore plan output could not be encoded"))?;
        return Ok(CommandOutput::Structured {
            command,
            screen: Screen::with_header(header, lines),
            data,
            exit_code: 0,
        });
    }
    let operation = match source {
        Some(source) => match (direct, InstallSource::parse(&source)) {
            (true, InstallSource::Remote(source)) => {
                InstallOperation::Install(InstallSource::DirectRemote(source))
            }
            (true, InstallSource::DirectRemote(source)) => {
                InstallOperation::Install(InstallSource::DirectRemote(source))
            }
            (true, InstallSource::Local(_)) => {
                return Err(CommandError::direct_local_install_source());
            }
            (true, InstallSource::BundledSkilld) => {
                return Err(CommandError::direct_bundled_install_source());
            }
            (false, source) => InstallOperation::Install(source),
        },
        None if direct => InstallOperation::DirectRestore,
        None => InstallOperation::Restore,
    };
    if operation == InstallOperation::Install(InstallSource::BundledSkilld)
        && scope != InstallScope::Global
    {
        return Err(CommandError::input(
            "install the skilld-maintained Skill with --global",
        ));
    }
    let installed = host.install_request(InstallRequest {
        operation,
        scope,
        targets: options.targets,
        mode: options.mode,
        allowed_behaviors: options.allowed_behaviors,
        rename: options.rename,
    })?;
    let mut lines = Vec::new();
    for skill in &installed {
        lines.extend(render_installed(skill)?);
    }
    lines.extend(install_cautions(&installed));
    let json_installed: Vec<JsonInstalledSkill<'_>> = installed.iter().map(Into::into).collect();
    let data = serde_json::json!({
        "scope": scope.as_str(),
        "dryRun": false,
        "installed": json_installed,
    });
    Ok(CommandOutput::Structured {
        command,
        screen: Screen::new(lines),
        data,
        exit_code: 0,
    })
}

fn filter_listed_by_globs(
    items: &[ListedSkill],
    patterns: &[String],
) -> Result<Vec<ListedSkill>, CommandError> {
    let mut matchers = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        let matcher = globset::GlobBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map_err(|error| {
                CommandError::usage(
                    "INVALID_ARGUMENT",
                    format!("invalid --skill pattern `{pattern}`: {error}"),
                )
            })?
            .compile_matcher();
        matchers.push((pattern.as_str(), matcher));
    }
    for (pattern, matcher) in &matchers {
        if !items.iter().any(|item| matcher.is_match(&item.name)) {
            return Err(CommandError::operation(
                "SKILL_NOT_FOUND",
                format!("no listed Skill matches --skill pattern `{pattern}`"),
            ));
        }
    }
    Ok(items
        .iter()
        .filter(|item| {
            matchers
                .iter()
                .any(|(_, matcher)| matcher.is_match(&item.name))
        })
        .cloned()
        .collect())
}

/// Install through the chosen source path. Delivery errors never change it.
fn install_listed<H: Host>(
    host: &H,
    item: &ListedSkill,
    options: &InstallOptions,
    direct: bool,
    platform: CommandPlatform,
) -> Result<Vec<InstalledSkill>, CommandError> {
    let request = |source| InstallRequest {
        operation: InstallOperation::Install(source),
        scope: options.scope,
        targets: options.targets.clone(),
        mode: options.mode,
        allowed_behaviors: options.allowed_behaviors.clone(),
        rename: options.rename.clone(),
    };
    if direct {
        let source = item.direct_selector().ok_or_else(|| {
            CommandError::operation(
                "DIRECT_SOURCE_REQUIRED",
                "Direct installation needs the Skill's GitHub directory path.",
            )
        })?;
        return host.install_request(request(InstallSource::DirectRemote(source)));
    }
    host.install_request(request(InstallSource::Remote(item.selector())))
        .map_err(|mut error| {
            if delivery_failed(&error) {
                let Some(source) = item.direct_selector() else { return error; };
                let mut argv = vec![
                    "skilld".to_owned(), "install".to_owned(), source, "--direct".to_owned(),
                ];
                if options.scope == InstallScope::Global {
                    argv.push("--global".to_owned());
                }
                for target in &options.targets {
                    argv.extend(["--agent".to_owned(), target.as_str().to_owned()]);
                }
                if let Some(mode) = options.mode {
                    argv.extend(["--mode".to_owned(), mode.as_str().to_owned()]);
                }
                for behavior in &options.allowed_behaviors {
                    argv.extend(["--allow".to_owned(), behavior.clone()]);
                }
                error.message = format!(
                    "{}. Direct installation skips the Artifact attestation and records unverified. If you choose it, run: {}",
                    error.message.trim_end_matches('.'),
                    shell_command(&argv, platform),
                );
            }
            error
        })
}

/// Whether skilld.dev failed to deliver an Artifact for a Skill it lists.
///
/// These are delivery failures, not refusals. A refusal, such as an
/// authentication or policy error, stands.
fn delivery_failed(error: &CommandError) -> bool {
    matches!(
        error.code,
        "INVALID_SOURCE"
            | "SOURCE_NOT_FOUND"
            | "SOURCE_UNAVAILABLE"
            | "SERVICE_UNAVAILABLE"
            | "CHECK_UNAVAILABLE"
            | "SIGNER_UNAVAILABLE"
            | "RESOLUTION_FAILED"
    )
}

/// Parse the --allow ids. Only a behavior that needs approval is valid, so a
/// typo never reads as approval.
fn approved_behaviors(ids: Vec<String>) -> Result<Vec<String>, CommandError> {
    for id in &ids {
        if skilld_core::behavior_rule(id)
            .is_none_or(|rule| rule.tier != skilld_core::BehaviorTier::Ask)
        {
            let known = skilld_core::behavior_rules()
                .iter()
                .filter(|rule| rule.tier == skilld_core::BehaviorTier::Ask)
                .map(|rule| rule.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(CommandError::usage(
                "INVALID_ARGUMENT",
                format!(
                    "--allow names no behavior that needs approval: {id}. Use one of: {known}."
                ),
            ));
        }
    }
    Ok(ids)
}

/// Stop a remote run until the user approves every behavior it holds.
fn gate_behaviors<H: Host>(
    host: &H,
    skill: &TransientSkill,
    allowed: &[String],
    platform: CommandPlatform,
) -> Result<(), CommandError> {
    if !matches!(skill.origin, SkillOrigin::Remote { .. }) {
        // A local or bundled Skill already sits on the user's disk.
        return Ok(());
    }
    let held = run::held_behaviors(&skill.behaviors, allowed, &[]);
    if held.is_empty() {
        return Ok(());
    }
    match host.confirm_behaviors(&skill.name, &held)? {
        BehaviorDecision::Approved => Ok(()),
        BehaviorDecision::Declined => Err(CommandError::operation(
            "BEHAVIOR_DECLINED",
            "You declined the Skill behaviors. skilld loaded nothing.",
        )),
        BehaviorDecision::Unavailable => {
            let ids = allowed
                .iter()
                .map(String::as_str)
                .chain(held.iter().map(|behavior| behavior.id))
                .collect::<Vec<_>>();
            let command = output::shell_command(&output::allow_argv(&skill.origin, &ids), platform);
            let (behaviors, caveat) = describe_held(&held, &skill.behavior_readings);
            Err(CommandError::operation(
                "BEHAVIOR_CONFIRMATION_REQUIRED",
                format!(
                    "The Skill {} needs the user's approval before it loads. skilld loaded nothing. Behaviors: {behaviors}. {caveat} Show these behaviors to the user. If the user approves, run: {command}",
                    skill.name,
                ),
            ))
        }
    }
}

/// List the Skills a multi-skill ref names. An empty listing is a failure:
/// the caller asked for Skills and got none to act on.
/// What a held install or update would have written.
#[derive(Clone, Copy)]
enum BehaviorChange {
    Install,
    Update,
}

/// Stop an install or update until the user approves every ask behavior it adds.
///
/// The refusal names the --allow ids, since the caller already holds its own command.
fn gate_new_behaviors(
    confirm: impl FnOnce(&[&skilld_core::Behavior]) -> Result<BehaviorDecision, CommandError>,
    skill: &str,
    change: BehaviorChange,
    behaviors: &[skilld_core::Behavior],
    approved_before: &[skilld_core::Behavior],
    allowed: &[String],
    readings: &[run::BehaviorReading],
) -> Result<(), CommandError> {
    let held = run::held_behaviors(behaviors, allowed, approved_before);
    if held.is_empty() {
        return Ok(());
    }
    match confirm(&held)? {
        BehaviorDecision::Approved => Ok(()),
        BehaviorDecision::Declined => Err(CommandError::operation(
            "BEHAVIOR_DECLINED",
            "You declined the Skill behaviors. skilld changed nothing.",
        )),
        BehaviorDecision::Unavailable => {
            let ids = allowed
                .iter()
                .map(String::as_str)
                .chain(held.iter().map(|behavior| behavior.id))
                .collect::<Vec<_>>()
                .join(",");
            let (behaviors, caveat) = describe_held(&held, readings);
            let opening = match change {
                BehaviorChange::Install => {
                    format!("The Skill {skill} needs the user's approval before it installs.")
                }
                BehaviorChange::Update => format!(
                    "The update of Skill {skill} adds behaviors that need the user's approval."
                ),
            };
            Err(CommandError::operation(
                "BEHAVIOR_CONFIRMATION_REQUIRED",
                format!(
                    "{opening} skilld changed nothing. Behaviors: {behaviors}. {caveat} Show these behaviors to the user. If the user approves, run the same command again with --allow {ids}",
                ),
            ))
        }
    }
}

/// The held behaviors as one line each, with any model readings, and the
/// caveat that ends the list.
fn describe_held(
    held: &[&skilld_core::Behavior],
    readings: &[run::BehaviorReading],
) -> (String, String) {
    let behaviors = held
        .iter()
        .map(|behavior| run::describe_read_behavior(behavior, readings))
        .collect::<Vec<_>>()
        .join("; ");
    let caveat = if run::any_reading(held, readings) {
        format!("{} {}", run::BEHAVIOR_CAVEAT, run::BEHAVIOR_READING_CAVEAT)
    } else {
        run::BEHAVIOR_CAVEAT.to_owned()
    };
    (behaviors, caveat)
}

/// Stop an update whose new version adds an ask behavior the installed copy lacks.
fn gate_update_behaviors<H: Host>(
    host: &H,
    name: &str,
    installed: &Path,
    files: &[skilld_core::PreparedFile],
    allowed: &[String],
    readings: &[run::BehaviorReading],
) -> Result<(), CommandError> {
    let (_, installed_files) = run::read_local(installed)?;
    gate_new_behaviors(
        |held| host.confirm_behaviors(name, held),
        name,
        BehaviorChange::Update,
        &skilld_core::detect_behaviors(files),
        &skilld_core::detect_behaviors(&installed_files),
        allowed,
        readings,
    )
}

fn list_skills<H: Host>(host: &H, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
    require_listed_skills(host.list_skills(reference)?)
}

fn require_listed_skills(listing: SkillListing) -> Result<SkillListing, CommandError> {
    if listing.items.is_empty() {
        return Err(CommandError::operation(
            "SOURCE_NOT_FOUND",
            format!("No Skills were found for {}.", listing.reference),
        ));
    }
    Ok(listing)
}

/// Say who published the Skill, where its bytes came from, and what the
/// status means. Every status gets its meaning; a remote source gets the
/// exact SKILL.md on GitHub.
fn render_installed(skill: &InstalledSkill) -> Result<Vec<Line>, CommandError> {
    let provenance = RemoteProvenance::from_locked(&skill.source)?;
    let mut lines = vec![Line::success(format!("Installed Skill {}.", skill.name))];
    if let Some(original) = &skill.renamed_from {
        lines.push(Line::field("Renamed from", original.clone()));
    }
    for path in &skill.target_paths {
        lines.push(Line::field("Files", path.display().to_string()));
    }
    if let Some(provenance) = &provenance {
        lines.push(Line::linked_field(
            "Source",
            provenance.source_url.clone(),
            provenance.source_url.clone(),
        ));
    } else {
        lines.push(source_line(&skill.source, None));
    }
    lines.push(Line::field("Source status", skill.source_status));
    if let Some(provenance) = &provenance {
        lines.push(Line::field("Commit", &provenance.commit_sha));
    }
    if let Some(page) = &skill.page_url {
        lines.push(Line::linked_field("Skill page", page.clone(), page.clone()));
    }
    if let Some(warning) = &skill.name_warning {
        lines.push(Line::warn(warning.clone()));
    }
    for reference in &skill.external_references {
        lines.push(Line::hint(format!(
            "SKILL.md references {} outside this Skill.",
            skilld_ui::text::sanitize(reference.reference())
        )));
    }
    if !skill.external_references.is_empty() {
        lines.push(Line::hint("skilld did not read or install them."));
        lines.push(Line::hint(
            "Resolve them from the original Skill source within the approved task and permissions.",
        ));
        lines.push(Line::hint(
            "Install extra Skills only when the user asks to keep them.",
        ));
    }
    Ok(lines)
}

fn install_cautions(installed: &[InstalledSkill]) -> Vec<Line> {
    let statuses = installed
        .iter()
        .map(|skill| skill.source_status)
        .collect::<BTreeSet<_>>();
    let mut lines = Vec::new();
    if statuses.contains("verified") {
        lines.push(Line::hint("skilld checked the source and file contents."));
    }
    if statuses.contains("unverified") {
        lines.push(Line::hint(
            "Unverified Skills came directly from GitHub without an Artifact attestation.",
        ));
    }
    if !installed.is_empty() {
        lines.push(Line::hint("Read the instructions before using each Skill."));
    }
    lines
}

/// The `Source` row. A remote source links to its exact SKILL.md when the
/// terminal supports hyperlinks.
fn source_line(source: &LockedSource, provenance: Option<&RemoteProvenance>) -> Line {
    match (source, provenance) {
        (LockedSource::Local { path }, _) => Line::field("Source", format!("local {path}")),
        (LockedSource::BundledSkilld, _) => Line::field("Source", "skilld-maintained Skill"),
        (LockedSource::Remote { source, .. }, Some(provenance)) => {
            Line::linked_field("Source", source, provenance.source_url.clone())
        }
        (LockedSource::Remote { source, .. }, None) => Line::field("Source", source),
    }
}

/// `skilld view` of a registry ref.
fn view_registry(
    api: &dyn SkilldApi,
    reference: discover::RegistryRef,
    platform: CommandPlatform,
) -> Result<CommandOutput, CommandError> {
    match reference {
        discover::RegistryRef::Skill {
            owner,
            repository,
            name,
        } => discover::view_skill(api, &owner, &repository, &name, platform),
        discover::RegistryRef::Repository { owner, repository } => {
            discover::view_repository(api, &owner, &repository, platform)
        }
        discover::RegistryRef::Curator { login } => discover::view_curator(api, &login, platform),
        discover::RegistryRef::Collection { login, slug } => {
            discover::view_collection(api, &login, &slug, platform)
        }
    }
    .map(CommandOutput::Api)
}

fn render_view(view: SkillView) -> Result<Vec<Line>, CommandError> {
    let provenance = RemoteProvenance::from_locked(&view.skill.source)?;
    let source = source_line(&view.skill.source, provenance.as_ref());
    let targets = if view.skill.targets.is_empty() {
        "none".to_owned()
    } else {
        view.skill
            .targets
            .iter()
            .map(|target| format!("{} ({})", target.agent, target.mode.as_str()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![
        Line::field("Name", view.name),
        Line::field("Path", view.canonical_path.display().to_string()),
    ];
    if let Some(original) = view.skill.source_name {
        lines.push(Line::field("Renamed from", original));
    }
    lines.extend([
        source,
        Line::field("Source status", view.skill.source_status.as_str()),
        Line::field("Agent targets", targets),
    ]);
    Ok(lines)
}

fn scope(global: bool) -> InstallScope {
    if global {
        InstallScope::Global
    } else {
        InstallScope::Project
    }
}

#[derive(Clone, Debug, Default)]
pub struct DetectionEnvironment {
    variables: BTreeSet<String>,
}

impl DetectionEnvironment {
    pub fn new(variables: impl IntoIterator<Item = String>) -> Self {
        Self {
            variables: variables.into_iter().collect(),
        }
    }

    fn has(&self, name: &str) -> bool {
        self.variables.contains(name)
    }
}

#[derive(Clone, Debug)]
pub struct TargetRoots {
    pub home: PathBuf,
    pub config_home: PathBuf,
    pub claude_home: PathBuf,
    pub openclaw_home: PathBuf,
    pub hermes_home: PathBuf,
    pub kiro_home: PathBuf,
}

impl TargetRoots {
    pub fn new(
        home: PathBuf,
        config_home: PathBuf,
        claude_home: PathBuf,
        openclaw_home: PathBuf,
        hermes_home: PathBuf,
        kiro_home: PathBuf,
    ) -> Self {
        Self {
            home,
            config_home,
            claude_home,
            openclaw_home,
            hermes_home,
            kiro_home,
        }
    }
}

pub trait BundledSkillProvider: Send + Sync {
    fn skilld_run_files(&self) -> Result<Vec<skilld_core::PreparedFile>, CommandError>;
    fn skilld_source(&self) -> Result<PathBuf, CommandError>;
}

/// Choose which Skills of one multi-skill ref `skilld add` installs.
///
/// A terminal asks the person. Other contexts require explicit --all.
pub trait SkillChooser: Send + Sync {
    fn choose(&self, listing: &SkillListing) -> Result<Vec<ListedSkill>, CommandError>;
}

/// Ask a person whether a remote Skill may load with the behaviors it holds.
///
/// Only a terminal can ask. Every other context stops the run instead.
pub trait BehaviorConfirmer: Send + Sync {
    fn confirm(
        &self,
        skill: &str,
        behaviors: &[&skilld_core::Behavior],
    ) -> Result<BehaviorDecision, CommandError>;
}

/// Without a picker, one Skill installs directly; several require --all.
pub struct RequireSkillSelection;

impl SkillChooser for RequireSkillSelection {
    fn choose(&self, listing: &SkillListing) -> Result<Vec<ListedSkill>, CommandError> {
        if listing.items.len() < 2 {
            return Ok(listing.items.clone());
        }
        let names = listing
            .items
            .iter()
            .map(|item| item.selector())
            .collect::<Vec<_>>()
            .join(", ");
        Err(CommandError::operation(
            "SKILL_SELECTION_REQUIRED",
            format!(
                "Choose which Skills to install. Available Skills: {names}. To install every listed Skill, run the same command with --all. To install one Skill, use skilld install with its source."
            ),
        ))
    }
}

pub trait AccountProvider: Send + Sync {
    /// Whether the person can act right now. `skilld auth status` prints this.
    fn status(&self) -> Result<bool, CommandError>;

    /// Whether the person has an account at all, even one whose token
    /// expired. The weekly notice asks this, because an account already
    /// receives the weekly.
    fn has_account(&self) -> Result<bool, CommandError>;

    fn login(&self) -> Result<(), CommandError>;
    fn login_without_browser(&self) -> Result<(), CommandError> {
        Err(CommandError::unsupported_host(
            "manual authorization is unavailable on this host",
        ))
    }
    fn logout(&self) -> Result<(), CommandError>;
}

#[derive(Clone, Debug)]
struct DirectoryBundledSkillProvider {
    path: PathBuf,
}

impl BundledSkillProvider for DirectoryBundledSkillProvider {
    fn skilld_run_files(&self) -> Result<Vec<skilld_core::PreparedFile>, CommandError> {
        run::read_local(&self.path).map(|(_, files)| files)
    }

    fn skilld_source(&self) -> Result<PathBuf, CommandError> {
        Ok(self.path.clone())
    }
}

pub struct LocalHost {
    project_root: PathBuf,
    global_root: PathBuf,
    target_roots: TargetRoots,
    detection: DetectionEnvironment,
    bundled_skill: Option<Arc<dyn BundledSkillProvider>>,
    remote: Option<Arc<dyn RemoteProvider>>,
    api: Option<Arc<dyn SkilldApi>>,
    account: Option<Arc<dyn AccountProvider>>,
    outdated_progress: Arc<dyn outdated::OutdatedProgress>,
    skill_chooser: Arc<dyn SkillChooser>,
    behavior_confirmer: Option<Arc<dyn BehaviorConfirmer>>,
}

impl LocalHost {
    pub fn new(project_root: PathBuf, global_root: PathBuf) -> Self {
        let home = global_root
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| global_root.clone());
        Self {
            project_root,
            global_root,
            target_roots: TargetRoots::new(
                home.clone(),
                home.join(".config"),
                home.join(".claude"),
                home.join(".openclaw"),
                home.join(".hermes"),
                home.join(".kiro"),
            ),
            detection: DetectionEnvironment::default(),
            bundled_skill: None,
            remote: None,
            api: None,
            account: None,
            outdated_progress: Arc::new(outdated::NoOutdatedProgress),
            skill_chooser: Arc::new(RequireSkillSelection),
            behavior_confirmer: None,
        }
    }

    /// Ask this confirmer before a remote run loads an unapproved behavior.
    #[must_use]
    pub fn with_behavior_confirmer(mut self, confirmer: Arc<dyn BehaviorConfirmer>) -> Self {
        self.behavior_confirmer = Some(confirmer);
        self
    }

    /// Ask this chooser which listed Skills `skilld add` installs.
    #[must_use]
    pub fn with_skill_chooser(mut self, chooser: Arc<dyn SkillChooser>) -> Self {
        self.skill_chooser = chooser;
        self
    }

    pub fn with_target_roots(mut self, roots: TargetRoots) -> Self {
        self.target_roots = roots;
        self
    }

    pub fn with_detection_environment(mut self, environment: DetectionEnvironment) -> Self {
        self.detection = environment;
        self
    }

    pub fn with_bundled_provider(mut self, provider: Arc<dyn BundledSkillProvider>) -> Self {
        self.bundled_skill = Some(provider);
        self
    }

    pub fn with_bundled_skill(self, path: PathBuf) -> Self {
        self.with_bundled_provider(Arc::new(DirectoryBundledSkillProvider { path }))
    }

    pub fn with_remote_provider(mut self, provider: Arc<dyn RemoteProvider>) -> Self {
        self.remote = Some(provider);
        self
    }

    /// Answer discovery and account commands from this skilld.dev API client.
    pub fn with_api(mut self, api: Arc<dyn SkilldApi>) -> Self {
        self.api = Some(api);
        self
    }

    pub fn with_account_provider(mut self, provider: Arc<dyn AccountProvider>) -> Self {
        self.account = Some(provider);
        self
    }

    pub fn with_outdated_progress(mut self, progress: Arc<dyn outdated::OutdatedProgress>) -> Self {
        self.outdated_progress = progress;
        self
    }

    fn store(&self, scope: InstallScope) -> LocalStore {
        match scope {
            InstallScope::Project => LocalStore::new(self.project_root.join(".skills")),
            InstallScope::Global => LocalStore::new(self.global_root.join("skills")),
        }
    }

    fn config_store(&self) -> ConfigStore {
        ConfigStore::new(&self.global_root)
    }

    fn known_targets(&self, scope: InstallScope) -> Result<Vec<ResolvedTarget>, CommandError> {
        AGENT_TARGETS
            .iter()
            .filter_map(|target| {
                let root = match scope {
                    InstallScope::Project => self.project_root.join(target.project_skills_dir),
                    InstallScope::Global => {
                        let global_dir = target.global_skills_dir?;
                        global_target_root(global_dir, &self.target_roots)
                    }
                };
                Some(absolute(&root).and_then(|root| {
                    ResolvedTarget::new(target.id, root).map_err(CommandError::store)
                }))
            })
            .collect()
    }

    fn detected_targets(&self, scope: InstallScope) -> Vec<AgentTargetId> {
        AGENT_TARGETS
            .iter()
            .filter(|target| target.is_detected())
            .filter(|target| match scope {
                InstallScope::Project => {
                    (target.auto_detects_project_dir()
                        && self.project_root.join(target.project_skills_dir).exists())
                        || detects_environment(target.id, &self.detection)
                        || detects_project(target.id, &self.project_root)
                }
                InstallScope::Global => {
                    let Some(global_dir) = target.global_skills_dir else {
                        return false;
                    };
                    global_target_root(global_dir, &self.target_roots).exists()
                        || detects_environment(target.id, &self.detection)
                        || detects_installed(target.id, &self.target_roots)
                }
            })
            .map(|target| target.id)
            .collect()
    }

    fn select_installs(
        &self,
        request: &InstallRequest,
    ) -> Result<(Vec<TargetInstall>, Vec<ResolvedTarget>), CommandError> {
        let config = self.config_store().read()?;
        let detected = self.detected_targets(request.scope);
        let selected = select_target_ids(&request.targets, &detected, &config.agent_targets)
            .map_err(CommandError::domain)?
            .into_targets();
        let blanket_all = request.targets.len() == AGENT_TARGETS.len();
        let mode = request.mode.unwrap_or(config.install_mode);
        let known = self.known_targets(request.scope)?;
        let mut installs = Vec::with_capacity(selected.len());
        for agent in &selected {
            if let Some(target) = known.iter().find(|target| target.agent == *agent) {
                installs.push(TargetInstall {
                    target: target.clone(),
                    mode,
                });
            } else if request.scope == InstallScope::Global {
                if blanket_all {
                    continue;
                }
                return Err(CommandError::domain(DomainError::GlobalInstallUnsupported(
                    agent.to_string(),
                )));
            } else {
                return Err(CommandError::domain(DomainError::InvalidTarget(
                    agent.to_string(),
                )));
            }
        }
        if installs.is_empty() {
            return Err(CommandError::domain(DomainError::TargetRequired));
        }
        Ok((installs, known))
    }

    fn resolve_source(
        &self,
        source: InstallSource,
    ) -> Result<(PathBuf, LockedSource), CommandError> {
        match source {
            InstallSource::Local(path) => {
                let path = if path.is_absolute() {
                    path
                } else {
                    self.project_root.join(path)
                };
                let recorded = path
                    .to_str()
                    .ok_or_else(|| CommandError::input("local Skill paths must use UTF-8"))?;
                Ok((
                    path.clone(),
                    LockedSource::Local {
                        path: recorded.to_owned(),
                    },
                ))
            }
            InstallSource::BundledSkilld => {
                let provider = self.bundled_skill.as_ref().ok_or_else(|| {
                    CommandError::service(
                        "the bundled search and install Skill is unavailable in this build",
                    )
                })?;
                Ok((provider.skilld_source()?, LockedSource::BundledSkilld))
            }
            InstallSource::Remote(source) => Err(CommandError::not_implemented(format!(
                "Artifact delivery is not implemented yet: {source}"
            ))),
            InstallSource::DirectRemote(source) => Err(CommandError::not_implemented(format!(
                "direct Repository access is not implemented yet: {source}"
            ))),
        }
    }

    fn remote_provider(&self) -> Result<&dyn RemoteProvider, CommandError> {
        self.remote.as_deref().ok_or_else(|| {
            CommandError::service("remote Artifact delivery is unavailable in this build")
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn install_remote(
        &self,
        source: &str,
        direct: bool,
        scope: InstallScope,
        targets: &[TargetInstall],
        known: &[ResolvedTarget],
        allowed: &[String],
        rename: Option<&skilld_core::SkillName>,
    ) -> Result<InstalledSkill, CommandError> {
        let selector = skilld_core::RemoteSelector::parse(source).map_err(CommandError::remote)?;
        let prepared = self
            .remote_provider()?
            .prepare(&selector, direct)
            .map_err(CommandError::remote)?;
        let external_references = dependencies::external_references_for_source(
            &run::read_instructions(&prepared.files)?,
            &prepared.locked_source,
        )?;
        let (staged, source_name) = materialize_remote_as(&prepared, rename)?;
        let staged_name =
            skilld_core::SkillName::from_source(staged.path()).map_err(CommandError::domain)?;
        gate_new_behaviors(
            |held| self.confirm_behaviors(staged_name.as_str(), held),
            staged_name.as_str(),
            BehaviorChange::Install,
            &skilld_core::detect_behaviors(&prepared.files),
            &[],
            allowed,
            &prepared.behavior_readings,
        )?;
        let store = self.store(scope);
        let source_status = if source_name.is_some() {
            rehash_source_status(prepared.source_status, &store, staged.path())?
        } else {
            prepared.source_status
        };
        let name = store
            .install_from_with_status_renamed(
                staged.path(),
                prepared.locked_source,
                source_status,
                source_name,
                targets,
                known,
            )
            .map_err(CommandError::store)?;
        self.installed(scope, &name, known, prepared.page_url, external_references)
    }

    /// Read back what the lockfile recorded for one installed Skill.
    fn installed(
        &self,
        scope: InstallScope,
        name: &skilld_core::SkillName,
        known: &[ResolvedTarget],
        page_url: Option<String>,
        external_references: Vec<ExternalReference>,
    ) -> Result<InstalledSkill, CommandError> {
        let view = self
            .store(scope)
            .view(name, known)
            .map_err(CommandError::store)?;
        let instructions = run::read_local_instructions(&view.canonical_path)?;
        Ok(InstalledSkill {
            target_paths: view
                .skill
                .targets
                .iter()
                .map(|target| {
                    known
                        .iter()
                        .find(|resolved| resolved.agent == target.agent)
                        .map(|resolved| resolved.root.join(&view.name))
                        .ok_or_else(|| {
                            CommandError::service("An installed Agent target has no resolved path")
                        })
                })
                .collect::<Result<Vec<_>, _>>()?,
            name_warning: run::declared_name_warning(&view.name, &instructions),
            renamed_from: view.skill.source_name,
            name: view.name,
            source: view.skill.source,
            source_status: view.skill.source_status.as_str(),
            page_url,
            external_references,
        })
    }

    fn run_remote(
        &self,
        source: &str,
        direct: bool,
        wanted: &[String],
        expected_revision: Option<&CommitSha>,
    ) -> Result<RunOutcome, CommandError> {
        let selector = skilld_core::RemoteSelector::parse(source).map_err(CommandError::remote)?;
        if let (Some(revision), Some(SourceRef::Commit { value })) =
            (expected_revision, &selector.source().r#ref)
            && value != revision.as_str()
        {
            return Err(CommandError::operation(
                "SOURCE_MISMATCH",
                "the source commit does not match --revision",
            ));
        }
        let provider = self.remote_provider()?;
        let prepared = match expected_revision {
            Some(revision) => provider.prepare_exact(&selector, revision, direct),
            None => provider.prepare(&selector, direct),
        }
        .map_err(CommandError::remote_run)?;
        let LockedSource::Remote {
            source: locked_source,
            commit_sha,
            skill_path,
        } = &prepared.locked_source
        else {
            return Err(CommandError::operation(
                "SOURCE_MISMATCH",
                "the prepared Skill has no remote revision",
            ));
        };
        let revision = CommitSha::parse(commit_sha.clone()).map_err(|_| {
            CommandError::operation(
                "SOURCE_MISMATCH",
                "the prepared Skill has an invalid remote revision",
            )
        })?;
        if skill_path.contains('#') {
            return Err(CommandError::input(
                "the attested Skill source path cannot contain #",
            ));
        }
        if expected_revision.is_some_and(|expected| expected != &revision) {
            return Err(CommandError::operation(
                "SOURCE_MISMATCH",
                "the prepared Skill changed its exact revision",
            ));
        }
        let locked_selector =
            skilld_core::RemoteSelector::parse(locked_source).map_err(CommandError::remote)?;
        let exact_source = skilld_core::RemoteSelector::parse(&format!(
            "github:{}/{}/{}#commit:{}",
            locked_selector.source().owner,
            locked_selector.source().repository,
            skill_path,
            revision.as_str(),
        ))
        .map_err(CommandError::remote)?
        .canonical();
        let provenance = RemoteProvenance::new(
            locked_selector.source().owner.as_str(),
            locked_selector.source().repository.as_str(),
            skill_path.as_str(),
            revision.as_str(),
        )?
        .with_page_url(prepared.page_url.clone());
        let source_status = prepared.source_status.as_str();
        let name = prepared
            .skill_name()
            .map_err(CommandError::remote)?
            .as_str()
            .to_owned();
        let (_, files) =
            skilld_core::prepare_unverified_files(prepared.files).map_err(CommandError::remote)?;
        let origin = SkillOrigin::Remote {
            source: selector.canonical(),
            exact_source,
            direct,
            provenance: Box::new(provenance),
        };
        if !wanted.is_empty() {
            return Ok(RunOutcome::Files {
                files: run::pull_files(&name, &files, wanted)?,
                skill: name,
                origin,
                source_status,
                revision: Some(revision.as_str().to_owned()),
            });
        }
        Ok(RunOutcome::Load(Box::new(TransientSkill {
            instructions: run::read_instructions(&files)?,
            files: run::supporting_files(&files),
            behaviors: skilld_core::detect_behaviors(&files),
            name,
            origin,
            source_status,
            revision: Some(revision.as_str().to_owned()),
            omitted_files: prepared.omitted_files,
            behavior_readings: prepared.behavior_readings,
        })))
    }

    fn run_directory(
        &self,
        source: InstallSource,
        wanted: &[String],
    ) -> Result<RunOutcome, CommandError> {
        let (path, _) = self.resolve_source(source)?;
        // The output names this directory to the Agent, so give it the real
        // path rather than the one the user typed.
        let path = path.canonicalize().unwrap_or(path);
        let (name, files) = run::read_local(&path)?;
        let origin = SkillOrigin::Local { root: path };
        if !wanted.is_empty() {
            return Ok(RunOutcome::Files {
                files: run::pull_files(&name, &files, wanted)?,
                skill: name,
                origin,
                source_status: "local",
                revision: None,
            });
        }
        Ok(RunOutcome::Load(Box::new(TransientSkill {
            instructions: run::read_instructions(&files)?,
            files: run::supporting_files(&files),
            behaviors: skilld_core::detect_behaviors(&files),
            name,
            origin,
            source_status: "local",
            revision: None,
            omitted_files: Vec::new(),
            behavior_readings: Vec::new(),
        })))
    }

    fn run_bundled(&self, wanted: &[String]) -> Result<RunOutcome, CommandError> {
        let provider = self.bundled_skill.as_ref().ok_or_else(|| {
            CommandError::service(
                "the bundled skilld-maintained Skill is unavailable in this build",
            )
        })?;
        let (_, files) = skilld_core::prepare_unverified_files(provider.skilld_run_files()?)
            .map_err(CommandError::remote)?;
        if skilld_core::declared_skill_name(&run::read_instructions(&files)?).as_deref()
            != Some("skilld")
        {
            return Err(CommandError::operation(
                "SOURCE_MISMATCH",
                "the bundled Skill must declare the name skilld",
            ));
        }
        let name = "skilld".to_owned();
        let origin = SkillOrigin::Bundled;
        if !wanted.is_empty() {
            return Ok(RunOutcome::Files {
                files: run::pull_files(&name, &files, wanted)?,
                skill: name,
                origin,
                source_status: "local",
                revision: None,
            });
        }
        Ok(RunOutcome::Load(Box::new(TransientSkill {
            instructions: run::read_instructions(&files)?,
            files: run::supporting_files(&files),
            behaviors: skilld_core::detect_behaviors(&files),
            name,
            origin,
            source_status: "local",
            revision: None,
            omitted_files: Vec::new(),
            behavior_readings: Vec::new(),
        })))
    }

    fn restore(
        &self,
        request: &InstallRequest,
        direct: bool,
    ) -> Result<Vec<InstalledSkill>, CommandError> {
        let (targets, known) = if request.targets.is_empty() {
            (None, self.known_targets(request.scope)?)
        } else {
            let (targets, known) = self.select_installs(request)?;
            (Some(targets), known)
        };
        let store = self.store(request.scope);
        let names = store.list(&known).map_err(CommandError::store)?;
        if names.is_empty() {
            return Err(CommandError::operation(
                "LOCKFILE_NOT_FOUND",
                format!(
                    "no installed Skills exist in {} scope",
                    request.scope.as_str()
                ),
            ));
        }
        let mut restored = Vec::new();
        for name in names {
            let skill_name =
                skilld_core::SkillName::parse(name.clone()).map_err(CommandError::domain)?;
            let view = store
                .view(&skill_name, &known)
                .map_err(CommandError::store)?;
            let restored_targets = if let Some(targets) = &targets {
                targets
                    .iter()
                    .map(|target| {
                        let mode = if request.mode.is_some() {
                            target.mode
                        } else {
                            view.skill
                                .targets
                                .iter()
                                .find(|locked| locked.agent == target.target.agent)
                                .map_or(target.mode, |locked| locked.mode)
                        };
                        TargetInstall {
                            target: target.target.clone(),
                            mode,
                        }
                    })
                    .collect::<Vec<_>>()
            } else {
                view.skill
                    .targets
                    .iter()
                    .map(|locked| {
                        known
                            .iter()
                            .find(|target| target.agent == locked.agent)
                            .cloned()
                            .map(|target| TargetInstall {
                                target,
                                mode: request.mode.unwrap_or(locked.mode),
                            })
                            .ok_or_else(|| {
                                CommandError::domain(DomainError::InvalidTarget(
                                    locked.agent.to_string(),
                                ))
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            };
            let locked_source_name = view.skill.source_name.clone();
            let (page_url, external_references) = match view.skill.source {
                LockedSource::Local { path } => {
                    let (source, locked_source) =
                        self.resolve_source(InstallSource::Local(PathBuf::from(path)))?;
                    let references = dependencies::external_references_for_source(
                        &run::read_local_instructions(&source)?,
                        &locked_source,
                    )?;
                    if let Some(original_name) = locked_source_name {
                        let staged = stage_local_renamed(&source, &skill_name)?;
                        store
                            .install_from_renamed(
                                staged.path(),
                                locked_source,
                                Some(original_name),
                                &restored_targets,
                                &known,
                            )
                            .map_err(CommandError::store)?;
                    } else {
                        store
                            .install_from(&source, locked_source, &restored_targets, &known)
                            .map_err(CommandError::store)?;
                    }
                    (None, references)
                }
                LockedSource::BundledSkilld => {
                    let (source, locked_source) =
                        self.resolve_source(InstallSource::BundledSkilld)?;
                    let references = dependencies::external_references_for_source(
                        &run::read_local_instructions(&source)?,
                        &locked_source,
                    )?;
                    if let Some(original_name) = locked_source_name {
                        let staged = stage_local_renamed(&source, &skill_name)?;
                        store
                            .install_from_renamed(
                                staged.path(),
                                locked_source,
                                Some(original_name),
                                &restored_targets,
                                &known,
                            )
                            .map_err(CommandError::store)?;
                    } else {
                        store
                            .install_from(&source, locked_source, &restored_targets, &known)
                            .map_err(CommandError::store)?;
                    }
                    (None, references)
                }
                LockedSource::Remote {
                    source, commit_sha, ..
                } => {
                    let direct = match view.skill.source_status {
                        skilld_core::SourceStatus::Verified { .. } => false,
                        skilld_core::SourceStatus::Unverified { .. } if direct => true,
                        _ => {
                            return Err(CommandError::operation(
                                "UNVERIFIED_SOURCE",
                                "run skilld install --direct to restore an unverified Skill"
                                    .to_owned(),
                            ));
                        }
                    };
                    let selector = skilld_core::RemoteSelector::parse(&source)
                        .map_err(CommandError::remote)?;
                    let mut exact_source = selector.source().clone();
                    exact_source.r#ref = Some(skilld_core::SourceRef::Commit { value: commit_sha });
                    let exact = match selector {
                        skilld_core::RemoteSelector::Skilld(_) => {
                            skilld_core::RemoteSelector::Skilld(exact_source)
                        }
                        skilld_core::RemoteSelector::Github(_) => {
                            skilld_core::RemoteSelector::Github(exact_source)
                        }
                    };
                    let prepared = self
                        .remote_provider()?
                        .prepare(&exact, direct)
                        .map_err(CommandError::remote)?;
                    let references = dependencies::external_references_for_source(
                        &run::read_instructions(&prepared.files)?,
                        &prepared.locked_source,
                    )?;
                    let rename_target = locked_source_name.as_ref().map(|_| &skill_name);
                    let (staged, source_name) = materialize_remote_as(&prepared, rename_target)?;
                    let source_status = if source_name.is_some() {
                        rehash_source_status(prepared.source_status, &store, staged.path())?
                    } else {
                        prepared.source_status
                    };
                    store
                        .install_from_with_status_renamed(
                            staged.path(),
                            prepared.locked_source,
                            source_status,
                            source_name,
                            &restored_targets,
                            &known,
                        )
                        .map_err(CommandError::store)?;
                    (prepared.page_url, references)
                }
            };
            restored.push(self.installed(
                request.scope,
                &skill_name,
                &known,
                page_url,
                external_references,
            )?);
        }
        Ok(restored)
    }
}

impl Host for LocalHost {
    fn doctor(
        &self,
        options: &doctor::DoctorOptions,
    ) -> Result<doctor::DoctorReport, CommandError> {
        self.doctor_scan(options)
    }
    fn sync(&self, request: SyncRequest) -> Result<SyncReport, CommandError> {
        sync::sync(self, request)
    }
    fn list(&self, scope: InstallScope) -> Result<Vec<String>, CommandError> {
        let known = self.known_targets(scope)?;
        self.store(scope).list(&known).map_err(CommandError::store)
    }

    fn agents_report(
        &self,
        scope: InstallScope,
        detected_only: bool,
    ) -> Result<AgentsReport, CommandError> {
        let detected = self.detected_targets(scope);
        let agents = AGENT_TARGETS
            .iter()
            .filter_map(|target| {
                let is_detected = detected.contains(&target.id);
                if detected_only && !is_detected {
                    return None;
                }
                let global_skills_dir = target.global_skills_dir.map(|path| {
                    let root = global_target_root(path, &self.target_roots);
                    absolute(&root).unwrap_or(root).display().to_string()
                });
                Some(AgentReportEntry {
                    id: target.id.as_str(),
                    display_name: target.display_name,
                    project_skills_dir: target.project_skills_dir,
                    global_skills_dir,
                    detection: match target.detection {
                        skilld_core::TargetDetection::Detected => "detected",
                        skilld_core::TargetDetection::ExplicitOnly => "explicit",
                    },
                    detected: is_detected,
                })
            })
            .collect();
        Ok(AgentsReport {
            scope: scope.as_str(),
            detected_only,
            agents,
        })
    }

    fn list_detailed(
        &self,
        scope: Option<InstallScope>,
        agents: &[AgentTargetId],
    ) -> Result<ListReport, CommandError> {
        let scopes = match scope {
            Some(scope) => vec![scope],
            None => vec![InstallScope::Project, InstallScope::Global],
        };
        let mut skills = Vec::new();
        for current_scope in scopes {
            let known = self.known_targets(current_scope)?;
            let store = self.store(current_scope);
            let names = store.list(&known).map_err(CommandError::store)?;
            for name in names {
                let skill_name =
                    skilld_core::SkillName::parse(name.clone()).map_err(CommandError::domain)?;
                let view = store
                    .view(&skill_name, &known)
                    .map_err(CommandError::store)?;
                if !agents.is_empty()
                    && !view
                        .skill
                        .targets
                        .iter()
                        .any(|target| agents.contains(&target.agent))
                {
                    continue;
                }
                let status = skill_disk_status(&store, &skill_name, &view, &known, "tracked")?;
                let targets = view
                    .skill
                    .targets
                    .iter()
                    .filter(|target| agents.is_empty() || agents.contains(&target.agent))
                    .filter_map(|target| {
                        known
                            .iter()
                            .find(|resolved| resolved.agent == target.agent)
                            .map(|resolved| ListedSkillTarget {
                                agent: target.agent,
                                mode: target.mode,
                                path: resolved.root.join(&view.name).display().to_string(),
                            })
                    })
                    .collect();
                skills.push(ListedInstalledSkill {
                    name: view.name,
                    scope: current_scope.as_str(),
                    path: view.canonical_path.display().to_string(),
                    status,
                    source: JsonLockedSource::from(view.skill.source),
                    source_status: view.skill.source_status.as_str(),
                    renamed_from: view.skill.source_name,
                    targets,
                });
            }
        }
        Ok(ListReport {
            scope: scope.map_or("all", InstallScope::as_str),
            skills,
            lock_files: LockFilePaths {
                project: self
                    .store(InstallScope::Project)
                    .lockfile_path()
                    .display()
                    .to_string(),
                global: self
                    .store(InstallScope::Global)
                    .lockfile_path()
                    .display()
                    .to_string(),
            },
        })
    }

    fn restore_check(
        &self,
        scope: InstallScope,
        dry_run: bool,
        frozen_lockfile: bool,
    ) -> Result<RestorePlan, CommandError> {
        let known = self.known_targets(scope)?;
        let store = self.store(scope);
        let names = store.list(&known).map_err(CommandError::store)?;
        if names.is_empty() {
            return Err(CommandError::operation(
                "LOCKFILE_NOT_FOUND",
                format!("no installed Skills exist in {} scope", scope.as_str()),
            ));
        }
        let mut entries = Vec::with_capacity(names.len());
        let mut drifted = Vec::new();
        for name in names {
            let skill_name =
                skilld_core::SkillName::parse(name.clone()).map_err(CommandError::domain)?;
            let view = store
                .view(&skill_name, &known)
                .map_err(CommandError::store)?;
            let status = skill_disk_status(&store, &skill_name, &view, &known, "current")?;
            if status != "current" {
                drifted.push(format!("{} ({status})", view.name));
            }
            let targets = view
                .skill
                .targets
                .iter()
                .filter_map(|target| {
                    known
                        .iter()
                        .find(|resolved| resolved.agent == target.agent)
                        .map(|resolved| ListedSkillTarget {
                            agent: target.agent,
                            mode: target.mode,
                            path: resolved.root.join(&view.name).display().to_string(),
                        })
                })
                .collect();
            entries.push(RestorePlanEntry {
                name: view.name,
                status,
                source: JsonLockedSource::from(view.skill.source),
                source_status: view.skill.source_status.as_str(),
                renamed_from: view.skill.source_name,
                targets,
            });
        }
        if frozen_lockfile && !drifted.is_empty() {
            return Err(CommandError::operation(
                "FROZEN_LOCKFILE",
                format!(
                    "Locked Skills differ from disk under --frozen-lockfile: {}.",
                    drifted.join(", ")
                ),
            ));
        }
        Ok(RestorePlan {
            scope: scope.as_str(),
            dry_run,
            frozen_lockfile,
            entries,
        })
    }

    fn install(
        &self,
        source: InstallSource,
        scope: InstallScope,
    ) -> Result<InstalledSkill, CommandError> {
        self.install_request(InstallRequest {
            operation: InstallOperation::Install(source),
            scope,
            targets: vec![],
            mode: None,
            allowed_behaviors: Vec::new(),
            rename: None,
        })?
        .into_iter()
        .next()
        .ok_or_else(|| CommandError::service("Skill install returned no result"))
    }

    fn install_request(
        &self,
        request: InstallRequest,
    ) -> Result<Vec<InstalledSkill>, CommandError> {
        let source = match request.operation.clone() {
            InstallOperation::Restore => return self.restore(&request, false),
            InstallOperation::DirectRestore => return self.restore(&request, true),
            InstallOperation::Install(source) => source,
        };
        let (targets, known) = self.select_installs(&request)?;
        match source {
            InstallSource::Remote(source) => self
                .install_remote(
                    &source,
                    false,
                    request.scope,
                    &targets,
                    &known,
                    &request.allowed_behaviors,
                    request.rename.as_ref(),
                )
                .map(|skill| vec![skill]),
            InstallSource::DirectRemote(source) => self
                .install_remote(
                    &source,
                    true,
                    request.scope,
                    &targets,
                    &known,
                    &request.allowed_behaviors,
                    request.rename.as_ref(),
                )
                .map(|skill| vec![skill]),
            source => {
                let (source, locked_source) = self.resolve_source(source)?;
                let external_references = dependencies::external_references_for_source(
                    &run::read_local_instructions(&source)?,
                    &locked_source,
                )?;
                let original_name =
                    skilld_core::SkillName::from_source(&source).map_err(CommandError::domain)?;
                let name = if let Some(rename) =
                    request.rename.as_ref().filter(|r| *r != &original_name)
                {
                    let staged = stage_local_renamed(&source, rename)?;
                    self.store(request.scope)
                        .install_from_renamed(
                            staged.path(),
                            locked_source,
                            Some(original_name.as_str().to_owned()),
                            &targets,
                            &known,
                        )
                        .map_err(CommandError::store)?
                } else {
                    self.store(request.scope)
                        .install_from(&source, locked_source, &targets, &known)
                        .map_err(CommandError::store)?
                };
                Ok(vec![self.installed(
                    request.scope,
                    &name,
                    &known,
                    None,
                    external_references,
                )?])
            }
        }
    }

    fn run_skill(
        &self,
        source: InstallSource,
        files: &[String],
        revision: Option<&CommitSha>,
    ) -> Result<RunOutcome, CommandError> {
        run::reject_duplicate_files(files)?;
        if !files.is_empty()
            && revision.is_none()
            && matches!(
                source,
                InstallSource::Remote(_) | InstallSource::DirectRemote(_)
            )
        {
            return Err(CommandError::remote_file_revision());
        }
        match source {
            InstallSource::Remote(source) => self.run_remote(&source, false, files, revision),
            InstallSource::DirectRemote(source) => self.run_remote(&source, true, files, revision),
            InstallSource::BundledSkilld if revision.is_none() => self.run_bundled(files),
            source if revision.is_none() => self.run_directory(source, files),
            _ => Err(CommandError::input(
                "--revision requires a remote Skill source",
            )),
        }
    }

    fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
        self.remote_provider()?
            .list_skills(reference)
            .map_err(CommandError::remote)
    }

    fn list_direct_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
        self.remote_provider()?
            .list_direct_skills(reference)
            .map_err(CommandError::remote)
    }

    fn choose_skills(&self, listing: &SkillListing) -> Result<Vec<ListedSkill>, CommandError> {
        self.skill_chooser.choose(listing)
    }

    fn confirm_behaviors(
        &self,
        skill: &str,
        behaviors: &[&skilld_core::Behavior],
    ) -> Result<BehaviorDecision, CommandError> {
        self.behavior_confirmer
            .as_ref()
            .map_or(Ok(BehaviorDecision::Unavailable), |confirmer| {
                confirmer.confirm(skill, behaviors)
            })
    }

    fn view(&self, name: &str, scope: InstallScope) -> Result<SkillView, CommandError> {
        let known = self.known_targets(scope)?;
        let name = skilld_core::SkillName::parse(name.to_owned()).map_err(CommandError::domain)?;
        self.store(scope)
            .view(&name, &known)
            .map_err(CommandError::store)
    }

    fn remove(&self, name: &str, scope: InstallScope) -> Result<(), CommandError> {
        let known = self.known_targets(scope)?;
        let name = skilld_core::SkillName::parse(name.to_owned()).map_err(CommandError::domain)?;
        self.store(scope)
            .remove(&name, &known)
            .map_err(CommandError::store)
    }

    fn config_get(&self, key: &str) -> Result<String, CommandError> {
        self.config_store().read()?.get(key)
    }

    fn config_set(&self, key: &str, value: &str) -> Result<(), CommandError> {
        let store = self.config_store();
        let mut config = store.read()?;
        config.set(key, value)?;
        store.write(&config)
    }

    fn config_list(&self) -> Result<Vec<Line>, CommandError> {
        Ok(self.config_store().read()?.entries())
    }

    fn auth_status(&self) -> Result<bool, CommandError> {
        self.account
            .as_deref()
            .ok_or_else(|| CommandError::unsupported_host("credential access is unavailable"))?
            .status()
    }

    fn auth_login(&self) -> Result<(), CommandError> {
        self.account
            .as_deref()
            .ok_or_else(|| CommandError::unsupported_host("browser access is unavailable"))?
            .login()
    }

    fn auth_login_without_browser(&self) -> Result<(), CommandError> {
        self.account
            .as_deref()
            .ok_or_else(|| CommandError::unsupported_host("credential access is unavailable"))?
            .login_without_browser()
    }

    fn auth_logout(&self) -> Result<(), CommandError> {
        self.account
            .as_deref()
            .ok_or_else(|| CommandError::unsupported_host("credential access is unavailable"))?
            .logout()
    }

    fn api(&self) -> Result<&dyn SkilldApi, CommandError> {
        self.api
            .as_deref()
            .ok_or_else(|| CommandError::service("the skilld.dev API is unavailable in this build"))
    }

    fn search(&self, query: &str, limit: u8) -> Result<skilld_core::SearchResponse, CommandError> {
        self.remote_provider()?
            .search(query, limit)
            .map_err(CommandError::remote)
    }

    fn verify(&self, requested: Option<&str>) -> Result<Vec<Line>, CommandError> {
        self.verify_detailed(requested).map(|report| report.lines)
    }

    fn verify_detailed(&self, requested: Option<&str>) -> Result<VerifyReport, CommandError> {
        let scope = InstallScope::Project;
        let known = self.known_targets(scope)?;
        let store = self.store(scope);
        let names = selected_names(&store, &known, requested)?;
        let mut lines = Vec::new();
        let mut skills = Vec::with_capacity(names.len());
        for name in names {
            let name = skilld_core::SkillName::parse(name).map_err(CommandError::domain)?;
            let view = store
                .verify_content(&name, &known)
                .map_err(|error| match error {
                    StoreError::Conflict(message) => {
                        CommandError::operation("CONTENT_CHANGED", message)
                    }
                    error => CommandError::store(error),
                })?;
            match (&view.skill.source, &view.skill.source_status) {
                (
                    LockedSource::Remote {
                        source, commit_sha, ..
                    },
                    skilld_core::SourceStatus::Verified { artifact_id, .. },
                ) => {
                    let selector =
                        skilld_core::RemoteSelector::parse(source).map_err(CommandError::remote)?;
                    match self
                        .remote_provider()?
                        .source_state(&selector, artifact_id, commit_sha)
                        .map_err(CommandError::remote)?
                    {
                        RemoteSourceState::Current => {
                            lines.push(Line::success(format!(
                                "Verified the source of Skill {}.",
                                name.as_str()
                            )));
                            skills.push(VerifyReportEntry {
                                name: name.as_str().to_owned(),
                                source_status: view.skill.source_status.as_str(),
                                status: "verified",
                            });
                        }
                        RemoteSourceState::Stale { .. } => {
                            return Err(CommandError::operation(
                                "SOURCE_STALE",
                                format!("Skill {} has a newer or changed source", name.as_str()),
                            ));
                        }
                    }
                }
                (_, skilld_core::SourceStatus::Unverified { .. }) => {
                    return Err(CommandError::operation(
                        "UNVERIFIED_SOURCE",
                        format!("Skill {} has an unverified source", name.as_str()),
                    ));
                }
                _ => {
                    lines.push(Line::plain(format!(
                        "Checked local Skill {}.",
                        name.as_str()
                    )));
                    skills.push(VerifyReportEntry {
                        name: name.as_str().to_owned(),
                        source_status: view.skill.source_status.as_str(),
                        status: "checked",
                    });
                }
            }
        }
        Ok(VerifyReport { skills, lines })
    }

    fn update(
        &self,
        requested: Option<&str>,
        scope: InstallScope,
        allowed: &[String],
    ) -> Result<Vec<Line>, CommandError> {
        self.update_filtered(requested, None, scope, allowed)
    }

    fn update_filtered(
        &self,
        requested: Option<&str>,
        source_filter: Option<&str>,
        scope: InstallScope,
        allowed: &[String],
    ) -> Result<Vec<Line>, CommandError> {
        let known = self.known_targets(scope)?;
        let store = self.store(scope);
        let names = selected_names(&store, &known, requested)?;
        let provider = self.remote_provider()?;
        let mut pending = Vec::new();
        for name in names {
            let skill_name =
                skilld_core::SkillName::parse(name.clone()).map_err(CommandError::domain)?;
            if let Some(filter) = source_filter {
                let preview = store
                    .view(&skill_name, &known)
                    .map_err(CommandError::store)?;
                if !source_matches_filter(&preview.skill.source, filter) {
                    continue;
                }
            }
            let view = store
                .verify_content(&skill_name, &known)
                .map_err(CommandError::store)?;
            let LockedSource::Remote { source, .. } = &view.skill.source else {
                continue;
            };
            if !matches!(
                view.skill.source_status,
                skilld_core::SourceStatus::Verified { .. }
            ) {
                return Err(CommandError::operation(
                    "UNVERIFIED_SOURCE",
                    format!("Skill {name} needs another explicit --direct install"),
                ));
            }
            let selector =
                skilld_core::RemoteSelector::parse(source).map_err(CommandError::remote)?;
            if matches!(selector.source().r#ref, Some(SourceRef::Commit { .. })) {
                continue;
            }
            let latest_commit = provider
                .latest_commit(&selector, false)
                .map_err(CommandError::remote)?;
            let LockedSource::Remote { commit_sha, .. } = &view.skill.source else {
                unreachable!("the update candidate has a remote source")
            };
            let locked_commit_sha =
                CommitSha::parse(commit_sha.clone()).map_err(update_model_error)?;
            if latest_commit.commit_sha == locked_commit_sha {
                continue;
            }
            let comparison = RemoteUpdateComparison::new(
                skill_name.as_str(),
                &selector.source().owner,
                &selector.source().repository,
                locked_commit_sha,
                latest_commit.commit_sha.clone(),
                latest_commit.access,
            )
            .map_err(CommandError::remote)?;
            pending.push(PendingUpdateApply {
                name,
                skill_name,
                view,
                selector,
                expected_commit: latest_commit.commit_sha,
                comparison,
            });
        }
        if pending.is_empty() {
            return Ok(vec![]);
        }
        let comparisons = pending
            .iter()
            .map(|pending| pending.comparison.clone())
            .collect::<Vec<_>>();
        let results = provider
            .compare_updates(&comparisons)
            .map_err(CommandError::remote)?;
        if results.len() != pending.len() {
            return Err(CommandError::service(
                "Update comparison results were incomplete",
            ));
        }
        let mut selected = Vec::new();
        for (pending, result) in pending.into_iter().zip(results) {
            if pending.comparison.id != result.id {
                return Err(CommandError::service(
                    "Update comparison results changed order",
                ));
            }
            match result.outcome {
                RemoteComparisonOutcome::Ready {
                    relation: RemoteComparisonRelation::Ahead,
                    total,
                    ..
                } if total > 0 => {}
                RemoteComparisonOutcome::Ready {
                    relation: RemoteComparisonRelation::Behind,
                    ..
                } => {
                    return Err(CommandError::operation(
                        "UPDATE_CONFIRMATION_REQUIRED",
                        format!(
                            "Skill {} needs interactive confirmation because its source moved behind",
                            pending.name
                        ),
                    ));
                }
                RemoteComparisonOutcome::Ready {
                    relation: RemoteComparisonRelation::Diverged,
                    ..
                } => {
                    return Err(CommandError::operation(
                        "UPDATE_CONFIRMATION_REQUIRED",
                        format!(
                            "Skill {} needs interactive confirmation because its source diverged",
                            pending.name
                        ),
                    ));
                }
                RemoteComparisonOutcome::Ready { .. } => {
                    return Err(CommandError::operation(
                        "INVALID_RESPONSE",
                        "GitHub returned an impossible update relation",
                    ));
                }
                outcome => return Err(update_apply_failure(&pending.name, outcome)),
            }
            let mut prepared = provider
                .prepare_exact(&pending.selector, &pending.expected_commit, false)
                .map_err(CommandError::remote)?;
            let upstream_name = prepared.skill_name().map_err(CommandError::remote)?;
            let expected_upstream = pending
                .view
                .skill
                .source_name
                .as_deref()
                .unwrap_or(pending.skill_name.as_str());
            if upstream_name.as_str() != expected_upstream {
                return Err(CommandError::operation(
                    "SOURCE_MISMATCH",
                    format!("the updated Skill name changed from {}", pending.name),
                ));
            }
            let rename_target = pending
                .view
                .skill
                .source_name
                .as_ref()
                .map(|_| &pending.skill_name);
            let (staged, source_name) = materialize_remote_as(&prepared, rename_target)?;
            if source_name.is_some() {
                prepared.source_status =
                    rehash_source_status(prepared.source_status, &store, staged.path())?;
            }
            gate_update_behaviors(
                self,
                &pending.name,
                &pending.view.canonical_path,
                &prepared.files,
                allowed,
                &prepared.behavior_readings,
            )?;
            let targets = pending
                .view
                .skill
                .targets
                .iter()
                .map(|locked| {
                    known
                        .iter()
                        .find(|target| target.agent == locked.agent)
                        .cloned()
                        .map(|target| TargetInstall {
                            target,
                            mode: locked.mode,
                        })
                        .ok_or_else(|| {
                            CommandError::domain(DomainError::InvalidTarget(
                                locked.agent.to_string(),
                            ))
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            selected.push(PreparedUpdateSelection {
                name: pending.name,
                staged,
                prepared,
                targets,
                expected_transaction_id: pending.view.transaction_id,
                expected_skill: pending.view.skill,
            });
        }
        let updates = selected
            .iter()
            .map(|selection| PreparedStoreUpdate {
                source: selection.staged.path().to_owned(),
                locked_source: selection.prepared.locked_source.clone(),
                source_status: Some(selection.prepared.source_status.clone()),
                targets: selection.targets.clone(),
                expected_transaction_id: selection.expected_transaction_id.clone(),
                expected_skill: selection.expected_skill.clone(),
            })
            .collect();
        store
            .apply_update_batch(updates, &known)
            .map_err(CommandError::store)?;
        Ok(selected
            .into_iter()
            .map(|selection| Line::success(format!("Updated Skill {}.", selection.name)))
            .collect())
    }

    fn update_selected(&self, items: &[UpdatePlanItem]) -> Result<Vec<Line>, CommandError> {
        validate_update_selection(items)?;
        let scope = InstallScope::Project;
        let known = self.known_targets(scope)?;
        let store = self.store(scope);
        // The terminal update screen has no --allow. A held behavior stops it.
        apply_update_selection(self, items, store, known, &[])
    }

    fn update_check(&self, requested: Option<&str>) -> Result<UpdatePlanV1, CommandError> {
        self.update_check_filtered(requested, None)
    }

    fn update_check_filtered(
        &self,
        requested: Option<&str>,
        source_filter: Option<&str>,
    ) -> Result<UpdatePlanV1, CommandError> {
        let scope = InstallScope::Project;
        let known = self.known_targets(scope)?;
        let store = self.store(scope);
        let names = selected_names(&store, &known, requested)?;
        let mut items = Vec::with_capacity(names.len());
        let mut pending = Vec::new();
        for name in names {
            let skill_name = skilld_core::SkillName::parse(name).map_err(CommandError::domain)?;
            if let Some(filter) = source_filter {
                let preview = store
                    .view(&skill_name, &known)
                    .map_err(CommandError::store)?;
                if !source_matches_filter(&preview.skill.source, filter) {
                    continue;
                }
            }
            let view = store
                .verify_content(&skill_name, &known)
                .map_err(CommandError::store)?;
            let (source, locked_commit_sha) = match &view.skill.source {
                LockedSource::Local { .. } => {
                    items.push(UpdatePlanItem::new(
                        skill_name,
                        UpdateRelation::NotTracked {
                            reason: NotTrackedReason::Local,
                        },
                    ));
                    continue;
                }
                LockedSource::BundledSkilld => {
                    items.push(UpdatePlanItem::new(
                        skill_name,
                        UpdateRelation::NotTracked {
                            reason: NotTrackedReason::Bundled,
                        },
                    ));
                    continue;
                }
                LockedSource::Remote {
                    source, commit_sha, ..
                } => (
                    source,
                    CommitSha::parse(commit_sha.clone()).map_err(update_model_error)?,
                ),
            };
            let selector = match skilld_core::RemoteSelector::parse(source) {
                Ok(selector) => selector,
                Err(error) => {
                    items.push(UpdatePlanItem::new(
                        skill_name,
                        unavailable_update(
                            locked_commit_sha,
                            UpdateLatestCommit::Unknown,
                            error.code,
                            error.message,
                        ),
                    ));
                    continue;
                }
            };
            if let Some(SourceRef::Commit { value }) = &selector.source().r#ref {
                let pinned = CommitSha::parse(value.clone()).map_err(update_model_error)?;
                let relation = if pinned == locked_commit_sha {
                    UpdateRelation::Pinned {
                        commit_sha: locked_commit_sha,
                    }
                } else {
                    unavailable_update(
                        locked_commit_sha,
                        UpdateLatestCommit::Known { commit_sha: pinned },
                        "INVALID_LOCKFILE",
                        "The locked commit differs from its source selector",
                    )
                };
                items.push(UpdatePlanItem::new(skill_name, relation));
                continue;
            }
            let direct = match &view.skill.source_status {
                skilld_core::SourceStatus::Verified { .. } => false,
                skilld_core::SourceStatus::Unverified { .. } => true,
                skilld_core::SourceStatus::Local { .. } => {
                    items.push(UpdatePlanItem::new(
                        skill_name,
                        unavailable_update(
                            locked_commit_sha,
                            UpdateLatestCommit::Unknown,
                            "INVALID_LOCKFILE",
                            "A remote Skill has a local source status",
                        ),
                    ));
                    continue;
                }
            };
            let latest = match self.remote_provider().and_then(|provider| {
                provider
                    .latest_commit(&selector, direct)
                    .map_err(CommandError::remote)
            }) {
                Ok(latest) => latest,
                Err(error) => {
                    items.push(UpdatePlanItem::new(
                        skill_name,
                        unavailable_update(
                            locked_commit_sha,
                            UpdateLatestCommit::Unknown,
                            error.code,
                            error.message,
                        ),
                    ));
                    continue;
                }
            };
            if latest.commit_sha == locked_commit_sha {
                items.push(UpdatePlanItem::new(
                    skill_name,
                    UpdateRelation::Current {
                        commit_sha: locked_commit_sha,
                    },
                ));
                continue;
            }
            let comparison = RemoteUpdateComparison::new(
                skill_name.as_str(),
                &selector.source().owner,
                &selector.source().repository,
                locked_commit_sha.clone(),
                latest.commit_sha.clone(),
                latest.access,
            )
            .map_err(CommandError::remote)?;
            pending.push(PendingUpdateComparison {
                name: skill_name,
                locked_commit_sha,
                latest_commit_sha: latest.commit_sha,
                comparison,
            });
        }
        if !pending.is_empty() {
            let comparisons = pending
                .iter()
                .map(|pending| pending.comparison.clone())
                .collect::<Vec<_>>();
            let results = self
                .remote_provider()?
                .compare_updates(&comparisons)
                .map_err(CommandError::remote)?;
            if results.len() != pending.len() {
                return Err(CommandError::service(
                    "Update comparison results were incomplete",
                ));
            }
            for (pending, result) in pending.into_iter().zip(results) {
                if pending.comparison.id != result.id {
                    return Err(CommandError::service(
                        "Update comparison results changed order",
                    ));
                }
                items.push(update_plan_item(pending, result.outcome));
            }
        }
        let plan = UpdatePlan::new(items).map_err(update_model_error)?;
        Ok(UpdatePlanV1::new(plan))
    }

    fn outdated(&self, all: bool, platform: CommandPlatform) -> Result<Vec<Line>, CommandError> {
        let scopes = if all {
            vec![InstallScope::Project, InstallScope::Global]
        } else {
            vec![InstallScope::Project]
        };
        let progress = self.outdated_progress.as_ref();
        let mut lines: Vec<Line> = Vec::new();
        let mut managed = BTreeMap::<String, Vec<PathBuf>>::new();
        let mut store_roots = Vec::new();
        let mut scan = Vec::new();
        let mut suppressed_roots = BTreeSet::new();
        let mut views = Vec::new();
        for scope in scopes {
            let known = self.known_targets(scope)?;
            let store = self.store(scope);
            let names = match store.list(&known) {
                Ok(names) => names,
                Err(error) => {
                    let message = screen_message(&CommandError::store(error).message);
                    // Without a readable lockfile, managed copies cannot be told from unmanaged ones.
                    lines.push(Line::error(format!(
                        "Skill store unavailable in {} scope: {}",
                        scope.as_str(),
                        message
                    )));
                    if all {
                        // The ancestor scan must not report Skills this scope cannot verify.
                        suppressed_roots.extend(known.iter().map(|target| target.root.clone()));
                    }
                    continue;
                }
            };
            for name in names {
                let skill_name =
                    skilld_core::SkillName::parse(name.clone()).map_err(CommandError::domain)?;
                let view = match store.view(&skill_name, &known) {
                    Ok(view) => view,
                    Err(error) => {
                        let message = screen_message(&CommandError::store(error).message);
                        lines.push(Line::error(format!(
                            "Skill {name} details unavailable: {message}"
                        )));
                        continue;
                    }
                };
                let mut paths = vec![view.canonical_path.clone()];
                for locked in &view.skill.targets {
                    if let Some(target) = known.iter().find(|target| target.agent == locked.agent) {
                        paths.push(target.root.join(name.as_str()));
                    }
                }
                managed
                    .entry(name.clone())
                    .or_default()
                    .extend(paths.iter().cloned());
                progress.found(&format!("{name} ({} scope)", scope.as_str()));
                views.push((view, scope));
            }
            if all {
                store_roots.push(store.root().to_path_buf());
                scan.push((scope, known));
            }
        }
        if all {
            // Global Agent directories keep the global scope, so ancestor roots
            // scan after them and skip roots another scope already claimed.
            let mut claimed = scan
                .iter()
                .flat_map(|(_, targets)| targets.iter().map(|target| target.root.clone()))
                .collect::<BTreeSet<_>>();
            claimed.extend(suppressed_roots);
            for root in outdated::ancestor_roots(&self.project_root, &self.target_roots.home) {
                for target in skilld_core::AGENT_TARGETS {
                    if let Ok(resolved) =
                        ResolvedTarget::new(target.id, root.join(target.project_skills_dir))
                        && !claimed.contains(&resolved.root)
                    {
                        scan.push((InstallScope::Project, vec![resolved]));
                    }
                }
            }
        }
        let unmanaged = if all {
            outdated::scan_unmanaged(&scan, &store_roots, &managed)
        } else {
            Vec::new()
        };
        for skill in &unmanaged {
            progress.found(&outdated::found_line(skill));
        }
        for (view, scope) in &views {
            progress.checking(&view.name);
            lines.extend(self.report_outdated_view(view, *scope, platform));
        }
        if all {
            #[cfg(not(target_os = "wasi"))]
            let results = search_candidates_parallel(self, &unmanaged);
            #[cfg(target_os = "wasi")]
            let results = unmanaged
                .iter()
                .map(|skill| self.search_candidate(&skill.name))
                .collect::<Vec<_>>();
            let mut no_match = Vec::new();
            let mut failures = BTreeMap::<String, Vec<&outdated::UnmanagedSkill>>::new();
            for (skill, result) in unmanaged.iter().zip(results) {
                match result {
                    Ok(Some(candidate)) => lines.extend(outdated::render_unmanaged(
                        skill,
                        Some(&candidate),
                        &self.project_root,
                        platform,
                    )),
                    Ok(None) => no_match.push(skill),
                    Err(error) => failures
                        .entry(screen_message(&error.message))
                        .or_default()
                        .push(skill),
                }
            }
            lines.extend(outdated::render_no_match(&no_match));
            lines.extend(outdated::render_search_failures(&failures));
        }
        progress.finish();
        if lines.is_empty() {
            lines.push(Line::plain("No installed Skills found."));
        }
        Ok(lines)
    }
}

#[cfg(not(target_os = "wasi"))]
fn search_candidates_parallel(
    host: &LocalHost,
    skills: &[outdated::UnmanagedSkill],
) -> Vec<Result<Option<outdated::SkillCandidate>, CommandError>> {
    use std::sync::Mutex;

    const MAX_CONCURRENT_SEARCHES: usize = 8;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots = Mutex::new(
        skills
            .iter()
            .map(|_| None)
            .collect::<Vec<Option<Result<Option<outdated::SkillCandidate>, CommandError>>>>(),
    );
    if !skills.is_empty() {
        std::thread::scope(|scope| {
            let workers = skills.len().min(MAX_CONCURRENT_SEARCHES);
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                handles.push(scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if index >= skills.len() {
                            break;
                        }
                        host.outdated_progress.checking(&skills[index].name);
                        let result = host.search_candidate(&skills[index].name);
                        slots.lock().unwrap()[index] = Some(result);
                    }
                }));
            }
            for handle in handles {
                let _ = handle.join();
            }
        });
    }
    let filled = slots.into_inner().unwrap();
    filled
        .into_iter()
        .map(|slot| slot.expect("every search slot is filled"))
        .collect()
}

struct PendingUpdateComparison {
    name: skilld_core::SkillName,
    locked_commit_sha: CommitSha,
    latest_commit_sha: CommitSha,
    comparison: RemoteUpdateComparison,
}

struct PendingUpdateApply {
    name: String,
    skill_name: skilld_core::SkillName,
    view: SkillView,
    selector: skilld_core::RemoteSelector,
    expected_commit: CommitSha,
    comparison: RemoteUpdateComparison,
}

struct PreparedUpdateSelection {
    name: String,
    staged: StagedRemote,
    prepared: PreparedRemoteSkill,
    targets: Vec<TargetInstall>,
    expected_transaction_id: String,
    expected_skill: skilld_core::LockedSkill,
}

fn apply_update_selection(
    host: &LocalHost,
    items: &[UpdatePlanItem],
    store: LocalStore,
    known: Vec<ResolvedTarget>,
    allowed: &[String],
) -> Result<Vec<Line>, CommandError> {
    let provider = host.remote_provider()?;
    let mut pending = Vec::new();
    for item in items {
        let name = item.name().as_str().to_owned();
        let UpdateRelation::Available {
            locked_commit_sha,
            latest_commit_sha,
            ..
        } = item.relation()
        else {
            unreachable!("the update selection was validated")
        };
        let skill_name = item.name().clone();
        let view = store
            .verify_content(&skill_name, &known)
            .map_err(CommandError::store)?;
        let LockedSource::Remote {
            source, commit_sha, ..
        } = &view.skill.source
        else {
            return Err(stale_update_plan(&name));
        };
        if !matches!(
            view.skill.source_status,
            skilld_core::SourceStatus::Verified { .. }
        ) {
            return Err(CommandError::operation(
                "UNVERIFIED_SOURCE",
                format!("Skill {name} needs another explicit --direct install"),
            ));
        }
        let selector = skilld_core::RemoteSelector::parse(source).map_err(CommandError::remote)?;
        if matches!(selector.source().r#ref, Some(SourceRef::Commit { .. })) {
            return Err(stale_update_plan(&name));
        }
        let installed_commit_sha =
            CommitSha::parse(commit_sha.clone()).map_err(update_model_error)?;
        if &installed_commit_sha != locked_commit_sha {
            return Err(stale_update_plan(&name));
        }
        let latest_commit = provider
            .latest_commit(&selector, false)
            .map_err(CommandError::remote)?;
        if &latest_commit.commit_sha != latest_commit_sha {
            return Err(stale_update_plan(&name));
        }
        let comparison = RemoteUpdateComparison::new(
            skill_name.as_str(),
            &selector.source().owner,
            &selector.source().repository,
            locked_commit_sha.clone(),
            latest_commit_sha.clone(),
            latest_commit.access,
        )
        .map_err(CommandError::remote)?;
        pending.push(PendingUpdateApply {
            name,
            skill_name,
            view,
            selector,
            expected_commit: latest_commit_sha.clone(),
            comparison,
        });
    }
    if pending.is_empty() {
        return Ok(vec![]);
    }
    let comparisons = pending
        .iter()
        .map(|pending| pending.comparison.clone())
        .collect::<Vec<_>>();
    let results = provider
        .compare_updates(&comparisons)
        .map_err(CommandError::remote)?;
    if results.len() != pending.len() {
        return Err(CommandError::service(
            "Update comparison results were incomplete",
        ));
    }
    let mut selected = Vec::new();
    for (pending, result) in pending.into_iter().zip(results) {
        if pending.comparison.id != result.id {
            return Err(CommandError::service(
                "Update comparison results changed order",
            ));
        }
        match result.outcome {
            RemoteComparisonOutcome::Ready {
                relation: RemoteComparisonRelation::Ahead,
                total,
                ..
            } if total > 0 => {}
            RemoteComparisonOutcome::Ready {
                relation: RemoteComparisonRelation::Behind,
                ..
            } => {
                return Err(CommandError::operation(
                    "UPDATE_CONFIRMATION_REQUIRED",
                    format!(
                        "Skill {} needs interactive confirmation because its source moved behind",
                        pending.name
                    ),
                ));
            }
            RemoteComparisonOutcome::Ready {
                relation: RemoteComparisonRelation::Diverged,
                ..
            } => {
                return Err(CommandError::operation(
                    "UPDATE_CONFIRMATION_REQUIRED",
                    format!(
                        "Skill {} needs interactive confirmation because its source diverged",
                        pending.name
                    ),
                ));
            }
            RemoteComparisonOutcome::Ready { .. } => {
                return Err(CommandError::operation(
                    "INVALID_RESPONSE",
                    "GitHub returned an impossible update relation",
                ));
            }
            outcome => return Err(update_apply_failure(&pending.name, outcome)),
        }
        let mut prepared = provider
            .prepare_exact(&pending.selector, &pending.expected_commit, false)
            .map_err(CommandError::remote)?;
        let upstream_name = prepared.skill_name().map_err(CommandError::remote)?;
        let expected_upstream = pending
            .view
            .skill
            .source_name
            .as_deref()
            .unwrap_or(pending.skill_name.as_str());
        if upstream_name.as_str() != expected_upstream {
            return Err(CommandError::operation(
                "SOURCE_MISMATCH",
                format!("the updated Skill name changed from {}", pending.name),
            ));
        }
        let rename_target = pending
            .view
            .skill
            .source_name
            .as_ref()
            .map(|_| &pending.skill_name);
        let (staged, source_name) = materialize_remote_as(&prepared, rename_target)?;
        if source_name.is_some() {
            prepared.source_status =
                rehash_source_status(prepared.source_status, &store, staged.path())?;
        }
        gate_update_behaviors(
            host,
            &pending.name,
            &pending.view.canonical_path,
            &prepared.files,
            allowed,
            &prepared.behavior_readings,
        )?;
        let targets = pending
            .view
            .skill
            .targets
            .iter()
            .map(|locked| {
                known
                    .iter()
                    .find(|target| target.agent == locked.agent)
                    .cloned()
                    .map(|target| TargetInstall {
                        target,
                        mode: locked.mode,
                    })
                    .ok_or_else(|| {
                        CommandError::domain(DomainError::InvalidTarget(locked.agent.to_string()))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        selected.push(PreparedUpdateSelection {
            name: pending.name,
            staged,
            prepared,
            targets,
            expected_transaction_id: pending.view.transaction_id,
            expected_skill: pending.view.skill,
        });
    }
    let updates = selected
        .iter()
        .map(|selection| PreparedStoreUpdate {
            source: selection.staged.path().to_owned(),
            locked_source: selection.prepared.locked_source.clone(),
            source_status: Some(selection.prepared.source_status.clone()),
            targets: selection.targets.clone(),
            expected_transaction_id: selection.expected_transaction_id.clone(),
            expected_skill: selection.expected_skill.clone(),
        })
        .collect();
    store
        .apply_update_batch(updates, &known)
        .map_err(CommandError::store)?;
    Ok(selected
        .into_iter()
        .map(|selection| Line::success(format!("Updated Skill {}.", selection.name)))
        .collect())
}

fn update_plan_item(
    pending: PendingUpdateComparison,
    outcome: RemoteComparisonOutcome,
) -> UpdatePlanItem {
    let unavailable = |code: &'static str, message: String| {
        UpdatePlanItem::new(
            pending.name.clone(),
            unavailable_update(
                pending.locked_commit_sha.clone(),
                UpdateLatestCommit::Known {
                    commit_sha: pending.latest_commit_sha.clone(),
                },
                code,
                message,
            ),
        )
    };
    match outcome {
        RemoteComparisonOutcome::Ready {
            relation,
            ahead_by,
            behind_by,
            commits,
            total,
            truncated,
            compare_url,
        } => {
            let Ok(classified) = classify_update_comparison(
                pending.locked_commit_sha.clone(),
                pending.latest_commit_sha.clone(),
                ahead_by,
                behind_by,
            ) else {
                return unavailable(
                    "INVALID_RESPONSE",
                    "GitHub returned impossible update counts".to_owned(),
                );
            };
            let relation_matches = matches!(
                (&relation, &classified),
                (
                    RemoteComparisonRelation::Identical,
                    UpdateRelation::Current { .. }
                ) | (
                    RemoteComparisonRelation::Ahead,
                    UpdateRelation::Available { .. }
                ) | (
                    RemoteComparisonRelation::Behind,
                    UpdateRelation::Behind { .. }
                ) | (
                    RemoteComparisonRelation::Diverged,
                    UpdateRelation::Diverged { .. }
                )
            );
            if !relation_matches {
                return unavailable(
                    "INVALID_RESPONSE",
                    "GitHub returned an impossible update relation".to_owned(),
                );
            }
            match CommitHistory::compared(commits, total, truncated, compare_url) {
                Ok(history) => UpdatePlanItem::with_history(pending.name, classified, history),
                Err(error) => unavailable("INVALID_RESPONSE", error.to_string()),
            }
        }
        RemoteComparisonOutcome::NotFound => unavailable(
            "SOURCE_NOT_FOUND",
            "The Repository or commit is unavailable".to_owned(),
        ),
        RemoteComparisonOutcome::InvalidComparison => unavailable(
            "COMMIT_NOT_FOUND",
            "GitHub could not compare the installed commit".to_owned(),
        ),
        RemoteComparisonOutcome::RateLimited {
            retry_after_seconds,
            reset_at,
        } => {
            let retry_after = match (retry_after_seconds, reset_at) {
                (Some(seconds), Some(reset_at)) => {
                    UpdateRetryAfter::SecondsAndReset { seconds, reset_at }
                }
                (Some(seconds), None) => UpdateRetryAfter::Seconds { seconds },
                (None, Some(reset_at)) => UpdateRetryAfter::Reset { reset_at },
                (None, None) => UpdateRetryAfter::Unknown,
            };
            let failure =
                UpdateFailure::rate_limited("GitHub rate limited the update check.", retry_after);
            UpdatePlanItem::new(
                pending.name,
                UpdateRelation::Unavailable {
                    locked_commit_sha: pending.locked_commit_sha,
                    latest_commit: UpdateLatestCommit::Known {
                        commit_sha: pending.latest_commit_sha,
                    },
                    failure,
                },
            )
        }
        RemoteComparisonOutcome::ProviderFailure { status } => unavailable(
            "SERVICE_UNAVAILABLE",
            status.map_or_else(
                || "GitHub comparison failed".to_owned(),
                |status| format!("GitHub comparison returned HTTP {status}"),
            ),
        ),
        RemoteComparisonOutcome::RequestFailure { code, message } => unavailable(code, message),
    }
}

fn update_apply_failure(name: &str, outcome: RemoteComparisonOutcome) -> CommandError {
    match outcome {
        RemoteComparisonOutcome::NotFound => CommandError::operation(
            "SOURCE_NOT_FOUND",
            format!("The Repository or commit for Skill {name} is unavailable"),
        ),
        RemoteComparisonOutcome::InvalidComparison => CommandError::operation(
            "COMMIT_NOT_FOUND",
            format!("GitHub could not compare the installed commit for Skill {name}"),
        ),
        RemoteComparisonOutcome::RateLimited {
            retry_after_seconds,
            ..
        } => CommandError::operation(
            "RATE_LIMITED",
            retry_after_seconds.map_or_else(
                || "GitHub rate limited the Skill update".to_owned(),
                |seconds| {
                    format!("GitHub rate limited the Skill update. Retry after {seconds} seconds")
                },
            ),
        ),
        RemoteComparisonOutcome::ProviderFailure { status } => CommandError::operation(
            "SERVICE_UNAVAILABLE",
            status.map_or_else(
                || "GitHub comparison failed".to_owned(),
                |status| format!("GitHub comparison returned HTTP {status}"),
            ),
        ),
        RemoteComparisonOutcome::RequestFailure { code, message } => {
            CommandError::operation(code, message)
        }
        RemoteComparisonOutcome::Ready { .. } => CommandError::operation(
            "INVALID_RESPONSE",
            "GitHub returned an impossible update relation",
        ),
    }
}

impl LocalHost {
    fn report_outdated_view(
        &self,
        view: &SkillView,
        scope: InstallScope,
        platform: CommandPlatform,
    ) -> Vec<Line> {
        let name = &view.name;
        match (&view.skill.source, &view.skill.source_status) {
            (
                LockedSource::Remote {
                    source, commit_sha, ..
                },
                skilld_core::SourceStatus::Verified { artifact_id, .. },
            ) => {
                let state = skilld_core::RemoteSelector::parse(source)
                    .map_err(CommandError::remote)
                    .and_then(|selector| {
                        self.remote_provider()?
                            .source_state(&selector, artifact_id, commit_sha)
                            .map_err(CommandError::remote)
                    });
                match state {
                    Ok(RemoteSourceState::Current) => {
                        vec![Line::record(
                            Marker::Success,
                            format!("Current Skill {name}."),
                            name,
                            Some("current".to_owned()),
                            Vec::new(),
                        )]
                    }
                    Ok(RemoteSourceState::Stale { .. }) => {
                        let mut argv =
                            vec!["skilld".to_owned(), "update".to_owned(), name.to_owned()];
                        if scope == InstallScope::Global {
                            argv.push("--global".to_owned());
                        }
                        let update = shell_command(&argv, platform);
                        vec![Line::record(
                            Marker::Warn,
                            format!("Outdated Skill {name}. Run {update}."),
                            name,
                            Some("outdated".to_owned()),
                            vec![Detail::command("update", update)],
                        )]
                    }
                    Err(error) => {
                        let message = screen_message(&error.message);
                        vec![Line::record(
                            Marker::Error,
                            format!("Source state unavailable for Skill {name}: {message}."),
                            name,
                            Some("source unavailable".to_owned()),
                            vec![Detail::plain("error", message)],
                        )]
                    }
                }
            }
            (LockedSource::Remote { source, .. }, skilld_core::SourceStatus::Unverified { .. }) => {
                let agents = view
                    .skill
                    .targets
                    .iter()
                    .map(|locked| locked.agent)
                    .collect::<Vec<_>>();
                let install = outdated::install_command(
                    source,
                    true,
                    scope == InstallScope::Global,
                    &agents,
                    platform,
                );
                vec![Line::record(
                    Marker::Warn,
                    format!("Unverified Skill {name}. Run {install} to update it."),
                    name,
                    Some("unverified".to_owned()),
                    vec![Detail::command("install", install)],
                )]
            }
            (LockedSource::BundledSkilld, _) => vec![Line::record(
                Marker::Note,
                format!("skilld-maintained Skill {name}."),
                name,
                Some("skilld-maintained".to_owned()),
                Vec::new(),
            )],
            _ => vec![Line::record(
                Marker::Note,
                format!("Local Skill {name}."),
                name,
                Some("local".to_owned()),
                Vec::new(),
            )],
        }
    }

    fn search_candidate(
        &self,
        name: &str,
    ) -> Result<Option<outdated::SkillCandidate>, CommandError> {
        let results = self
            .remote_provider()?
            .search(name, 5)
            .map_err(CommandError::remote)?;
        let Some(result) = results.items.into_iter().find(|result| result.name == name) else {
            return Ok(None);
        };
        let selector = result.selector().map_err(CommandError::remote)?;
        Ok(Some(outdated::SkillCandidate {
            selector: selector.canonical(),
            stargazer_count: result.stargazer_count,
        }))
    }
}
struct StagedRemote {
    _directory: tempfile::TempDir,
    skill: PathBuf,
}

impl StagedRemote {
    fn path(&self) -> &Path {
        &self.skill
    }
}

/// Stage a remote Skill under its source identity name.
///
/// The folder name is the name the store installs. It comes from the
/// attested source, never from the SKILL.md frontmatter.
fn materialize_remote(prepared: &PreparedRemoteSkill) -> Result<StagedRemote, CommandError> {
    materialize_remote_as(prepared, None).map(|(staged, _)| staged)
}

pub(crate) fn materialize_remote_as(
    prepared: &PreparedRemoteSkill,
    rename: Option<&skilld_core::SkillName>,
) -> Result<(StagedRemote, Option<String>), CommandError> {
    let original = prepared.skill_name().map_err(CommandError::remote)?;
    let (name, source_name) = match rename {
        Some(target) if target != &original => (target.clone(), Some(original.as_str().to_owned())),
        _ => (original, None),
    };
    let (_, files) = skilld_core::prepare_unverified_files(prepared.files.clone())
        .map_err(CommandError::remote)?;
    let directory = tempfile::Builder::new()
        .prefix("skilld-remote-")
        .tempdir()
        .map_err(|error| CommandError::filesystem(format!("cannot stage the Skill: {error}")))?;
    let skill = directory.path().join(name.as_str());
    fs::create_dir(&skill)
        .map_err(|error| CommandError::filesystem(format!("cannot stage the Skill: {error}")))?;
    for file in files {
        let path = skill.join(&file.path);
        let parent = path
            .parent()
            .ok_or_else(|| CommandError::filesystem("cannot resolve a staged Skill file parent"))?;
        fs::create_dir_all(parent).map_err(|error| {
            CommandError::filesystem(format!("cannot stage a Skill directory: {error}"))
        })?;
        let bytes = if source_name.is_some() && file.path == "SKILL.md" {
            let text = String::from_utf8(file.bytes)
                .map_err(|_| CommandError::input("SKILL.md must be valid UTF-8 to rename"))?;
            rewrite_skill_frontmatter_name(&text, name.as_str()).into_bytes()
        } else {
            file.bytes
        };
        let mut destination = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| {
                CommandError::filesystem(format!("cannot stage a Skill file: {error}"))
            })?;
        destination.write_all(&bytes).map_err(|error| {
            CommandError::filesystem(format!("cannot write a staged Skill file: {error}"))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(file.mode)).map_err(|error| {
                CommandError::filesystem(format!("cannot set a staged Skill mode: {error}"))
            })?;
        }
    }
    Ok((
        StagedRemote {
            _directory: directory,
            skill,
        },
        source_name,
    ))
}

fn stage_local_renamed(
    source: &Path,
    rename: &skilld_core::SkillName,
) -> Result<StagedRemote, CommandError> {
    let directory = tempfile::Builder::new()
        .prefix("skilld-rename-")
        .tempdir()
        .map_err(|error| CommandError::filesystem(format!("cannot stage the Skill: {error}")))?;
    let skill = directory.path().join(rename.as_str());
    copy_dir_for_rename(source, &skill, true, rename.as_str())?;
    Ok(StagedRemote {
        _directory: directory,
        skill,
    })
}

fn copy_dir_for_rename(
    source: &Path,
    destination: &Path,
    is_root: bool,
    new_name: &str,
) -> Result<(), CommandError> {
    fs::create_dir_all(destination)
        .map_err(|error| CommandError::filesystem(format!("cannot stage the Skill: {error}")))?;
    for entry in fs::read_dir(source)
        .map_err(|error| CommandError::filesystem(format!("cannot read the Skill: {error}")))?
    {
        let entry = entry
            .map_err(|error| CommandError::filesystem(format!("cannot read the Skill: {error}")))?;
        let file_name = entry.file_name();
        if file_name == ".git" {
            continue;
        }
        let from = entry.path();
        let to = destination.join(&file_name);
        let meta = fs::symlink_metadata(&from).map_err(|error| {
            CommandError::filesystem(format!("cannot inspect a Skill entry: {error}"))
        })?;
        if meta.file_type().is_symlink() {
            return Err(CommandError::input(
                "local Skills with symlinks cannot be renamed",
            ));
        }
        if meta.is_dir() {
            copy_dir_for_rename(&from, &to, false, new_name)?;
        } else if meta.is_file() {
            let bytes = fs::read(&from).map_err(|error| {
                CommandError::filesystem(format!("cannot read a Skill file: {error}"))
            })?;
            let bytes = if is_root && file_name == "SKILL.md" {
                let text = String::from_utf8(bytes)
                    .map_err(|_| CommandError::input("SKILL.md must be valid UTF-8 to rename"))?;
                rewrite_skill_frontmatter_name(&text, new_name).into_bytes()
            } else {
                bytes
            };
            fs::write(&to, bytes).map_err(|error| {
                CommandError::filesystem(format!("cannot write a staged Skill file: {error}"))
            })?;
            #[cfg(unix)]
            {
                fs::set_permissions(&to, meta.permissions()).map_err(|error| {
                    CommandError::filesystem(format!("cannot set staged permissions: {error}"))
                })?;
            }
        }
    }
    Ok(())
}

pub(crate) fn rehash_source_status(
    status: skilld_core::SourceStatus,
    store: &LocalStore,
    staged_dir: &Path,
) -> Result<skilld_core::SourceStatus, CommandError> {
    let installed_sha256 = store
        .source_digest(staged_dir)
        .map_err(CommandError::store)?;
    Ok(match status {
        skilld_core::SourceStatus::Verified {
            artifact_id,
            content_sha256,
            attestation_key_id,
            ..
        } => skilld_core::SourceStatus::Verified {
            artifact_id,
            content_sha256,
            installed_sha256,
            attestation_key_id,
        },
        skilld_core::SourceStatus::Unverified { content_sha256, .. } => {
            skilld_core::SourceStatus::Unverified {
                content_sha256,
                installed_sha256,
            }
        }
        skilld_core::SourceStatus::Local { .. } => skilld_core::SourceStatus::Local {
            content_sha256: installed_sha256,
        },
    })
}

fn path_present_on_disk(path: &Path) -> Result<bool, CommandError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CommandError::filesystem(format!(
            "cannot inspect {}: {error}",
            path.display()
        ))),
    }
}

fn skill_disk_status(
    store: &LocalStore,
    skill_name: &skilld_core::SkillName,
    view: &SkillView,
    known: &[ResolvedTarget],
    ok_label: &'static str,
) -> Result<&'static str, CommandError> {
    match store.verify_content(skill_name, known) {
        Ok(_) => {
            if !path_present_on_disk(&view.canonical_path)? {
                return Ok("missing");
            }
            for target in &view.skill.targets {
                if let Some(resolved) = known.iter().find(|r| r.agent == target.agent)
                    && !path_present_on_disk(&resolved.root.join(&view.name))?
                {
                    return Ok("missing");
                }
            }
            Ok(ok_label)
        }
        Err(StoreError::Conflict(_)) => Ok("modified"),
        Err(StoreError::NotFound(_)) => Ok("missing"),
        Err(error) => Err(CommandError::store(error)),
    }
}

/// Rewrite the YAML frontmatter `name` field of a SKILL.md document.
pub fn rewrite_skill_frontmatter_name(content: &str, new_name: &str) -> String {
    let (bom, rest) = match content.strip_prefix('\u{feff}') {
        Some(stripped) => ("\u{feff}", stripped),
        None => ("", content),
    };
    let eol = if rest.contains("\r\n") { "\r\n" } else { "\n" };
    let Some(first_newline) = rest.find('\n') else {
        return content.to_owned();
    };
    let open_line = &rest[..first_newline];
    if open_line.trim_end_matches(['\r', ' ', '\t']) != "---" {
        return content.to_owned();
    }
    let after_open = &rest[first_newline + 1..];
    let mut offset = 0;
    let mut closing = None;
    for segment in after_open.split_inclusive('\n') {
        let trimmed = segment.trim_end_matches(['\r', '\n', ' ', '\t']);
        if trimmed == "---" || trimmed == "..." {
            let line_eol = if segment.ends_with("\r\n") {
                "\r\n"
            } else if segment.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            closing = Some((offset, offset + segment.len(), line_eol));
            break;
        }
        offset += segment.len();
    }
    let Some((close_start, close_end, close_eol)) = closing else {
        return content.to_owned();
    };
    let frontmatter = &after_open[..close_start];
    let tail = &after_open[close_end..];
    let mut out = String::with_capacity(content.len() + new_name.len() + 8);
    out.push_str(bom);
    out.push_str("---");
    out.push_str(eol);
    let mut replaced = false;
    let mut in_name_continuation = false;
    let mut skipped_continuation_line = false;
    let mut pending_blanks: Vec<&str> = Vec::new();
    for line in frontmatter.split_inclusive('\n') {
        if in_name_continuation {
            if line.starts_with(' ') || line.starts_with('\t') {
                pending_blanks.clear();
                skipped_continuation_line = true;
                continue;
            }
            if line.trim().is_empty() {
                pending_blanks.push(line);
                continue;
            }
            for blank in pending_blanks.drain(..) {
                out.push_str(blank);
            }
            in_name_continuation = false;
        }
        let stripped = line.trim_end_matches(['\r', '\n']);
        let is_name_key = stripped == "name:"
            || stripped.starts_with("name: ")
            || stripped.starts_with("name:\t");
        if !replaced && is_name_key {
            out.push_str("name: ");
            out.push_str(new_name);
            out.push_str(if line.ends_with("\r\n") { "\r\n" } else { "\n" });
            replaced = true;
            in_name_continuation = true;
        } else {
            out.push_str(line);
        }
    }
    if !skipped_continuation_line {
        for blank in pending_blanks {
            out.push_str(blank);
        }
    }
    if !replaced {
        out.push_str("name: ");
        out.push_str(new_name);
        out.push_str(eol);
    }
    out.push_str("---");
    out.push_str(close_eol);
    out.push_str(tail);
    out
}

fn selected_names(
    store: &LocalStore,
    known: &[ResolvedTarget],
    requested: Option<&str>,
) -> Result<Vec<String>, CommandError> {
    if let Some(name) = requested {
        skilld_core::SkillName::parse(name.to_owned()).map_err(CommandError::domain)?;
        Ok(vec![name.to_owned()])
    } else {
        store.list(known).map_err(CommandError::store)
    }
}

fn source_matches_filter(source: &LockedSource, filter: &str) -> bool {
    let filter = filter.trim().trim_end_matches('/');
    if filter.is_empty() {
        return false;
    }
    match source {
        LockedSource::Remote { source, .. } => {
            if source.eq_ignore_ascii_case(filter) {
                return true;
            }
            if let Ok(selector) = skilld_core::RemoteSelector::parse(source) {
                let repo_slug = format!(
                    "{}/{}",
                    selector.source().owner,
                    selector.source().repository
                );
                let normalized = filter
                    .strip_prefix("https://github.com/")
                    .or_else(|| filter.strip_prefix("http://github.com/"))
                    .or_else(|| filter.strip_prefix("github:"))
                    .or_else(|| filter.strip_prefix("gh:"))
                    .or_else(|| filter.strip_prefix("skilld:"))
                    .unwrap_or(filter)
                    .trim_end_matches(".git");
                return repo_slug.eq_ignore_ascii_case(normalized)
                    || selector
                        .canonical()
                        .eq_ignore_ascii_case(&format!("github:{normalized}"))
                    || selector
                        .canonical()
                        .eq_ignore_ascii_case(&format!("skilld:{normalized}"));
            }
            false
        }
        LockedSource::Local { path } => path == filter,
        LockedSource::BundledSkilld => filter.eq_ignore_ascii_case("skilld"),
    }
}

fn validate_update_selection(items: &[UpdatePlanItem]) -> Result<(), CommandError> {
    if items.is_empty() {
        return Err(CommandError::usage(
            "INVALID_SELECTION",
            "Select at least one Skill",
        ));
    }
    let mut unique = BTreeSet::new();
    for item in items {
        if !unique.insert(item.name()) {
            return Err(CommandError::usage(
                "INVALID_SELECTION",
                "Select each Skill once",
            ));
        }
    }
    for item in items {
        if !matches!(item.relation(), UpdateRelation::Available { .. }) {
            return Err(CommandError::usage(
                "INVALID_SELECTION",
                "Select only Skills with available updates",
            ));
        }
    }
    Ok(())
}

fn stale_update_plan(name: &str) -> CommandError {
    CommandError::operation(
        "STALE_UPDATE_PLAN",
        format!("Skill {name} changed after review. Review its commits again"),
    )
}

fn unavailable_update(
    locked_commit_sha: CommitSha,
    latest_commit: UpdateLatestCommit,
    code: impl Into<String>,
    message: impl Into<String>,
) -> UpdateRelation {
    UpdateRelation::Unavailable {
        locked_commit_sha,
        latest_commit,
        failure: UpdateFailure::new(code, message),
    }
}

fn update_model_error(error: UpdateModelError) -> CommandError {
    CommandError::operation("INVALID_LOCKFILE", error.to_string())
}

fn detects_environment(agent: AgentTargetId, environment: &DetectionEnvironment) -> bool {
    match agent {
        AgentTargetId::ClaudeCode => [
            "CLAUDE_CODE",
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CONFIG_DIR",
        ]
        .iter()
        .any(|name| environment.has(name)),
        AgentTargetId::Cursor => ["CURSOR_SESSION", "CURSOR_TRACE_ID"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Windsurf => environment.has("WINDSURF_SESSION"),
        AgentTargetId::Cline => ["CLINE_TASK_ID", "CLINE_ACTIVE"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Codex => false,
        AgentTargetId::GithubCopilot => environment.has("COPILOT_RUN_APP"),
        AgentTargetId::GeminiCli => environment.has("GEMINI_CLI"),
        AgentTargetId::Goose => ["GOOSE_SESSION", "AGENT_SESSION_ID"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Amp => environment.has("AMP_SESSION"),
        AgentTargetId::Opencode => ["OPENCODE_SESSION", "OPENCODE_SESSION_ID"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Roo => environment.has("ROO_SESSION"),
        AgentTargetId::Antigravity => environment.has("ANTIGRAVITY_CLI_ALIAS"),
        AgentTargetId::Openclaw => ["OPENCLAW_SHELL", "OPENCLAW_CLI", "OPENCLAW_STATE_DIR"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Hermes => ["HERMES_AGENT", "HERMES_SESSION_ID", "HERMES_HOME"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Kiro => ["KIRO_HOME", "AGENT_CONTEXT_OUT"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Kilo => ["KILO_RUN_ID", "KILO_PID"]
            .iter()
            .any(|name| environment.has(name)),
        AgentTargetId::Droid => false,
        AgentTargetId::Trae => false,
        AgentTargetId::Zed => environment.has("ZED_TERM"),
        AgentTargetId::AiderDesk
        | AgentTargetId::AntigravityCli
        | AgentTargetId::Astrbot
        | AgentTargetId::Augment
        | AgentTargetId::Bob
        | AgentTargetId::CodeartsAgent
        | AgentTargetId::Codebuddy
        | AgentTargetId::Codemaker
        | AgentTargetId::Codestudio
        | AgentTargetId::CommandCode
        | AgentTargetId::Continue
        | AgentTargetId::Cortex
        | AgentTargetId::Crush
        | AgentTargetId::Deepagents
        | AgentTargetId::Devin
        | AgentTargetId::Dexto
        | AgentTargetId::Firebender
        | AgentTargetId::Forgecode
        | AgentTargetId::Fx
        | AgentTargetId::InferenceSh
        | AgentTargetId::Jazz
        | AgentTargetId::Junie
        | AgentTargetId::IflowCli
        | AgentTargetId::Kimchi
        | AgentTargetId::KimiCodeCli
        | AgentTargetId::Kode
        | AgentTargetId::Lingma
        | AgentTargetId::Loaf
        | AgentTargetId::Mcpjam
        | AgentTargetId::MinimaxCode
        | AgentTargetId::Moxby
        | AgentTargetId::Mux
        | AgentTargetId::Openhands
        | AgentTargetId::Ona
        | AgentTargetId::Pi
        | AgentTargetId::PositAssistant
        | AgentTargetId::Qoder
        | AgentTargetId::QoderCn
        | AgentTargetId::QwenCode
        | AgentTargetId::Replit
        | AgentTargetId::Reasonix
        | AgentTargetId::Rovodev
        | AgentTargetId::SarvamCode
        | AgentTargetId::TabnineCli
        | AgentTargetId::Terramind
        | AgentTargetId::Tinycloud
        | AgentTargetId::TraeCn
        | AgentTargetId::Warp
        | AgentTargetId::Zcode
        | AgentTargetId::Zencoder
        | AgentTargetId::Zenflow
        | AgentTargetId::Neovate
        | AgentTargetId::Pochi
        | AgentTargetId::Adal
        | AgentTargetId::AutohandCode
        | AgentTargetId::Eve
        | AgentTargetId::Grok
        | AgentTargetId::MistralVibe
        | AgentTargetId::Promptscript
        | AgentTargetId::Universal => false,
    }
}

fn package_json_has_dependency(root: &Path, dependency: &str) -> bool {
    let Ok(bytes) = fs::read(root.join("package.json")) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    value
        .get("dependencies")
        .and_then(|deps| deps.get(dependency))
        .is_some()
        || value
            .get("devDependencies")
            .and_then(|deps| deps.get(dependency))
            .is_some()
}

fn detects_project(agent: AgentTargetId, root: &Path) -> bool {
    let exists = |path: &str| root.join(path).exists();
    match agent {
        AgentTargetId::ClaudeCode => exists(".claude"),
        AgentTargetId::Cursor => exists(".cursor") || exists(".cursorrules"),
        AgentTargetId::Windsurf => exists(".windsurf") || exists(".windsurfrules"),
        AgentTargetId::Cline => exists(".cline"),
        AgentTargetId::Codex => {
            exists(".codex")
                || exists("AGENTS.md")
                || exists("AGENTS.override.md")
                || exists(".agents/skills")
        }
        AgentTargetId::GithubCopilot => {
            exists(".github/copilot-instructions.md")
                || exists(".github/skills")
                || exists("AGENTS.md")
                || exists(".github/instructions")
        }
        AgentTargetId::GeminiCli => exists(".gemini"),
        AgentTargetId::Goose => exists(".goose"),
        AgentTargetId::Amp => exists(".agents/AGENTS.md"),
        AgentTargetId::Opencode => exists(".opencode"),
        AgentTargetId::Roo => exists(".roo"),
        AgentTargetId::Antigravity => exists(".agent"),
        AgentTargetId::Openclaw => exists(".openclaw"),
        AgentTargetId::Hermes => exists(".hermes"),
        AgentTargetId::Kiro => exists(".kiro"),
        AgentTargetId::Kilo => exists(".kilo"),
        AgentTargetId::Droid => exists(".factory"),
        AgentTargetId::Trae => exists(".trae"),
        AgentTargetId::Zed => exists(".zed"),
        // The skills CLI reads these markers from the working directory.
        // Every other new target needs its own skills directory.
        AgentTargetId::Codebuddy => exists(".codebuddy"),
        AgentTargetId::Continue => exists(".continue"),
        AgentTargetId::Jazz => exists(".jazz"),
        AgentTargetId::Eve => exists("agent") && package_json_has_dependency(root, "eve"),
        AgentTargetId::AiderDesk
        | AgentTargetId::AntigravityCli
        | AgentTargetId::Astrbot
        | AgentTargetId::Augment
        | AgentTargetId::Bob
        | AgentTargetId::CodeartsAgent
        | AgentTargetId::Codemaker
        | AgentTargetId::Codestudio
        | AgentTargetId::CommandCode
        | AgentTargetId::Cortex
        | AgentTargetId::Crush
        | AgentTargetId::Deepagents
        | AgentTargetId::Devin
        | AgentTargetId::Dexto
        | AgentTargetId::Firebender
        | AgentTargetId::Forgecode
        | AgentTargetId::Fx
        | AgentTargetId::InferenceSh
        | AgentTargetId::Junie
        | AgentTargetId::IflowCli
        | AgentTargetId::Kimchi
        | AgentTargetId::KimiCodeCli
        | AgentTargetId::Kode
        | AgentTargetId::Lingma
        | AgentTargetId::Loaf
        | AgentTargetId::Mcpjam
        | AgentTargetId::MinimaxCode
        | AgentTargetId::Moxby
        | AgentTargetId::Mux
        | AgentTargetId::Openhands
        | AgentTargetId::Ona
        | AgentTargetId::Pi
        | AgentTargetId::PositAssistant
        | AgentTargetId::Promptscript
        | AgentTargetId::Qoder
        | AgentTargetId::QoderCn
        | AgentTargetId::QwenCode
        | AgentTargetId::Replit
        | AgentTargetId::Reasonix
        | AgentTargetId::Rovodev
        | AgentTargetId::SarvamCode
        | AgentTargetId::TabnineCli
        | AgentTargetId::Terramind
        | AgentTargetId::Tinycloud
        | AgentTargetId::TraeCn
        | AgentTargetId::Warp
        | AgentTargetId::Zcode
        | AgentTargetId::Zencoder
        | AgentTargetId::Zenflow
        | AgentTargetId::Neovate
        | AgentTargetId::Pochi
        | AgentTargetId::Adal
        | AgentTargetId::AutohandCode
        | AgentTargetId::Grok
        | AgentTargetId::MistralVibe
        | AgentTargetId::Universal => false,
    }
}

fn detects_installed(agent: AgentTargetId, roots: &TargetRoots) -> bool {
    let home = |path: &str| roots.home.join(path).exists();
    match agent {
        AgentTargetId::ClaudeCode => roots.claude_home.exists(),
        AgentTargetId::Cursor => roots.home.join(".cursor").exists(),
        AgentTargetId::Windsurf => roots.home.join(".codeium/windsurf").exists(),
        AgentTargetId::Cline => roots.home.join(".cline").exists(),
        AgentTargetId::Codex => roots.home.join(".codex").exists(),
        AgentTargetId::GithubCopilot => {
            roots.home.join(".copilot").exists() || has_copilot_extension(&roots.home)
        }
        AgentTargetId::GeminiCli => roots.home.join(".gemini").exists(),
        AgentTargetId::Goose => roots.config_home.join("goose").exists(),
        AgentTargetId::Amp => roots.config_home.join("amp").exists(),
        AgentTargetId::Opencode => roots.config_home.join("opencode").exists(),
        AgentTargetId::Roo => roots.home.join(".roo").exists(),
        AgentTargetId::Antigravity => roots.home.join(".gemini/antigravity").exists(),
        AgentTargetId::Openclaw => roots.openclaw_home.exists(),
        AgentTargetId::Hermes => roots.hermes_home.exists(),
        AgentTargetId::Kiro => roots.kiro_home.exists(),
        AgentTargetId::Kilo => roots.home.join(".kilo").exists(),
        AgentTargetId::Droid => roots.home.join(".factory").exists(),
        AgentTargetId::Trae => roots.home.join(".trae").exists(),
        AgentTargetId::Zed => roots.config_home.join("zed").exists(),
        // These markers match detectInstalled in vercel-labs/skills src/agents.ts.
        // Explicit-only targets return false, and detection skips them anyway.
        AgentTargetId::AiderDesk => home(".aider-desk"),
        AgentTargetId::Astrbot => home(".astrbot"),
        AgentTargetId::Augment => home(".augment"),
        AgentTargetId::Bob => home(".bob"),
        AgentTargetId::CodeartsAgent => home(".codeartsdoer"),
        AgentTargetId::Codebuddy => home(".codebuddy"),
        AgentTargetId::Codemaker => home(".codemaker"),
        AgentTargetId::Codestudio => home(".codestudio"),
        AgentTargetId::CommandCode => home(".commandcode"),
        AgentTargetId::Continue => home(".continue"),
        AgentTargetId::Cortex => home(".snowflake/cortex"),
        AgentTargetId::Crush => home(".config/crush"),
        AgentTargetId::Devin => roots.config_home.join("devin").exists(),
        AgentTargetId::Forgecode => home(".forge"),
        AgentTargetId::InferenceSh => home(".inferencesh"),
        AgentTargetId::Jazz => home(".jazz"),
        AgentTargetId::Junie => home(".junie"),
        AgentTargetId::IflowCli => home(".iflow"),
        AgentTargetId::Kimchi => home(".config/kimchi"),
        AgentTargetId::Kode => home(".kode"),
        AgentTargetId::Lingma => home(".lingma"),
        AgentTargetId::Mcpjam => home(".mcpjam"),
        AgentTargetId::MinimaxCode => home(".minimax"),
        AgentTargetId::Moxby => home(".moxby"),
        AgentTargetId::Mux => home(".mux"),
        AgentTargetId::Openhands => home(".openhands"),
        AgentTargetId::Ona => home(".ona"),
        AgentTargetId::PositAssistant => home(".posit/assistant") || home(".positai"),
        AgentTargetId::Qoder => home(".qoder"),
        AgentTargetId::QwenCode => home(".qwen"),
        AgentTargetId::Reasonix => home(".reasonix"),
        AgentTargetId::Rovodev => home(".rovodev"),
        AgentTargetId::TabnineCli => home(".tabnine"),
        AgentTargetId::Terramind => home(".terramind"),
        AgentTargetId::Tinycloud => home(".tinycloud"),
        AgentTargetId::Zcode => home(".zcode"),
        AgentTargetId::Zencoder => home(".zencoder"),
        AgentTargetId::Neovate => home(".neovate"),
        AgentTargetId::Pochi => home(".pochi"),
        AgentTargetId::Adal => home(".adal"),
        AgentTargetId::AutohandCode => home(".autohand"),
        AgentTargetId::Grok => home(".grok"),
        AgentTargetId::MistralVibe => home(".vibe"),
        AgentTargetId::AntigravityCli
        | AgentTargetId::Deepagents
        | AgentTargetId::Dexto
        | AgentTargetId::Eve
        | AgentTargetId::Firebender
        | AgentTargetId::Fx
        | AgentTargetId::KimiCodeCli
        | AgentTargetId::Loaf
        | AgentTargetId::Pi
        | AgentTargetId::Promptscript
        | AgentTargetId::QoderCn
        | AgentTargetId::Replit
        | AgentTargetId::SarvamCode
        | AgentTargetId::TraeCn
        | AgentTargetId::Universal
        | AgentTargetId::Warp
        | AgentTargetId::Zenflow => false,
    }
}

fn global_target_root(path: GlobalTargetPath, roots: &TargetRoots) -> PathBuf {
    match path {
        GlobalTargetPath::Home(path) => roots.home.join(path),
        GlobalTargetPath::ConfigHome(path) => roots.config_home.join(path),
        GlobalTargetPath::ClaudeHome(path) => roots.claude_home.join(path),
        GlobalTargetPath::OpenclawHome(path) => roots.openclaw_home.join(path),
        GlobalTargetPath::HermesHome(path) => roots.hermes_home.join(path),
        GlobalTargetPath::KiroHome(path) => roots.kiro_home.join(path),
    }
}

fn has_copilot_extension(home: &Path) -> bool {
    [
        home.join(".vscode/extensions"),
        home.join(".vscode-server/extensions"),
        home.join(".cursor/extensions"),
    ]
    .iter()
    .any(|directory| {
        fs::read_dir(directory).is_ok_and(|entries| {
            // One unreadable extension entry cannot prove Copilot is absent or present.
            entries.filter_map(Result::ok).any(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with("github.copilot-"))
            })
        })
    })
}

fn absolute(path: &Path) -> Result<PathBuf, CommandError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|current| current.join(path))
        .map_err(|error| CommandError::filesystem(error.to_string()))
}

pub fn command_names() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_help_names_exactly_the_commands_that_answer_in_json() {
        let json_commands: &[(&str, &[&str])] = &[
            ("agents", &["agents"]),
            ("doctor", &["doctor"]),
            ("sync", &["sync"]),
            ("search", &["search", "vue"]),
            ("run", &["run", "a/b/c"]),
            ("install", &["install", "a/b/c"]),
            ("add", &["add", "a/b"]),
            ("list", &["list"]),
            ("remove", &["remove", "vue"]),
            ("verify", &["verify"]),
            ("update --check", &["update", "--check"]),
            ("view with a registry ref", &["view", "a/b/c"]),
            ("browse", &["browse"]),
            ("trending", &["trending"]),
            ("tracks", &["tracks"]),
            ("index", &["index", "a/b"]),
            ("curators", &["curators"]),
            ("account", &["account"]),
            ("like", &["like", "a/b/c"]),
            ("unlike", &["unlike", "a/b/c"]),
            ("likes", &["likes"]),
            ("watch", &["watch", "a/b"]),
            ("unwatch", &["unwatch", "a/b"]),
            ("watches", &["watches"]),
            ("changes", &["changes"]),
            ("stars", &["stars"]),
            (
                "collection",
                &["collection", "create", "stack", "--title", "Stack"],
            ),
            ("tokens", &["tokens"]),
        ];
        let text_commands: &[&[&str]] = &[
            &["view", "vue"],
            &["update"],
            &["outdated"],
            &["auth", "status"],
            &["config", "list"],
        ];
        let named = |phrase: &str| {
            JSON_COMMANDS_HELP
                .split([',', '.'])
                .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
                .any(|part| {
                    part == phrase
                        || part.ends_with(&format!(" {phrase}"))
                        || part == format!("and {phrase}")
                })
        };
        let parse = |argv: &[&str]| {
            Cli::try_parse_from(std::iter::once("skilld").chain(argv.iter().copied()))
                .unwrap_or_else(|error| panic!("{argv:?}: {error}"))
                .command
        };
        for (phrase, argv) in json_commands {
            assert!(supports_json(&parse(argv)), "{argv:?} must answer in JSON");
            assert!(named(phrase), "help must name {phrase}");
        }
        for argv in text_commands {
            assert!(!supports_json(&parse(argv)), "{argv:?} must answer in text");
            // view and update answer in JSON in one form, so the help names them.
            if !matches!(argv[0], "view" | "update") {
                assert!(!named(argv[0]), "help must not name {}", argv[0]);
            }
        }
    }

    /// Every visible command and argument says what it is in --help.
    #[test]
    fn help_describes_every_command_and_argument() {
        fn blanks(command: &clap::Command, path: &str, found: &mut Vec<String>) {
            if command.get_about().is_none() && command.get_long_about().is_none() {
                found.push(path.to_owned());
            }
            for argument in command.get_arguments() {
                let id = argument.get_id().as_str();
                if argument.is_hide_set() || id == "help" || id == "version" {
                    continue;
                }
                if argument.get_help().is_none() && argument.get_long_help().is_none() {
                    found.push(format!("{path} {id}"));
                }
            }
            for subcommand in command.get_subcommands().filter(|c| !c.is_hide_set()) {
                blanks(
                    subcommand,
                    &format!("{path} {}", subcommand.get_name()),
                    found,
                );
            }
        }
        let mut found = Vec::new();
        blanks(&Cli::command(), "skilld", &mut found);
        assert!(found.is_empty(), "help without a description: {found:?}");
    }

    struct RecordingHost;

    impl Host for RecordingHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            source: InstallSource,
            scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            assert_eq!(source, InstallSource::BundledSkilld);
            assert_eq!(scope, InstallScope::Global);
            Ok(bundled_skilld())
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            assert_eq!(
                request.operation,
                InstallOperation::Install(InstallSource::BundledSkilld)
            );
            assert_eq!(request.scope, InstallScope::Global);
            assert_eq!(request.targets, [AgentTargetId::Codex]);
            Ok(vec![bundled_skilld()])
        }
    }

    fn bundled_skilld() -> InstalledSkill {
        InstalledSkill {
            target_paths: Vec::new(),
            name: "skilld".to_owned(),
            source: LockedSource::BundledSkilld,
            source_status: "local",
            page_url: None,
            external_references: vec![],
            name_warning: None,
            renamed_from: None,
        }
    }

    /// Lists two Skills for any multi-skill ref and records every install.
    struct ListingHost {
        installs: std::sync::Mutex<Vec<InstallRequest>>,
        empty: bool,
    }

    impl ListingHost {
        fn new() -> Self {
            Self {
                installs: std::sync::Mutex::new(vec![]),
                empty: false,
            }
        }

        fn requests(&self) -> Vec<InstallRequest> {
            self.installs.lock().unwrap().clone()
        }
    }

    impl Host for ListingHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            _source: InstallSource,
            _scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            unreachable!("add installs through install_request")
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            let InstallOperation::Install(InstallSource::Remote(source)) = &request.operation
            else {
                panic!("expected a hosted install: {:?}", request.operation);
            };
            let name = source.rsplit('/').next().unwrap().to_owned();
            let installed = InstalledSkill {
                target_paths: Vec::new(),
                name: name.clone(),
                source: LockedSource::Remote {
                    source: source.clone(),
                    commit_sha: "a".repeat(40),
                    skill_path: format!("skills/{name}"),
                },
                source_status: "verified",
                // skilld.dev names a page only for a Skill its registry holds.
                page_url: (name == "vue")
                    .then(|| "https://skilld.dev/gh/skilld-dev/skills/vue".to_owned()),
                external_references: vec![],
                name_warning: None,
                renamed_from: None,
            };
            self.installs.lock().unwrap().push(request);
            Ok(vec![installed])
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            let items = if self.empty {
                vec![]
            } else {
                vec![
                    skilld_core::ListedSkill {
                        name: "vue".to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: Some("Build Vue interfaces.".to_owned()),
                        origin: skilld_core::ListedOrigin::Registry { path: None },
                    },
                    skilld_core::ListedSkill {
                        name: "nuxt".to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry { path: None },
                    },
                ]
            };
            Ok(SkillListing {
                reference: reference.clone(),
                items,
            })
        }
    }

    fn run_plain(host: &impl Host, args: &[&str]) -> (u8, String, String) {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = run(args.iter().copied(), host, &mut stdout, &mut stderr);
        (
            result.exit_code,
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }

    #[test]
    fn run_prints_an_index_for_a_multi_skill_ref() {
        let host = ListingHost::new();
        let (exit, stdout, stderr) = run_plain(&host, &["skilld", "run", "@harlan-zw/nuxt"]);

        assert_eq!(exit, 0, "{stderr}");
        assert_eq!(
            stdout,
            "vue\tskilld-dev/skills\tBuild Vue interfaces.\tnpx skilld run skilld-dev/skills/vue\n\
             nuxt\tskilld-dev/skills\t\tnpx skilld run skilld-dev/skills/nuxt\n"
        );
        assert!(host.requests().is_empty(), "run must install nothing");
    }

    #[test]
    fn run_index_json_names_every_skill_and_its_run_command() {
        let host = ListingHost::new();
        let (exit, stdout, _) = run_plain(&host, &["skilld", "run", "skilld-dev/skills", "--json"]);

        assert_eq!(exit, 0);
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(json["command"], "run");
        assert_eq!(json["data"]["_tag"], "index");
        assert_eq!(json["data"]["kind"], "repository");
        assert_eq!(json["data"]["reference"], "skilld-dev/skills");
        assert_eq!(json["data"]["wroteSkillFiles"], false);
        assert_eq!(json["data"]["total"], 2);
        assert_eq!(
            json["data"]["items"][0]["selector"],
            "skilld-dev/skills/vue"
        );
        assert_eq!(
            json["data"]["items"][0]["runArgv"],
            serde_json::json!(["skilld", "run", "skilld-dev/skills/vue", "--json"])
        );
        assert_eq!(
            json["data"]["items"][1]["description"],
            serde_json::Value::Null
        );
        assert_eq!(
            json["data"]["addArgv"],
            serde_json::json!(["skilld", "add", "skilld-dev/skills"])
        );
    }

    #[test]
    fn run_rejects_file_direct_and_empty_listings_for_multi_skill_refs() {
        let host = ListingHost::new();
        let (exit, stdout, stderr) = run_plain(&host, &["skilld", "run", "@harlan-zw", "--direct"]);
        assert_eq!((exit, stdout.as_str()), (2, ""));
        assert!(stderr.starts_with("DIRECT_SOURCE_REQUIRED:"), "{stderr}");

        let (exit, _, stderr) = run_plain(
            &host,
            &["skilld", "run", "@harlan-zw", "--file", "references/api.md"],
        );
        assert_eq!(exit, 2);
        assert!(
            stderr.contains("--file, --revision, and --allow need one Skill source"),
            "{stderr}"
        );

        let empty = ListingHost {
            empty: true,
            ..ListingHost::new()
        };
        let (exit, stdout, stderr) = run_plain(&empty, &["skilld", "run", "skilld-dev/empty"]);
        assert_eq!((exit, stdout.as_str()), (1, ""));
        assert_eq!(
            stderr,
            "SOURCE_NOT_FOUND: No Skills were found for skilld-dev/empty.\n"
        );
    }

    #[test]
    fn add_installs_every_listed_skill_with_the_shared_install_flags() {
        let host = ListingHost::new();
        let (exit, stdout, stderr) = run_plain(
            &host,
            &[
                "skilld",
                "add",
                "skilld-dev/skills",
                "--all",
                "--global",
                "--agent",
                "codex",
                "--mode",
                "symlink",
            ],
        );

        assert_eq!(exit, 0, "{stderr}");
        assert_eq!(
            stdout,
            "Installed Skill vue.\nSource: https://github.com/skilld-dev/skills/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/skills/vue/SKILL.md\nSource status: verified\nCommit: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nSkill page: https://skilld.dev/gh/skilld-dev/skills/vue\nInstalled Skill nuxt.\nSource: https://github.com/skilld-dev/skills/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/skills/nuxt/SKILL.md\nSource status: verified\nCommit: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nskilld checked the source and file contents.\nRead the instructions before using each Skill.\n"
        );
        let requests = host.requests();
        assert_eq!(requests.len(), 2);
        for (request, selector) in requests
            .iter()
            .zip(["skilld-dev/skills/vue", "skilld-dev/skills/nuxt"])
        {
            assert_eq!(
                request.operation,
                InstallOperation::Install(InstallSource::Remote(selector.to_owned()))
            );
            assert_eq!(request.scope, InstallScope::Global);
            assert_eq!(request.targets, [AgentTargetId::Codex]);
            assert_eq!(request.mode, Some(InstallMode::Symlink));
        }
    }

    /// Lists two Skills and chooses only the Skills whose names it holds.
    struct ChoosingHost {
        inner: ListingHost,
        chosen: Vec<&'static str>,
    }

    impl Host for ChoosingHost {
        fn list(&self, scope: InstallScope) -> Result<Vec<String>, CommandError> {
            self.inner.list(scope)
        }

        fn install(
            &self,
            source: InstallSource,
            scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            self.inner.install(source, scope)
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            self.inner.install_request(request)
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            self.inner.list_skills(reference)
        }

        fn choose_skills(&self, listing: &SkillListing) -> Result<Vec<ListedSkill>, CommandError> {
            Ok(listing
                .items
                .iter()
                .filter(|item| self.chosen.contains(&item.name.as_str()))
                .cloned()
                .collect())
        }
    }

    #[test]
    fn add_installs_only_the_chosen_skills_and_all_skips_the_choice() {
        let host = ChoosingHost {
            inner: ListingHost::new(),
            chosen: vec!["nuxt"],
        };
        let (exit, stdout, stderr) = run_plain(&host, &["skilld", "add", "skilld-dev/skills"]);

        assert_eq!(exit, 0, "{stderr}");
        assert!(stdout.contains("Installed Skill nuxt."), "{stdout}");
        assert!(!stdout.contains("Installed Skill vue."), "{stdout}");
        assert_eq!(
            host.inner
                .requests()
                .into_iter()
                .map(|request| request.operation)
                .collect::<Vec<_>>(),
            [InstallOperation::Install(InstallSource::Remote(
                "skilld-dev/skills/nuxt".to_owned()
            ))]
        );

        let host = ChoosingHost {
            inner: ListingHost::new(),
            chosen: vec!["nuxt"],
        };
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);

        assert_eq!(exit, 0, "{stderr}");
        assert!(stdout.contains("Installed Skill vue."), "{stdout}");
        assert_eq!(host.inner.requests().len(), 2);
    }

    /// Lists one Skill with its GitHub path and rejects hosted delivery.
    struct UndeliverableHost {
        installs: std::sync::Mutex<Vec<InstallSource>>,
        code: &'static str,
    }

    impl Host for UndeliverableHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            _source: InstallSource,
            _scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            unreachable!("add installs through install_request")
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            let InstallOperation::Install(source) = request.operation else {
                unreachable!("add installs one source")
            };
            self.installs.lock().unwrap().push(source.clone());
            match source {
                InstallSource::Remote(_) => {
                    Err(CommandError::operation(self.code, "the Resolution failed"))
                }
                InstallSource::DirectRemote(source) => Ok(vec![InstalledSkill {
                    target_paths: Vec::new(),
                    name: "vue".to_owned(),
                    source: LockedSource::Remote {
                        source,
                        commit_sha: "a".repeat(40),
                        skill_path: "skills/vue".to_owned(),
                    },
                    source_status: "unverified",
                    page_url: None,
                    external_references: vec![],
                    name_warning: None,
                    renamed_from: None,
                }]),
                other => panic!("unexpected source: {other:?}"),
            }
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            Ok(SkillListing {
                reference: reference.clone(),
                items: vec![ListedSkill {
                    name: "vue".to_owned(),
                    owner: "skilld-dev".to_owned(),
                    repository: "skills".to_owned(),
                    description: None,
                    origin: skilld_core::ListedOrigin::Registry {
                        path: Some("skills/vue".to_owned()),
                    },
                }],
            })
        }

        fn list_direct_skills(
            &self,
            reference: &MultiSkillRef,
        ) -> Result<SkillListing, CommandError> {
            self.list_skills(reference)
        }
    }

    /// Lists two Skills and blocks the second one, the way a check result does.
    struct BlockedSkillHost {
        installs: std::sync::Mutex<Vec<InstallSource>>,
    }

    impl Host for BlockedSkillHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            _source: InstallSource,
            _scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            unreachable!("add installs through install_request")
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            let InstallOperation::Install(source) = request.operation else {
                unreachable!("add installs one source")
            };
            self.installs.lock().unwrap().push(source.clone());
            let InstallSource::Remote(selector) = &source else {
                panic!("expected a hosted install: {source:?}")
            };
            let name = selector.rsplit('/').next().unwrap().to_owned();
            if name == "blocked" {
                return Err(CommandError::operation(
                    "CHECK_BLOCKED",
                    "the Resolution was blocked by check results",
                ));
            }
            Ok(vec![InstalledSkill {
                target_paths: Vec::new(),
                name: name.clone(),
                source: LockedSource::Remote {
                    source: selector.clone(),
                    commit_sha: "a".repeat(40),
                    skill_path: format!("skills/{name}"),
                },
                source_status: "verified",
                page_url: None,
                external_references: vec![],
                name_warning: None,
                renamed_from: None,
            }])
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            Ok(SkillListing {
                reference: reference.clone(),
                items: ["blocked", "vue"]
                    .into_iter()
                    .map(|name| ListedSkill {
                        name: name.to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry { path: None },
                    })
                    .collect(),
            })
        }
    }

    /// Installs the first Skill, then reports the service rate limit.
    struct RateLimitedHost {
        installs: std::sync::Mutex<usize>,
    }

    impl Host for RateLimitedHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            _source: InstallSource,
            _scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            unreachable!("add installs through install_request")
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            let InstallOperation::Install(InstallSource::Remote(selector)) = &request.operation
            else {
                panic!("expected a hosted install: {:?}", request.operation)
            };
            let mut installs = self.installs.lock().unwrap();
            *installs += 1;
            if *installs > 1 {
                return Err(CommandError::operation(
                    "RATE_LIMITED",
                    "the Resolution failed. Retry in 25 minutes.",
                ));
            }
            let name = selector.rsplit('/').next().unwrap().to_owned();
            Ok(vec![InstalledSkill {
                target_paths: Vec::new(),
                name: name.clone(),
                source: LockedSource::Remote {
                    source: selector.clone(),
                    commit_sha: "a".repeat(40),
                    skill_path: format!("skills/{name}"),
                },
                source_status: "verified",
                page_url: None,
                external_references: vec![],
                name_warning: None,
                renamed_from: None,
            }])
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            Ok(SkillListing {
                reference: reference.clone(),
                items: ["one", "two", "three"]
                    .into_iter()
                    .map(|name| ListedSkill {
                        name: name.to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry { path: None },
                    })
                    .collect(),
            })
        }
    }

    #[test]
    fn add_stops_at_a_rate_limit_and_says_how_many_skills_are_left() {
        let host = RateLimitedHost {
            installs: std::sync::Mutex::new(0),
        };
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);

        assert_eq!((exit, stderr.as_str()), (1, ""));
        assert!(stdout.contains("Installed Skill one."), "{stdout}");
        assert!(
            stdout.contains("skilld installed 1 of 3 Skills from skilld-dev/skills."),
            "{stdout}"
        );
        assert!(
            stdout.contains("RATE_LIMITED: the Resolution failed. Retry in 25 minutes."),
            "{stdout}"
        );
        assert!(
            stdout.contains("skilld left 2 Skills for later."),
            "{stdout}"
        );
        // The third Skill is never attempted, so it spends none of the budget.
        assert_eq!(*host.installs.lock().unwrap(), 2);
    }

    #[test]
    fn add_installs_every_other_skill_when_one_is_blocked() {
        let host = BlockedSkillHost {
            installs: std::sync::Mutex::new(vec![]),
        };
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);

        assert_eq!((exit, stderr.as_str()), (1, ""));
        assert!(stdout.contains("Installed Skill vue."), "{stdout}");
        assert!(
            stdout.contains("skilld installed 1 of 2 Skills from skilld-dev/skills."),
            "{stdout}"
        );
        assert!(
            stdout.contains("blocked: CHECK_BLOCKED: the Resolution was blocked by check results"),
            "{stdout}"
        );
    }

    #[test]
    fn add_requires_explicit_direct_mode_when_hosted_delivery_fails() {
        let host = UndeliverableHost {
            installs: std::sync::Mutex::new(vec![]),
            code: "INVALID_SOURCE",
        };
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);

        assert_eq!((exit, stderr.as_str()), (1, ""));
        assert!(stdout.contains("--direct"), "{stdout}");
        assert!(!stdout.contains("Installed Skill"), "{stdout}");
        assert_eq!(
            *host.installs.lock().unwrap(),
            [InstallSource::Remote(
                "skilld-dev/skills/skills/vue".to_owned()
            )]
        );
    }

    #[test]
    fn explicit_direct_add_never_attempts_hosted_delivery() {
        let host = UndeliverableHost {
            installs: std::sync::Mutex::new(vec![]),
            code: "INVALID_SOURCE",
        };
        let (exit, stdout, stderr) = run_plain(
            &host,
            &["skilld", "add", "skilld-dev/skills", "--all", "--direct"],
        );
        assert_eq!(exit, 0, "{stderr}");
        assert!(stdout.contains("Source status: unverified"), "{stdout}");
        assert_eq!(
            *host.installs.lock().unwrap(),
            [InstallSource::DirectRemote(
                "github:skilld-dev/skills/skills/vue".to_owned()
            )]
        );
    }

    #[test]
    fn add_never_offers_direct_recovery_for_refusals_or_verification_errors() {
        for code in [
            "AUTH_REQUIRED",
            "CHECK_BLOCKED",
            "ATTESTATION_SIGNATURE_INVALID",
            "ARTIFACT_DIGEST_MISMATCH",
            "SOURCE_MISMATCH",
        ] {
            let host = UndeliverableHost {
                installs: std::sync::Mutex::new(vec![]),
                code,
            };
            let (exit, stdout, stderr) =
                run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);
            assert_eq!((exit, stderr.as_str()), (1, ""));
            assert!(stdout.contains(code), "{stdout}");
            assert!(!stdout.contains("--direct"), "{stdout}");
            assert_eq!(
                *host.installs.lock().unwrap(),
                [InstallSource::Remote(
                    "skilld-dev/skills/skills/vue".to_owned()
                )]
            );
        }
    }

    #[test]
    fn direct_recovery_preserves_scope_agent_mode_and_behavior_approval() {
        let host = UndeliverableHost {
            installs: std::sync::Mutex::new(vec![]),
            code: "SERVICE_UNAVAILABLE",
        };
        let (exit, stdout, _) = run_plain(
            &host,
            &[
                "skilld",
                "add",
                "skilld-dev/skills",
                "--all",
                "--global",
                "--agent",
                "codex",
                "--mode",
                "symlink",
                "--allow",
                "privilege",
            ],
        );
        assert_eq!(exit, 1);
        assert!(stdout.contains("skilld install github:skilld-dev/skills/skills/vue --direct --global --agent codex --mode symlink --allow privilege"), "{stdout}");
    }

    /// Lists one hosted Skill that knows its path and one that does not, and
    /// fails every hosted install. A direct selector without an explicit
    /// `github:` source fails the way direct prepare does.
    struct UndeliverablePathlessHost {
        installs: std::sync::Mutex<Vec<InstallSource>>,
    }

    impl Host for UndeliverablePathlessHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            _source: InstallSource,
            _scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            unreachable!("add installs through install_request")
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            let InstallOperation::Install(source) = request.operation else {
                unreachable!("add installs one source")
            };
            self.installs.lock().unwrap().push(source.clone());
            match source {
                InstallSource::Remote(_) => Err(CommandError::operation(
                    "INVALID_SOURCE",
                    "the Resolution failed",
                )),
                InstallSource::DirectRemote(selector) if selector.starts_with("github:") => {
                    Ok(vec![InstalledSkill {
                        target_paths: Vec::new(),
                        name: "vue".to_owned(),
                        source: LockedSource::Remote {
                            source: selector,
                            commit_sha: "a".repeat(40),
                            skill_path: "skills/vue".to_owned(),
                        },
                        source_status: "unverified",
                        page_url: None,
                        external_references: vec![],
                        name_warning: None,
                        renamed_from: None,
                    }])
                }
                InstallSource::DirectRemote(_) => Err(CommandError::operation(
                    "DIRECT_SOURCE_REQUIRED",
                    DIRECT_SOURCE_GUIDANCE,
                )),
                other => panic!("unexpected source: {other:?}"),
            }
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            Ok(SkillListing {
                reference: reference.clone(),
                items: vec![
                    ListedSkill {
                        name: "vue".to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry {
                            path: Some("skills/vue".to_owned()),
                        },
                    },
                    ListedSkill {
                        name: "pathless".to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry { path: None },
                    },
                ],
            })
        }
    }

    #[test]
    fn add_reports_the_delivery_error_for_a_pathless_skill_of_an_undeliverable_repository() {
        let host = UndeliverablePathlessHost {
            installs: std::sync::Mutex::new(vec![]),
        };
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);

        assert_eq!(exit, 1, "{stdout}");
        assert!(
            stdout.contains("vue: INVALID_SOURCE: the Resolution failed"),
            "{stdout}"
        );
        assert!(
            stdout.contains("pathless: INVALID_SOURCE: the Resolution failed"),
            "{stdout}"
        );
        assert!(!stdout.contains("DIRECT_SOURCE_REQUIRED"), "{stdout}");
        assert!(!stdout.contains("Remove --direct"), "{stdout}");
        assert_eq!(
            *host.installs.lock().unwrap(),
            [
                InstallSource::Remote("skilld-dev/skills/skills/vue".to_owned()),
                InstallSource::Remote("skilld-dev/skills/pathless".to_owned()),
            ]
        );
        assert_eq!(stderr, "");
    }

    #[test]
    fn add_reports_that_choosing_no_skill_installs_none() {
        let host = ChoosingHost {
            inner: ListingHost::new(),
            chosen: vec![],
        };
        let (exit, stdout, stderr) = run_plain(&host, &["skilld", "add", "skilld-dev/skills"]);

        assert_eq!((exit, stderr.as_str()), (0, ""));
        assert_eq!(
            stdout,
            "You chose no Skills of the 2 skilld-dev/skills names. skilld installed none.\n"
        );
        assert!(host.inner.requests().is_empty());
    }

    /// Lists one Skill whose registry name carries an escape byte and one
    /// whose name also carries a newline. The hosted delivery fails with a
    /// message that carries an escape byte and a newline too, so the failure
    /// output receives remote-controlled text end to end.
    struct UnsafeFailureHost {
        installs: std::sync::Mutex<Vec<InstallSource>>,
    }

    impl Host for UnsafeFailureHost {
        fn list(&self, _scope: InstallScope) -> Result<Vec<String>, CommandError> {
            Ok(vec![])
        }

        fn install(
            &self,
            _source: InstallSource,
            _scope: InstallScope,
        ) -> Result<InstalledSkill, CommandError> {
            unreachable!("add installs through install_request")
        }

        fn install_request(
            &self,
            request: InstallRequest,
        ) -> Result<Vec<InstalledSkill>, CommandError> {
            let InstallOperation::Install(source) = request.operation else {
                unreachable!("add installs one source")
            };
            self.installs.lock().unwrap().push(source.clone());
            match source {
                InstallSource::Remote(_) => Err(CommandError::operation(
                    "INVALID_SOURCE",
                    "boom \u{1b}[31mstyled\nsecond line",
                )),
                InstallSource::DirectRemote(selector) if selector.starts_with("github:") => {
                    Ok(vec![InstalledSkill {
                        target_paths: Vec::new(),
                        name: "vue".to_owned(),
                        source: LockedSource::Remote {
                            source: selector,
                            commit_sha: "a".repeat(40),
                            skill_path: "skills/vue".to_owned(),
                        },
                        source_status: "unverified",
                        page_url: None,
                        external_references: vec![],
                        name_warning: None,
                        renamed_from: None,
                    }])
                }
                other => panic!("unexpected source: {other:?}"),
            }
        }

        fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, CommandError> {
            Ok(SkillListing {
                reference: reference.clone(),
                items: vec![
                    skilld_core::ListedSkill {
                        name: "vue\u{1b}[31m".to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry {
                            path: Some("skills/vue".to_owned()),
                        },
                    },
                    skilld_core::ListedSkill {
                        name: "pathless\u{1b}[0m\nsecond".to_owned(),
                        owner: "skilld-dev".to_owned(),
                        repository: "skills".to_owned(),
                        description: None,
                        origin: skilld_core::ListedOrigin::Registry { path: None },
                    },
                ],
            })
        }
    }

    #[test]
    fn add_failure_output_sanitizes_remote_text() {
        let host = UnsafeFailureHost {
            installs: std::sync::Mutex::new(vec![]),
        };
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "skilld-dev/skills", "--all"]);

        assert_eq!(exit, 1, "{stdout}{stderr}");
        assert!(!stdout.contains('\u{1b}'), "{stdout}");
        assert_eq!(
            stdout.matches('\n').count(),
            stdout.lines().count(),
            "an embedded newline split the output: {stdout}"
        );
        assert!(
            stdout.contains("vue [31m: INVALID_SOURCE: boom [31mstyled second line"),
            "{stdout}"
        );
        assert!(
            stdout.contains("pathless [0m second: INVALID_SOURCE: boom [31mstyled second line"),
            "{stdout}"
        );
        assert_eq!(
            *host.installs.lock().unwrap(),
            [
                InstallSource::Remote("skilld-dev/skills/skills/vue".to_owned()),
                InstallSource::Remote("skilld-dev/skills/pathless\u{1b}[0m\nsecond".to_owned()),
            ]
        );
        assert_eq!(stderr, "");
    }

    #[test]
    fn add_with_one_skill_source_installs_like_install() {
        let host = ListingHost::new();
        let (exit, stdout, stderr) = run_plain(&host, &["skilld", "add", "skilld-dev/skills/vue"]);

        assert_eq!(exit, 0, "{stderr}");
        assert_eq!(
            stdout,
            "Installed Skill vue.\nSource: https://github.com/skilld-dev/skills/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/skills/vue/SKILL.md\nSource status: verified\nCommit: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nSkill page: https://skilld.dev/gh/skilld-dev/skills/vue\nskilld checked the source and file contents.\nRead the instructions before using each Skill.\n"
        );
        assert_eq!(
            host.requests()[0].operation,
            InstallOperation::Install(InstallSource::Remote("skilld-dev/skills/vue".to_owned()))
        );
    }

    #[test]
    fn add_rejects_ambiguous_refs_before_any_request() {
        let host = ListingHost::new();
        let (exit, stdout, stderr) =
            run_plain(&host, &["skilld", "add", "gh:skilld-dev/skills/vue"]);

        assert_eq!((exit, stdout.as_str()), (2, ""));
        assert!(
            stderr.contains("gh:OWNER/REPOSITORY names every Skill in a Repository"),
            "{stderr}"
        );
        assert!(host.requests().is_empty());
    }

    #[test]
    fn upgrade_is_not_a_command_alias() {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = run(
            ["skilld", "upgrade"],
            &RecordingHost,
            &mut stdout,
            &mut stderr,
        );

        assert_eq!(result.exit_code, 2);
        assert!(stdout.is_empty());
        assert!(
            String::from_utf8(stderr)
                .unwrap()
                .contains("unrecognized subcommand 'upgrade'")
        );
    }

    #[test]
    fn global_skilld_install_uses_the_target_contract() {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = run(
            [
                "skilld", "install", "skilld", "--global", "--agent", "codex",
            ],
            &RecordingHost,
            &mut stdout,
            &mut stderr,
        );

        assert_eq!(result.exit_code, 0);
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            concat!(
                "Installed Skill skilld.\n",
                "Source: skilld-maintained Skill\n",
                "Source status: local\n",
                "Read the instructions before using each Skill.\n",
            )
        );
        assert!(stderr.is_empty());
    }
}
