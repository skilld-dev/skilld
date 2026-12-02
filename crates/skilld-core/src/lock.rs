use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{AgentTargetId, InstallMode};

pub const SOURCE_STATUSES: [&str; 3] = ["verified", "local", "unverified"];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "camelCase")]
pub enum SourceStatus {
    Verified {
        artifact_id: String,
        content_sha256: String,
        installed_sha256: String,
        attestation_key_id: String,
    },
    Local {
        content_sha256: String,
    },
    Unverified {
        content_sha256: String,
        installed_sha256: String,
    },
}

impl SourceStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Verified { .. } => "verified",
            Self::Local { .. } => "local",
            Self::Unverified { .. } => "unverified",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "camelCase")]
pub enum LockedSource {
    Local {
        path: String,
    },
    BundledSkilld,
    Remote {
        source: String,
        commit_sha: String,
        skill_path: String,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LockedTarget {
    pub agent: AgentTargetId,
    pub mode: InstallMode,
}

/// The command that wrote a lockfile entry, when that command removes the entry later.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstalledBy {
    /// `skilld sync` installed the entry and removes it once no declaration names it.
    Sync,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LockedSkill {
    pub source: LockedSource,
    pub source_status: SourceStatus,
    pub targets: Vec<LockedTarget>,
    /// Original Skill name in the source when installed with `--rename`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// Absent for `skilld install` and for entries from a CLI that did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_by: Option<InstalledBy>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LockedDeclarationSkill {
    pub source: LockedSource,
    pub targets: Vec<LockedTarget>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LockDocument {
    pub version: u8,
    pub transaction_id: String,
    pub skills: BTreeMap<String, LockedSkill>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requirements: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub declarations: BTreeMap<String, BTreeMap<String, LockedDeclarationSkill>>,
}

impl Default for LockDocument {
    fn default() -> Self {
        Self {
            version: 1,
            transaction_id: "initial".to_owned(),
            skills: BTreeMap::new(),
            requirements: BTreeMap::new(),
            declarations: BTreeMap::new(),
        }
    }
}
