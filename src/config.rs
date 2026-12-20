use crate::forge::{Changelog, ForgeRef};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const DEFAULT_COMMUNITY_SCRIPTS_URL: &str =
    "https://raw.githubusercontent.com/community-scripts/ProxmoxVE/main";
pub const DEFAULT_SELF_REPO: &str = "ExRyuske/logpose";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub bind: String,
    pub public_url: String,
    pub auth_token: Option<String>,
    pub provider: String,
    pub state_file: PathBuf,
    pub auto_update: bool,
    pub self_auto_update: bool,
    pub self_repo: String,
    pub check_interval_minutes: u64,
    pub github_token: Option<String>,
    pub gitlab_token: Option<String>,
    pub community_scripts_url: String,
    pub homarr_url: Option<String>,
    pub homarr_api_key: Option<String>,
    pub homarr_widget_id: Option<String>,
    pub homarr_auto_sync: bool,
    pub include_ids: Vec<String>,
    pub exclude_ids: Vec<String>,
    pub apps: BTreeMap<String, AppOverride>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".into(),
            public_url: "http://logpose.local:8080".into(),
            auth_token: None,
            provider: "proxmox".into(),
            state_file: PathBuf::from("/var/lib/logpose/state.json"),
            auto_update: false,
            self_auto_update: false,
            self_repo: DEFAULT_SELF_REPO.into(),
            check_interval_minutes: 60,
            github_token: None,
            gitlab_token: None,
            community_scripts_url: DEFAULT_COMMUNITY_SCRIPTS_URL.into(),
            homarr_url: None,
            homarr_api_key: None,
            homarr_widget_id: None,
            homarr_auto_sync: true,
            include_ids: Vec::new(),
            exclude_ids: Vec::new(),
            apps: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppOverride {
    pub slug: Option<String>,
    pub auto_update: Option<bool>,
    pub ignored: bool,
}

