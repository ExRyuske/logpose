use crate::forge::{Changelog, ForgeRef};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const DEFAULT_COMMUNITY_SCRIPTS_URL: &str =
    "https://raw.githubusercontent.com/community-scripts/ProxmoxVE/main";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub bind: String,
    pub public_url: String,
    pub auth_token: Option<String>,
    pub provider: String,
    pub state_file: PathBuf,
    pub auto_update: bool,
    pub check_interval_minutes: u64,
    pub github_token: Option<String>,
    pub gitlab_token: Option<String>,
    pub community_scripts_url: String,
    pub include_ids: Vec<String>,
    pub exclude_ids: Vec<String>,
    pub apps: BTreeMap<String, AppOverride>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".into(),
            public_url: "http://xomxorp.local:8080".into(),
            auth_token: None,
            provider: "proxmox".into(),
            state_file: PathBuf::from("/var/lib/xomxorp/state.json"),
            auto_update: false,
            check_interval_minutes: 60,
            github_token: None,
            gitlab_token: None,
            community_scripts_url: DEFAULT_COMMUNITY_SCRIPTS_URL.into(),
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
public_url = "http://xomxorp.local:8080"
auth_token = "{token}"
provider = "proxmox" # "proxmox" or "mock"
state_file = "/var/lib/xomxorp/state.json"
auto_update = false
check_interval_minutes = 60
community_scripts_url = "{DEFAULT_COMMUNITY_SCRIPTS_URL}"
# github_token = "" # optional, improves GitHub changelog limits (or GITHUB_TOKEN env)
# gitlab_token = "" # optional (or GITLAB_TOKEN env)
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub apps: BTreeMap<String, App>,
    pub changelogs: BTreeMap<String, Changelog>,
    pub last_check: Option<DateTime<Utc>>,
    pub last_auto_update: Option<DateTime<Utc>>,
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
}
