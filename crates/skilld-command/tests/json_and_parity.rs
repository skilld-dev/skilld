use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use sha2::{Digest, Sha256};
use skilld_command::{
    CommandPlatform, LocalHost, OutputContext, PreparedRemoteSkill, RemoteComparisonAccess,
    RemoteComparisonOutcome, RemoteComparisonRelation, RemoteLatestCommit, RemoteProvider,
    RemoteSourceState, RemoteUpdateComparison, RemoteUpdateResult, run_with_output,
};
use skilld_core::{
    CommitSha, ListedOrigin, ListedSkill, LockedSource, MultiSkillRef, PreparedFile, RemoteError,
    RemoteSelector, SearchResponse, SkillListing, SourceStatus,
};

fn make_local_skill(root: &Path, name: &str) -> std::path::PathBuf {
    let dir = root.join("src").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Fixture.\n---\n\nBody.\n"),
    )
    .unwrap();
    dir
}

fn run_json(host: &LocalHost, argv: &[&str]) -> (u8, Value, String) {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result = run_with_output(
        argv.iter().copied(),
        host,
        OutputContext::Plain {
            platform: CommandPlatform::Unix,
        },
        &mut stdout,
        &mut stderr,
    );
    let stderr = String::from_utf8(stderr).unwrap();
    let stdout_str = String::from_utf8(stdout).unwrap();
    let value = if stdout_str.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&stdout_str)
            .unwrap_or_else(|e| panic!("invalid JSON stdout: {e}\n{stdout_str}\nstderr: {stderr}"))
    };
    (result.exit_code, value, stderr)
}

struct MultiRepoRemote;

impl MultiRepoRemote {
    fn skill_for(selector: &RemoteSelector, commit: &str) -> PreparedRemoteSkill {
        let name = match &selector.source().selector {
            skilld_core::SourceSelector::NamedSkill { name } => name.as_str(),
            skilld_core::SourceSelector::Path { path } => path.rsplit('/').next().unwrap(),
        };
        let body = format!("---\nname: {name}\ndescription: Remote {name}.\n---\n\nBody.\n");
        let file = PreparedFile {
            path: "SKILL.md".into(),
            mode: 0o644,
            bytes: body.into_bytes(),
        };
        let mut digest = Sha256::new();
        digest.update((file.path.len() as u64).to_be_bytes());
        digest.update(file.path.as_bytes());
        digest.update((file.bytes.len() as u64).to_be_bytes());
        digest.update(&file.bytes);
        let installed_sha256: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        PreparedRemoteSkill {
            files: vec![file],
            locked_source: LockedSource::Remote {
                source: selector.canonical(),
                commit_sha: commit.to_owned(),
                skill_path: format!("skills/{name}"),
            },
            source_status: SourceStatus::Verified {
                artifact_id: format!("sha256:{}", "a".repeat(64)),
                content_sha256: "a".repeat(64),
                installed_sha256,
                attestation_key_id: "fixture".into(),
            },
            page_url: None,
            omitted_files: vec![],
            behavior_readings: vec![],
        }
    }
}

