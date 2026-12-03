use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use sha2::{Digest, Sha256};
use skilld_command::{
    CommandPlatform, Host, LocalHost, OutputContext, PreparedRemoteSkill, RemoteComparisonOutcome,
    RemoteComparisonRelation, RemoteLatestCommit, RemoteProvider, RemoteSourceState,
    RemoteUpdateComparison, RemoteUpdateResult, rewrite_skill_frontmatter_name, run_with_output,
};
use skilld_core::{
    AgentTargetId, CommitSha, InstallOperation, InstallRequest, InstallScope, InstallSource,
    LockedSource, PreparedFile, RemoteError, RemoteSelector, SearchResponse, SkillName,
    SourceStatus,
};

fn local_skill(root: &Path, name: &str) -> std::path::PathBuf {
    let dir = root.join("src").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Test fixture.\n---\n\nBody.\n"),
    )
    .unwrap();
    fs::write(dir.join("notes.txt"), "extra").unwrap();
    dir
}

struct RenameRemote {
    revision: AtomicUsize,
}

impl RenameRemote {
    fn new() -> Self {
        Self {
            revision: AtomicUsize::new(1),
        }
    }

    fn sha(&self, rev: usize) -> String {
        if rev == 1 {
            "1".repeat(40)
        } else {
            "2".repeat(40)
        }
    }

    fn prepare_rev(&self, selector: &RemoteSelector, rev: usize) -> PreparedRemoteSkill {
        let body = format!("---\nname: original\ndescription: Rev {rev}.\n---\n\nVersion {rev}.\n");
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
                commit_sha: self.sha(rev),
                skill_path: "skills/original".into(),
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

impl RemoteProvider for RenameRemote {
    fn search(&self, _: &str, _: u8) -> Result<SearchResponse, RemoteError> {
        unreachable!()
    }
    fn prepare(
        &self,
        selector: &RemoteSelector,
        _: bool,
    ) -> Result<PreparedRemoteSkill, RemoteError> {
        let rev = self.revision.load(Ordering::SeqCst);
        Ok(self.prepare_rev(selector, rev))
    }
    fn prepare_exact(
        &self,
        selector: &RemoteSelector,
        commit: &CommitSha,
        _: bool,
    ) -> Result<PreparedRemoteSkill, RemoteError> {
        let rev = if commit.as_str() == self.sha(1) { 1 } else { 2 };
        Ok(self.prepare_rev(selector, rev))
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
        let rev = self.revision.load(Ordering::SeqCst);
        Ok(RemoteLatestCommit {
            commit_sha: CommitSha::parse(self.sha(rev)).unwrap(),
            access: skilld_command::RemoteComparisonAccess::PublicGithub,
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
                    truncated: false,
                    commits: vec![],
                    compare_url: "https://github.com/owner/repo/compare/1...2".into(),
                },
            })
            .collect())
    }
}

#[test]
fn frontmatter_rewrite_preserves_bom_crlf_and_body() {
    let input = "\u{feff}---\r\nname: old-name\r\ndescription: Keep.\r\n---\r\nBody\r\n";
    let output = rewrite_skill_frontmatter_name(input, "new-name");
    assert_eq!(
        output,
        "\u{feff}---\r\nname: new-name\r\ndescription: Keep.\r\n---\r\nBody\r\n"
    );
}

#[test]
fn local_install_with_rename_rewrites_frontmatter_and_restores_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(&project).unwrap();
    let src = local_skill(temp.path(), "original");
    let host = LocalHost::new(project.clone(), data);

    let installed = host
        .install_request(InstallRequest {
            operation: InstallOperation::Install(InstallSource::Local(src)),
            scope: InstallScope::Project,
            targets: vec![AgentTargetId::Codex],
            mode: None,
            allowed_behaviors: vec![],
            rename: Some(SkillName::parse("custom-skill").unwrap()),
        })
        .unwrap();

    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].name, "custom-skill");
    assert_eq!(installed[0].renamed_from.as_deref(), Some("original"));
    assert_eq!(installed[0].name_warning, None);

    let skill_md =
        fs::read_to_string(project.join(".agents/skills/custom-skill/SKILL.md")).unwrap();
    assert!(skill_md.contains("name: custom-skill"));
    assert!(!skill_md.contains("name: original"));

    let view = host.view("custom-skill", InstallScope::Project).unwrap();
    assert_eq!(view.skill.source_name.as_deref(), Some("original"));

    fs::remove_dir_all(project.join(".agents/skills/custom-skill")).unwrap();
    let restored = host
        .install_request(InstallRequest {
            operation: InstallOperation::Restore,
            scope: InstallScope::Project,
            targets: vec![],
            mode: None,
            allowed_behaviors: vec![],
            rename: None,
        })
        .unwrap();
    assert_eq!(restored[0].name, "custom-skill");
    assert_eq!(restored[0].renamed_from.as_deref(), Some("original"));
    assert!(
        fs::read_to_string(project.join(".agents/skills/custom-skill/SKILL.md"))
            .unwrap()
            .contains("name: custom-skill")
    );
}