impl Config {
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let data = toml::to_string_pretty(self).context("failed to serialize config")?;
        write_atomic(path, data.as_bytes())
    }

    pub fn auth_token(&self) -> Option<&str> {
        self.auth_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn github_token(&self) -> Option<String> {
        env_or_opt(&self.github_token, "GITHUB_TOKEN")
    }

    pub fn gitlab_token(&self) -> Option<String> {
        env_or_opt(&self.gitlab_token, "GITLAB_TOKEN")
    }

    pub fn homarr_url(&self) -> Option<String> {
        env_or_opt(&self.homarr_url, "HOMARR_URL")
            .map(|u| u.trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
    }

    pub fn homarr_api_key(&self) -> Option<String> {
        env_or_opt(&self.homarr_api_key, "HOMARR_API_KEY")
    }

    pub fn homarr_widget_id(&self) -> Option<String> {
        env_or_opt(&self.homarr_widget_id, "HOMARR_WIDGET_ID")
    }

    pub fn homarr_sync_configured(&self) -> bool {
        self.homarr_url().is_some() && self.homarr_api_key().is_some()
    }

    pub fn self_repo(&self) -> String {
        let cfg = self.self_repo.trim();
        if !cfg.is_empty() && cfg != DEFAULT_SELF_REPO {
            return cfg.to_string();
        }
        std::env::var("LOGPOSE_REPO")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SELF_REPO.to_string())
    }

    pub fn homarr_base_url(&self, override_url: Option<&str>) -> String {
        let raw = override_url
            .unwrap_or(&self.public_url)
            .trim()
            .trim_end_matches('/');
        if raw.ends_with("/api/v1") {
            raw.to_string()
        } else {
            format!("{raw}/api/v1")
        }
    }

    pub fn example_toml(token: &str) -> String {
        format!(
            r#"bind = "0.0.0.0:8080"
public_url = "http://logpose.local:8080"
auth_token = "{token}"
provider = "proxmox" # "proxmox" or "mock"
state_file = "/var/lib/logpose/state.json"
auto_update = false
self_auto_update = false
# self_repo = "{DEFAULT_SELF_REPO}" # optional override (or LOGPOSE_REPO env)
check_interval_minutes = 60
community_scripts_url = "{DEFAULT_COMMUNITY_SCRIPTS_URL}"
# github_token = "" # optional, improves GitHub changelog limits (or GITHUB_TOKEN env)
# gitlab_token = "" # optional (or GITLAB_TOKEN env)
homarr_auto_sync = true
# homarr_url = "http://homarr.local:7575" # optional, enables auto-sync of the Homarr widget (or HOMARR_URL env)
# homarr_api_key = "" # optional admin Homarr API key (or HOMARR_API_KEY env)
# homarr_widget_id = "" # optional if multiple LogPose widgets exist (or HOMARR_WIDGET_ID env)
include_ids = []
exclude_ids = []

# Optional per-workload overrides (no Proxmox tags required)
# [apps."101"]
# slug = "homarr"
# auto_update = true
# ignored = false
"#
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable,
    CheckUnsupported,
    Error,
    Unknown,
}

impl std::fmt::Display for UpdateStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::UpToDate => "up_to_date",
            Self::UpdateAvailable => "update_available",
            Self::CheckUnsupported => "check_unsupported",
            Self::Error => "error",
            Self::Unknown => "unknown",
        };
        f.pad(s)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub running: bool,
    pub detection: String,
    pub needs_url_repair: bool,
    pub forge: Option<ForgeRef>,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub latest_tag: Option<String>,
    pub status: UpdateStatus,
    pub detail: Option<String>,
    pub release_url: Option<String>,
    pub compare_url: Option<String>,
    pub auto_update: bool,
    pub ignored: bool,
    pub updating: bool,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_updated_at: Option<DateTime<Utc>>,
    pub last_log: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfUpdateState {
    pub repo: String,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub latest_tag: Option<String>,
    pub status: UpdateStatus,
    pub detail: Option<String>,
    pub release_url: Option<String>,
    pub compare_url: Option<String>,
    pub updating: bool,
    pub pending_restart_version: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_updated_at: Option<DateTime<Utc>>,
    pub last_log: Option<String>,
}

impl Default for SelfUpdateState {
    fn default() -> Self {
        Self {
            repo: DEFAULT_SELF_REPO.into(),
            current_version: env!("CARGO_PKG_VERSION").into(),
            latest_version: None,
            latest_tag: None,
            status: UpdateStatus::Unknown,
            detail: None,
            release_url: None,
            compare_url: None,
            updating: false,
            pending_restart_version: None,
            last_checked_at: None,
            last_updated_at: None,
            last_log: None,
        }
    }
}

impl SelfUpdateState {
    pub fn reconcile_version(&mut self, current: &str, repo: &str) {
        self.updating = false;
        self.repo = repo.to_string();
        self.current_version = current.to_string();
        if self.pending_restart_version.as_deref() == Some(current) {
            self.pending_restart_version = None;
        }
        if let Some(latest) = self.latest_version.as_deref() {
            if !crate::self_update::is_newer_version(current, latest) {
                self.status = UpdateStatus::UpToDate;
                self.compare_url = None;
                self.detail = Some(if current == latest {
                    format!("Up to date ({current})")
                } else {
                    format!("Up to date ({current}; latest release {latest})")
                });
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomarrSyncState {
    pub widget_id: Option<String>,
    pub synced_version: Option<String>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub apps: BTreeMap<String, App>,
    pub changelogs: BTreeMap<String, Changelog>,
    pub last_check: Option<DateTime<Utc>>,
    pub last_auto_update: Option<DateTime<Utc>>,
    pub self_update: SelfUpdateState,
    pub self_changelog: Option<Changelog>,
    pub homarr_sync: HomarrSyncState,
}

impl State {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let mut state: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        for app in state.apps.values_mut() {
            app.updating = false;
        }
        state.self_update.updating = false;
        Ok(state)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let data = serde_json::to_vec_pretty(self).context("failed to serialize state")?;
        write_atomic(path, &data)
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create dir {}", parent.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = parent.join(format!(".{name}.tmp.{}", Uuid::new_v4()));
    std::fs::write(&tmp, bytes).with_context(|| format!("failed to write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("failed to replace {}", path.display()))
}

fn env_or_opt(opt: &Option<String>, env_key: &str) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var(env_key)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_state_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let cfg: Config = toml::from_str(&Config::example_toml("tok")).unwrap();
        cfg.save_atomic(&cfg_path).unwrap();
        assert_eq!(
            Config::load_or_default(&cfg_path).unwrap().auth_token(),
            Some("tok")
        );

        let st_path = dir.path().join("state.json");
        let st = State::default();
        st.save_atomic(&st_path).unwrap();
        assert!(State::load(&st_path).unwrap().apps.is_empty());
    }

    #[test]
    fn legacy_state_loads_with_default_self_update() {
        let dir = tempfile::tempdir().unwrap();
        let st_path = dir.path().join("state.json");
        std::fs::write(
            &st_path,
            r#"{"apps":{},"changelogs":{},"last_check":null,"last_auto_update":null}"#,
        )
        .unwrap();
        let st = State::load(&st_path).unwrap();
        assert!(st.apps.is_empty());
        assert_eq!(st.self_update.repo, DEFAULT_SELF_REPO);
        assert_eq!(st.self_update.status, UpdateStatus::Unknown);
        assert!(!st.self_update.updating);
        assert!(st.self_changelog.is_none());
    }
}