impl RemoteProvider for MultiRepoRemote {
    fn search(&self, _: &str, _: u8) -> Result<SearchResponse, RemoteError> {
        unreachable!()
    }
    fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, RemoteError> {
        Ok(SkillListing {
            reference: reference.clone(),
            items: vec![
                ListedSkill {
                    name: "core-lint".into(),
                    owner: "acme".into(),
                    repository: "skills".into(),
                    description: None,
                    origin: ListedOrigin::Registry {
                        path: Some("skills/core-lint".into()),
                    },
                },
                ListedSkill {
                    name: "core-format".into(),
                    owner: "acme".into(),
                    repository: "skills".into(),
                    description: None,
                    origin: ListedOrigin::Registry {
                        path: Some("skills/core-format".into()),
                    },
                },
                ListedSkill {
                    name: "extra-docs".into(),
                    owner: "acme".into(),
                    repository: "skills".into(),
                    description: None,
                    origin: ListedOrigin::Registry {
                        path: Some("skills/extra-docs".into()),
                    },
                },
            ],
        })
    }
    fn prepare(
        &self,
        selector: &RemoteSelector,
        _: bool,
    ) -> Result<PreparedRemoteSkill, RemoteError> {
        Ok(Self::skill_for(selector, &"1".repeat(40)))
    }
    fn prepare_exact(
        &self,
        selector: &RemoteSelector,
        commit: &CommitSha,
        _: bool,
    ) -> Result<PreparedRemoteSkill, RemoteError> {
        Ok(Self::skill_for(selector, commit.as_str()))
    }
    fn source_state(
        &self,
        _: &RemoteSelector,
        _: &str,
        _: &str,
    ) -> Result<RemoteSourceState, RemoteError> {
        Ok(RemoteSourceState::Current)
    }
    fn latest_commit(
        &self,
        _: &RemoteSelector,
        _: bool,
    ) -> Result<RemoteLatestCommit, RemoteError> {
        Ok(RemoteLatestCommit {
            commit_sha: CommitSha::parse("2".repeat(40)).unwrap(),
            access: RemoteComparisonAccess::PublicGithub,
        })
    }
    fn compare_updates(
        &self,
        comparisons: &[RemoteUpdateComparison],
    ) -> Result<Vec<RemoteUpdateResult>, RemoteError> {
        Ok(comparisons
            .iter()
            .map(|c| RemoteUpdateResult {
                id: c.id.clone(),
                outcome: RemoteComparisonOutcome::Ready {
                    relation: RemoteComparisonRelation::Ahead,
                    ahead_by: 1,
                    behind_by: 0,
                    total: 1,
                    truncated: true,
                    commits: vec![],
                    compare_url: "https://github.com/acme/skills/compare/1...2".into(),
                },
            })
            .collect())
    }
}