#[test]
fn remote_rename_verifies_and_updates_without_losing_custom_name() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(&project).unwrap();
    let remote = Arc::new(RenameRemote::new());
    let host = LocalHost::new(project.clone(), data).with_remote_provider(remote.clone());

    let installed = host
        .install_request(InstallRequest {
            operation: InstallOperation::Install(InstallSource::Remote(
                "owner/repo/original".into(),
            )),
            scope: InstallScope::Project,
            targets: vec![AgentTargetId::Codex],
            mode: None,
            allowed_behaviors: vec![],
            rename: Some(SkillName::parse("aliased-skill").unwrap()),
        })
        .unwrap();
    assert_eq!(installed[0].name, "aliased-skill");
    assert_eq!(installed[0].renamed_from.as_deref(), Some("original"));

    host.verify(Some("aliased-skill")).unwrap();

    remote.revision.store(2, Ordering::SeqCst);
    host.update(Some("aliased-skill"), InstallScope::Project, &[])
        .unwrap();

    let updated =
        fs::read_to_string(project.join(".agents/skills/aliased-skill/SKILL.md")).unwrap();
    assert!(updated.contains("name: aliased-skill"));
    assert!(updated.contains("Version 2."));
    let view = host.view("aliased-skill", InstallScope::Project).unwrap();
    assert_eq!(view.skill.source_name.as_deref(), Some("original"));
}

#[test]
fn frontmatter_rewrite_handles_trailing_spaces_and_multiline_name_scalars() {
    let cases = [
        "---   \nname: >\n\n  old-skill\ndescription: Keep me.\n---   \nBody.\n",
        "---\nname: # comment\n  old-skill\ndescription: Keep me.\n...\nBody.\n",
        "---\nname: \"old\n  skill\"\ndescription: Keep me.\n---\nBody.\n",
        "---\nname: old\n  skill\ndescription: Keep me.\n---\nBody.\n",
    ];
    let temp = tempfile::tempdir().unwrap();
    let store = skilld_command::LocalStore::new(temp.path().join("store"));
    for (index, doc) in cases.iter().enumerate() {
        let rewritten = skilld_command::rewrite_skill_frontmatter_name(doc, "new-skill");
        assert_eq!(
            rewritten, "---\nname: new-skill\ndescription: Keep me.\n---\nBody.\n",
            "case {index}"
        );
        let dir = temp.path().join(format!("case-{index}")).join("new-skill");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), &rewritten).unwrap();
        store.source_digest(&dir).unwrap();
    }

    let spaced = "---\nname: old-skill\n\ndescription: Keep me.\n---\nBody.\n";
    assert_eq!(
        skilld_command::rewrite_skill_frontmatter_name(spaced, "new-skill"),
        "---\nname: new-skill\n\ndescription: Keep me.\n---\nBody.\n"
    );
}

#[test]
fn restore_rejects_rename_flag() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(&project).unwrap();
    let host = LocalHost::new(project, data);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = run_with_output(
        ["skilld", "install", "--rename", "other"],
        &host,
        OutputContext::Plain {
            platform: CommandPlatform::Unix,
        },
        &mut out,
        &mut err,
    );
    assert_eq!(result.exit_code, 2);
    assert!(
        String::from_utf8(err)
            .unwrap()
            .contains("--rename needs a Skill source")
    );
}