#[test]
fn agents_command_reports_supported_and_detected_targets_in_json() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(project.join(".cursor")).unwrap();
    let host = LocalHost::new(project, data);

    let (code, all, _) = run_json(&host, &["skilld", "agents", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(all["_tag"], "Success");
    assert_eq!(all["command"], "agents");
    assert_eq!(
        all["data"]["agents"].as_array().unwrap().len(),
        skilld_core::AGENT_TARGETS.len()
    );

    let (code, detected, _) = run_json(&host, &["skilld", "agents", "--detected", "--json"]);
    assert_eq!(code, 0);
    let ids: Vec<&str> = detected["data"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["cursor"]);
}

#[test]
fn install_list_verify_dry_run_frozen_and_remove_work_in_json() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(&project).unwrap();
    let src = make_local_skill(temp.path(), "alpha");
    let host = LocalHost::new(project.clone(), data);

    let (code, installed, stderr) = run_json(
        &host,
        &[
            "skilld",
            "install",
            src.to_str().unwrap(),
            "--agent",
            "codex",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(installed["command"], "install");
    assert_eq!(installed["data"]["installed"][0]["name"], "alpha");

    let (code, listed, _) = run_json(&host, &["skilld", "list", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(listed["data"]["skills"][0]["name"], "alpha");
    assert_eq!(listed["data"]["skills"][0]["status"], "tracked");
    assert_eq!(listed["data"]["skills"][0]["targets"][0]["agent"], "codex");
    assert!(
        listed["data"]["lockFiles"]["project"]
            .as_str()
            .unwrap()
            .ends_with("skilld-lock.yaml")
    );

    let (code, filtered, _) = run_json(&host, &["skilld", "list", "--agent", "cursor", "--json"]);
    assert_eq!(code, 0);
    assert!(filtered["data"]["skills"].as_array().unwrap().is_empty());

    let (code, verified, _) = run_json(&host, &["skilld", "verify", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(verified["data"]["skills"][0]["name"], "alpha");
    assert_eq!(verified["data"]["skills"][0]["status"], "checked");

    let (code, dry, _) = run_json(&host, &["skilld", "install", "--dry-run", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(dry["data"]["dryRun"], true);
    assert_eq!(dry["data"]["entries"][0]["status"], "current");

    let (code, frozen, _) = run_json(&host, &["skilld", "install", "--frozen-lockfile", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(frozen["data"]["frozenLockfile"], true);

    let (code, _, stderr) = run_json(
        &host,
        &[
            "skilld",
            "install",
            "--dry-run",
            "--rename",
            "beta",
            "--json",
        ],
    );
    assert_eq!(code, 2);
    assert!(stderr.contains("--rename needs a Skill source"), "{stderr}");

    // Removing the linked Agent target while canonical .skills/alpha stays intact must report missing.
    let agent_target = project.join(".agents/skills/alpha");
    if agent_target.is_symlink() || agent_target.is_file() {
        fs::remove_file(&agent_target).unwrap();
    } else {
        fs::remove_dir_all(&agent_target).unwrap();
    }
    let (code, listed_missing, _) = run_json(&host, &["skilld", "list", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(listed_missing["data"]["skills"][0]["status"], "missing");

    let (code, dry_missing, _) = run_json(&host, &["skilld", "install", "--dry-run", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(dry_missing["data"]["entries"][0]["status"], "missing");

    let (code, _, stderr) = run_json(&host, &["skilld", "install", "--frozen-lockfile", "--json"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("FROZEN_LOCKFILE"), "{stderr}");

    // Tampered canonical file combined with a deleted target must still report modified.
    fs::write(
        project.join(".skills/alpha/SKILL.md"),
        "---\nname: alpha\n---\nEdited while target missing.\n",
    )
    .unwrap();
    let (code, listed_mod_missing, _) = run_json(&host, &["skilld", "list", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(
        listed_mod_missing["data"]["skills"][0]["status"],
        "modified"
    );

    fs::write(
        project.join(".skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: Fixture.\n---\n\nBody.\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path().join("nonexistent-target"), &agent_target).unwrap();
        let (code, listed_broken, _) = run_json(&host, &["skilld", "list", "--json"]);
        assert_eq!(code, 0);
        assert_eq!(listed_broken["data"]["skills"][0]["status"], "modified");

        let (code, dry_broken, _) = run_json(&host, &["skilld", "install", "--dry-run", "--json"]);
        assert_eq!(code, 0);
        assert_eq!(dry_broken["data"]["entries"][0]["status"], "modified");

        fs::remove_file(&agent_target).unwrap();
    }

    let (code, _, stderr) = run_json(&host, &["skilld", "install", "--json"]);
    assert_eq!(code, 0, "{stderr}");

    fs::write(
        project.join(".skills/alpha/SKILL.md"),
        "---\nname: alpha\n---\nEdited.\n",
    )
    .unwrap();
    let (code, listed_mod, _) = run_json(&host, &["skilld", "list", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(listed_mod["data"]["skills"][0]["status"], "modified");

    let (code, _, stderr) = run_json(&host, &["skilld", "install", "--frozen-lockfile", "--json"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("FROZEN_LOCKFILE"), "{stderr}");

    fs::write(
        project.join(".skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: Fixture.\n---\n\nBody.\n",
    )
    .unwrap();
    let (code, removed, stderr) = run_json(&host, &["skilld", "remove", "alpha", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(removed["data"]["removed"], serde_json::json!(["alpha"]));
}

#[test]
fn add_supports_glob_skill_selectors_and_update_filters_by_source() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(&project).unwrap();
    let host =
        LocalHost::new(project.clone(), data).with_remote_provider(Arc::new(MultiRepoRemote));

    let (code, _, stderr) = run_json(
        &host,
        &[
            "skilld",
            "add",
            "acme/skills",
            "--skill",
            "missing-*",
            "--agent",
            "codex",
            "--json",
        ],
    );
    assert_eq!(code, 1);
    assert!(stderr.contains("SKILL_NOT_FOUND"), "{stderr}");

    let (code, added, stderr) = run_json(
        &host,
        &[
            "skilld",
            "add",
            "acme/skills",
            "--skill",
            "core-*",
            "--agent",
            "codex",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    let names: Vec<&str> = added["data"]["installed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["core-lint", "core-format"]);
    let first_source = &added["data"]["installed"][0]["source"];
    assert_eq!(first_source["type"], "remote");
    assert_eq!(first_source["commitSha"], "1".repeat(40));
    assert_eq!(first_source["skillPath"], "skills/core-lint");
    assert!(first_source.get("commit_sha").is_none());
    assert!(first_source.get("skill_path").is_none());

    let (code, listed_remote, stderr) = run_json(&host, &["skilld", "list", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let listed_source = &listed_remote["data"]["skills"][0]["source"];
    assert_eq!(listed_source["type"], "remote");
    assert_eq!(listed_source["commitSha"], "1".repeat(40));
    assert_eq!(listed_source["skillPath"], "skills/core-format");

    let (code, dry_remote, stderr) = run_json(&host, &["skilld", "install", "--dry-run", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let dry_source = &dry_remote["data"]["entries"][0]["source"];
    assert_eq!(dry_source["type"], "remote");
    assert_eq!(dry_source["commitSha"], "1".repeat(40));
    assert_eq!(dry_source["skillPath"], "skills/core-format");

    let (code, _, stderr) = run_json(
        &host,
        &[
            "skilld",
            "install",
            "other/repo/extra",
            "--agent",
            "codex",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{stderr}");

    // Mutate the unrelated Skill so --source must filter before content verification.
    fs::write(
        project.join(".skills/extra/SKILL.md"),
        "---\nname: extra\n---\nModified locally.\n",
    )
    .unwrap();

    let (code, check, stderr) = run_json(
        &host,
        &[
            "skilld",
            "update",
            "--check",
            "--source",
            "acme/skills",
            "--json",
        ],
    );
    assert_eq!(code, 1, "{stderr}");
    let checked_names: Vec<&str> = check["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(checked_names, vec!["core-format", "core-lint"]);
}

struct RateLimitedAfterFirstRemote;

impl RemoteProvider for RateLimitedAfterFirstRemote {
    fn search(&self, _: &str, _: u8) -> Result<SearchResponse, RemoteError> {
        unreachable!()
    }
    fn list_skills(&self, reference: &MultiSkillRef) -> Result<SkillListing, RemoteError> {
        MultiRepoRemote.list_skills(reference)
    }
    fn prepare(
        &self,
        selector: &RemoteSelector,
        direct: bool,
    ) -> Result<PreparedRemoteSkill, RemoteError> {
        let name = match &selector.source().selector {
            skilld_core::SourceSelector::NamedSkill { name } => name.as_str(),
            skilld_core::SourceSelector::Path { path } => path.rsplit('/').next().unwrap(),
        };
        if name == "core-lint" {
            return MultiRepoRemote.prepare(selector, direct);
        }
        Err(RemoteError::new("RATE_LIMITED", "Too many requests."))
    }
    fn prepare_exact(
        &self,
        _: &RemoteSelector,
        _: &CommitSha,
        _: bool,
    ) -> Result<PreparedRemoteSkill, RemoteError> {
        unreachable!()
    }
    fn source_state(
        &self,
        _: &RemoteSelector,
        _: &str,
        _: &str,
    ) -> Result<RemoteSourceState, RemoteError> {
        unreachable!()
    }
    fn latest_commit(
        &self,
        _: &RemoteSelector,
        _: bool,
    ) -> Result<RemoteLatestCommit, RemoteError> {
        unreachable!()
    }
    fn compare_updates(
        &self,
        _: &[RemoteUpdateComparison],
    ) -> Result<Vec<RemoteUpdateResult>, RemoteError> {
        unreachable!()
    }
}

#[test]
fn add_json_reports_rate_limited_and_remaining_skills_in_failed() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(&project).unwrap();
    let host =
        LocalHost::new(project, data).with_remote_provider(Arc::new(RateLimitedAfterFirstRemote));

    let (code, output, stderr) = run_json(
        &host,
        &[
            "skilld",
            "add",
            "acme/skills",
            "--all",
            "--agent",
            "codex",
            "--json",
        ],
    );
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(output["data"]["installed"].as_array().unwrap().len(), 1);
    assert_eq!(output["data"]["installed"][0]["name"], "core-lint");
    let failed = output["data"]["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0]["skill"], "core-format");
    assert_eq!(failed[0]["code"], "RATE_LIMITED");
    assert_eq!(failed[1]["skill"], "extra-docs");
    assert_eq!(failed[1]["code"], "RATE_LIMITED");
}
