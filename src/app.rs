use crate::community::CommunityScripts;
use crate::config::{App, Config, SelfUpdateState, State, UpdateStatus};
use crate::forge::Changelog;
use crate::providers::RuntimeProvider;
use crate::self_update::{self, RestartMode, SelfUpdateTarget};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{de, Deserialize, Deserializer, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

pub struct ApiError(pub StatusCode, pub String);

impl ApiError {
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, msg.into())
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, msg.into())
    }
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }
    pub fn internal(err: impl fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub total: usize,
    pub up_to_date: usize,
    pub updates_available: usize,
    pub check_unsupported: usize,
    pub errors: usize,
    pub updating: usize,
    pub auto_update_enabled: usize,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AppPatch {
    pub auto_update: Option<bool>,
    pub ignored: Option<bool>,
    pub slug: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SettingsPatch {
    pub auto_update: Option<bool>,
    pub self_auto_update: Option<bool>,
    pub homarr_auto_sync: Option<bool>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub check_interval_minutes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    pub auto_update: bool,
    pub self_auto_update: bool,
    pub homarr_auto_sync: bool,
    pub check_interval_minutes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelfStatusView {
    #[serde(flatten)]
    pub state: SelfUpdateState,
    pub auto_update: bool,
}

struct SelfUpdateGuard {
    updating: Arc<AtomicBool>,
    live_log: Arc<std::sync::RwLock<Option<String>>>,
}

impl Drop for SelfUpdateGuard {
    fn drop(&mut self) {
        self.updating.store(false, Ordering::SeqCst);
        *self.live_log.write().unwrap() = None;
    }
}

pub struct Engine {
    pub config_path: PathBuf,
    pub config: RwLock<Config>,
    pub provider: Arc<dyn RuntimeProvider>,
    pub community: CommunityScripts,
    pub state: RwLock<State>,
    self_target: SelfUpdateTarget,
    updating: Mutex<HashSet<String>>,
    checking: AtomicBool,
    self_updating: Arc<AtomicBool>,
    live_logs: Arc<std::sync::RwLock<HashMap<String, String>>>,
    self_live_log: Arc<std::sync::RwLock<Option<String>>>,
}

impl Engine {
    pub fn new(
        config_path: PathBuf,
        config: Config,
        provider: Arc<dyn RuntimeProvider>,
        community: CommunityScripts,
    ) -> anyhow::Result<Arc<Self>> {
        Self::new_with_target(
            config_path,
            config,
            provider,
            community,
            SelfUpdateTarget::system(),
        )
    }

    pub fn new_with_target(
        config_path: PathBuf,
        config: Config,
        provider: Arc<dyn RuntimeProvider>,
        community: CommunityScripts,
        self_target: SelfUpdateTarget,
    ) -> anyhow::Result<Arc<Self>> {
        let mut state = State::load(&config.state_file)?;
        state
            .self_update
            .reconcile_version(&self_target.current_version, &config.self_repo());
        if state.self_changelog.as_ref().is_some_and(|c| {
            c.from_version.as_deref() != Some(self_target.current_version.as_str())
        }) {
            state.self_changelog = None;
        }
        Ok(Arc::new(Self {
            config_path,
            config: RwLock::new(config),
            provider,
            community,
            state: RwLock::new(state),
            self_target,
            updating: Mutex::new(HashSet::new()),
            checking: AtomicBool::new(false),
            self_updating: Arc::new(AtomicBool::new(false)),
            live_logs: Arc::new(std::sync::RwLock::new(HashMap::new())),
            self_live_log: Arc::new(std::sync::RwLock::new(None)),
        }))
    }

    pub fn is_checking(&self) -> bool {
        self.checking.load(Ordering::SeqCst)
    }

    pub fn is_self_updating(&self) -> bool {
        self.self_updating.load(Ordering::SeqCst)
    }

    pub async fn summary(apps: &[App]) -> Summary {
        let mut s = Summary {
            total: apps.len(),
            up_to_date: 0,
            updates_available: 0,
            check_unsupported: 0,
            errors: 0,
            updating: 0,
            auto_update_enabled: 0,
        };
        for a in apps {
            match a.status {
                UpdateStatus::UpToDate => s.up_to_date += 1,
                UpdateStatus::UpdateAvailable => s.updates_available += 1,
                UpdateStatus::CheckUnsupported => s.check_unsupported += 1,
                UpdateStatus::Error => s.errors += 1,
                UpdateStatus::Unknown => {}
            }
            if a.updating {
                s.updating += 1;
            }
            if a.auto_update {
                s.auto_update_enabled += 1;
            }
        }
        s
    }

    pub async fn list_apps(
        &self,
        filter: Option<&str>,
    ) -> (Summary, Vec<App>, Option<DateTime<Utc>>) {
        let st = self.state.read().await;
        let visible: Vec<App> = st.apps.values().filter(|a| !a.ignored).cloned().collect();
        let summary = Self::summary(&visible).await;
        let key = filter.unwrap_or("all").trim().to_ascii_lowercase();
        let apps = visible
            .into_iter()
            .filter(|a| match key.as_str() {
                "updates" | "outdated" => a.status == UpdateStatus::UpdateAvailable,
                "auto_update" | "auto" => a.auto_update,
                _ => true,
            })
            .collect();
        (summary, apps, st.last_check)
    }

    pub async fn check_all(&self) -> Result<Vec<App>, ApiError> {
        if self
            .checking
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(ApiError::conflict("check already in progress"));
        }
        struct Guard<'a>(&'a AtomicBool);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _guard = Guard(&self.checking);

        let cfg = self.config.read().await.clone();
        let workloads = self.provider.list().await.map_err(ApiError::internal)?;
        let prev = self.state.read().await.apps.clone();
        let mut next = BTreeMap::new();

        for wl in workloads {
            if wl.is_template
                || (!cfg.include_ids.is_empty() && !cfg.include_ids.contains(&wl.id))
                || cfg.exclude_ids.contains(&wl.id)
            {
                continue;
            }
            let ov = cfg.apps.get(&wl.id);
            let Some((slug, method, repair)) =
                self.community.detect(self.provider.as_ref(), &wl, ov).await
            else {
                continue;
            };
            let auto = ov.and_then(|o| o.auto_update).unwrap_or(false);
            let mut app = self
                .community
                .check(self.provider.as_ref(), &wl, slug, method, repair, auto)
                .await;
            if let Some(old) = prev.get(&wl.id) {
                app.last_updated_at = old.last_updated_at;
                app.last_log = old.last_log.clone();
                app.updating = old.updating;
            }
            next.insert(wl.id, app);
        }

        let prev_self = self.state.read().await.self_update.clone();
        let self_next = self_update::check_latest(
            &self.community.forge,
            &cfg.self_repo(),
            &self.self_target.current_version,
            &prev_self,
        )
        .await;

        let list: Vec<App> = next.values().cloned().collect();
        let mut st = self.state.write().await;
        st.apps = next;
        st.self_update = self_next;
        st.last_check = Some(Utc::now());
        st.save_atomic(&cfg.state_file)
            .map_err(ApiError::internal)?;
        Ok(list)
    }

    pub fn spawn_check(self: &Arc<Self>) -> Result<(), ApiError> {
        if self.is_checking() {
            return Err(ApiError::conflict("check already in progress"));
        }
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(err) = me.check_all().await {
                tracing::warn!(error = %err.1, "background check failed");
            }
        });
        Ok(())
    }

    pub async fn update_one(&self, id: &str) -> Result<App, ApiError> {
        if self.is_self_updating() {
            return Err(ApiError::conflict("logpose self-update in progress"));
        }
        let app = self
            .state
            .read()
            .await
            .apps
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("app '{id}' not found")))?;

        if !self.updating.lock().await.insert(id.to_string()) {
            return Err(ApiError::conflict(format!(
                "app '{id}' is already updating"
            )));
        }
        let start_msg = format!(
            "[{}] Starting update for {}...\n",
            Utc::now().to_rfc3339(),
            app.name
        );
        self.live_logs
            .write()
            .unwrap()
            .insert(id.to_string(), start_msg.clone());
        if let Some(a) = self.state.write().await.apps.get_mut(id) {
            a.updating = true;
            a.last_log = Some(start_msg);
        }

        let live_ref = self.live_logs.clone();
        let id_key = id.to_string();
        let on_log: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text| {
            live_ref.write().unwrap().insert(id_key.clone(), text);
        });
        let outcome = self
            .community
            .update(self.provider.as_ref(), &app, on_log)
            .await;

        let wl_opt = self
            .provider
            .list()
            .await
            .ok()
            .and_then(|v| v.into_iter().find(|w| w.id == id));
        let refreshed = match (outcome.is_ok(), wl_opt) {
            (true, Some(wl)) => Some(
                self.community
                    .check(
                        self.provider.as_ref(),
                        &wl,
                        app.slug.clone(),
                        app.detection.clone(),
                        false,
                        app.auto_update,
                    )
                    .await,
            ),
            _ => None,
        };

        let state_file = self.config.read().await.state_file.clone();
        let mut st = self.state.write().await;
        let updated = match outcome {
            Ok((ok, log)) => {
                if let Some(entry) = st.apps.get_mut(id) {
                    if let Some(r) = refreshed {
                        *entry = r;
                    }
                    entry.last_log = Some(log);
                    if ok {
                        entry.last_updated_at = Some(Utc::now());
                    } else {
                        entry.status = UpdateStatus::Error;
                        entry.detail = Some("Update script exited with non-zero status".into());
                    }
                    entry.updating = false;
                }
                st.changelogs.remove(id);
                st.save_atomic(&state_file).map_err(ApiError::internal)?;
                Ok(st.apps.get(id).cloned().unwrap())
            }
            Err(err) => {
                if let Some(entry) = st.apps.get_mut(id) {
                    entry.updating = false;
                    entry.last_log = Some(format!("ERROR: {err}\n"));
                }
                let _ = st.save_atomic(&state_file);
                Err(ApiError::internal(err))
            }
        };
        self.live_logs.write().unwrap().remove(id);
        self.updating.lock().await.remove(id);
        updated
    }

    pub async fn app_log(&self, id: &str) -> Result<serde_json::Value, ApiError> {
        let app = self
            .state
            .read()
            .await
            .apps
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("app '{id}' not found")))?;
        let log = if app.updating {
            self.live_logs
                .read()
                .unwrap()
                .get(id)
                .cloned()
                .or(app.last_log)
                .unwrap_or_default()
        } else {
            app.last_log.unwrap_or_default()
        };
        Ok(json!({
            "id": app.id,
            "updating": app.updating,
            "status": app.status,
            "log": log,
        }))
    }

    pub fn spawn_update_one(self: &Arc<Self>, id: String) -> Result<(), ApiError> {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(err) = me.update_one(&id).await {
                tracing::warn!(id = %id, error = %err.1, "background update failed");
            }
        });
        Ok(())
    }

    pub async fn update_all(&self, auto_only: bool) -> Result<Vec<String>, ApiError> {
        let targets: Vec<String> = self
            .state
            .read()
            .await
            .apps
            .values()
            .filter(|a| {
                !a.ignored
                    && a.status == UpdateStatus::UpdateAvailable
                    && (!auto_only || a.auto_update)
            })
            .map(|a| a.id.clone())
            .collect();
        if auto_only {
            let state_file = self.config.read().await.state_file.clone();
            let mut st = self.state.write().await;
            st.last_auto_update = Some(Utc::now());
            let _ = st.save_atomic(&state_file);
        }
        let mut updated = Vec::new();
        for id in targets {
            match self.update_one(&id).await {
                Ok(_) => updated.push(id),
                Err(err) => tracing::warn!(id = %id, error = %err.1, "batch update failed for app"),
            }
        }
        if auto_only {
            let self_auto = self.config.read().await.self_auto_update;
            if self_auto && self.should_auto_self_update().await {
                if let Err(err) = self.run_self_update(false, RestartMode::Delayed).await {
                    tracing::warn!(error = %err.1, "auto self-update failed");
                }
            }
        }
        Ok(updated)
    }

    pub fn spawn_update_all(self: &Arc<Self>, auto_only: bool) {
        let me = self.clone();
        tokio::spawn(async move {
            let _ = me.update_all(auto_only).await;
        });
    }

    pub async fn changelog(&self, id: &str, refresh: bool) -> Result<Changelog, ApiError> {
        let app = self
            .state
            .read()
            .await
            .apps
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("app '{id}' not found")))?;

        if !refresh {
            let st = self.state.read().await;
            if let Some(c) = st.changelogs.get(id) {
                let fresh = (Utc::now() - c.fetched_at).num_seconds() < 3600;
                if fresh
                    && c.from_version == app.current_version
                    && c.to_version == app.latest_version
                {
                    return Ok(c.clone());
                }
            }
        }

        let report = match app.forge.as_ref() {
            Some(spec) => self
                .community
                .forge
                .changelog(
                    &app.id,
                    &app.slug,
                    spec,
                    app.current_version.as_deref(),
                    app.latest_version.as_deref(),
                )
                .await
                .map_err(ApiError::internal)?,
            None => Changelog {
                id: app.id.clone(),
                slug: app.slug.clone(),
                repo: None,
                from_version: app.current_version.clone(),
                to_version: app.latest_version.clone(),
                compare_url: None,
                release_url: None,
                entries: Vec::new(),
                summary: "No upstream forge repository in ct script.".into(),
                warning: None,
                fetched_at: Utc::now(),
            },
        };

        let state_file = self.config.read().await.state_file.clone();
        let mut st = self.state.write().await;
        st.changelogs.insert(id.to_string(), report.clone());
        st.save_atomic(&state_file).map_err(ApiError::internal)?;
        Ok(report)
    }

    pub async fn patch_app(&self, id: &str, patch: AppPatch) -> Result<App, ApiError> {
        let state_file = {
            let mut cfg = self.config.write().await;
            let ov = cfg.apps.entry(id.to_string()).or_default();
            if let Some(v) = patch.auto_update {
                ov.auto_update = Some(v);
            }
            if let Some(v) = patch.ignored {
                ov.ignored = v;
            }
            if let Some(s) = patch.slug {
                ov.slug = (!s.trim().is_empty()).then(|| s.trim().to_string());
            }
            cfg.save_atomic(&self.config_path)
                .map_err(ApiError::internal)?;
            cfg.state_file.clone()
        };
        let mut st = self.state.write().await;
        let app = st
            .apps
            .get_mut(id)
            .ok_or_else(|| ApiError::not_found(format!("app '{id}' not found")))?;
        if let Some(v) = patch.auto_update {
            app.auto_update = v;
        }
        if let Some(v) = patch.ignored {
            app.ignored = v;
        }
        let out = app.clone();
        st.save_atomic(&state_file).map_err(ApiError::internal)?;
        Ok(out)
    }

    pub async fn self_status(&self) -> SelfStatusView {
        let auto_update = self.config.read().await.self_auto_update;
        let mut state = self.state.read().await.self_update.clone();
        state.updating = self.is_self_updating() || state.updating;
        SelfStatusView { state, auto_update }
    }

    pub async fn check_self(&self) -> Result<SelfStatusView, ApiError> {
        let (repo, state_file, auto_update) = {
            let cfg = self.config.read().await;
            (
                cfg.self_repo(),
                cfg.state_file.clone(),
                cfg.self_auto_update,
            )
        };
        let prev = self.state.read().await.self_update.clone();
        let next = self_update::check_latest(
            &self.community.forge,
            &repo,
            &self.self_target.current_version,
            &prev,
        )
        .await;
        let mut st = self.state.write().await;
        st.self_update = next;
        st.save_atomic(&state_file).map_err(ApiError::internal)?;
        let mut out = st.self_update.clone();
        out.updating = self.is_self_updating();
        Ok(SelfStatusView {
            state: out,
            auto_update,
        })
    }

    pub async fn self_changelog(&self, refresh: bool) -> Result<Changelog, ApiError> {
        let (repo, state_file) = {
            let cfg = self.config.read().await;
            (cfg.self_repo(), cfg.state_file.clone())
        };
        let current = self.self_target.current_version.clone();
        let latest = self.state.read().await.self_update.latest_version.clone();

        if !refresh {
            let st = self.state.read().await;
            if let Some(c) = &st.self_changelog {
                let fresh = (Utc::now() - c.fetched_at).num_seconds() < 3600;
                if fresh
                    && c.from_version.as_deref() == Some(current.as_str())
                    && c.to_version == latest
                {
                    return Ok(c.clone());
                }
            }
        }

        let spec = self_update::self_forge_ref(&repo);
        let report = self
            .community
            .forge
            .changelog("self", "logpose", &spec, Some(&current), latest.as_deref())
            .await
            .map_err(ApiError::internal)?;

        let mut st = self.state.write().await;
        st.self_changelog = Some(report.clone());
        st.save_atomic(&state_file).map_err(ApiError::internal)?;
        Ok(report)
    }

    pub async fn self_log(&self) -> serde_json::Value {
        let st = self.state.read().await.self_update.clone();
        let updating = self.is_self_updating() || st.updating;
        let log = if updating {
            self.self_live_log
                .read()
                .unwrap()
                .clone()
                .or(st.last_log)
                .unwrap_or_default()
        } else {
            st.last_log.unwrap_or_default()
        };
        json!({
            "updating": updating,
            "status": st.status,
            "log": log,
        })
    }

    pub async fn should_auto_self_update(&self) -> bool {
        if self.is_self_updating() {
            return false;
        }
        let st = self.state.read().await;
        st.self_update.status == UpdateStatus::UpdateAvailable
            && st.self_update.latest_version.is_some()
            && st.self_update.pending_restart_version != st.self_update.latest_version
    }

    async fn acquire_self_update_guard(&self) -> Result<SelfUpdateGuard, ApiError> {
        let updating_apps = self.updating.lock().await;
        if !updating_apps.is_empty() {
            return Err(ApiError::conflict(
                "cannot self-update while app updates are running",
            ));
        }
        if self
            .self_updating
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(ApiError::conflict(
                "logpose self-update already in progress",
            ));
        }
        let start_msg = format!(
            "[{}] Starting LogPose self-update...\n",
            Utc::now().to_rfc3339()
        );
        *self.self_live_log.write().unwrap() = Some(start_msg.clone());
        {
            let mut st = self.state.write().await;
            st.self_update.updating = true;
            st.self_update.last_log = Some(start_msg);
        }
        Ok(SelfUpdateGuard {
            updating: self.self_updating.clone(),
            live_log: self.self_live_log.clone(),
        })
    }

    async fn run_self_update_with_guard(
        &self,
        guard: SelfUpdateGuard,
        force: bool,
        restart_mode: RestartMode,
    ) -> Result<SelfStatusView, ApiError> {
        let (repo, state_file, auto_update) = {
            let cfg = self.config.read().await;
            (
                cfg.self_repo(),
                cfg.state_file.clone(),
                cfg.self_auto_update,
            )
        };
        let live_ref = self.self_live_log.clone();
        let on_log: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text| {
            *live_ref.write().unwrap() = Some(text);
        });

        let outcome = self_update::perform_update(
            &self.community.forge,
            &repo,
            &self.self_target,
            force,
            restart_mode,
            on_log,
        )
        .await;

        match outcome {
            Ok(outcome) => {
                let mut st = self.state.write().await;
                st.self_update.last_log = Some(outcome.log);
                st.self_update.latest_version = Some(outcome.target_version.clone());
                st.self_update.latest_tag = Some(outcome.target_tag.clone());
                st.self_update.release_url = Some(outcome.release_url.clone());
                st.self_update.updating = false;
                if outcome.updated {
                    st.self_update.last_updated_at = Some(Utc::now());
                    st.self_update.pending_restart_version = Some(outcome.target_version.clone());
                    st.self_update.detail = Some(
                        if outcome.service_active && restart_mode != RestartMode::None {
                            format!("Installed {} — restarting...", outcome.target_version)
                        } else {
                            format!("Installed {} — restart required", outcome.target_version)
                        },
                    );
                    st.self_changelog = None;
                } else {
                    st.self_update.status = UpdateStatus::UpToDate;
                    st.self_update.detail =
                        Some(format!("Up to date ({})", self.self_target.current_version));
                    st.self_update.compare_url = None;
                }
                st.save_atomic(&state_file).map_err(ApiError::internal)?;
                let out_state = st.self_update.clone();
                drop(st);
                drop(guard);
                if outcome.updated
                    && outcome.service_active
                    && restart_mode == RestartMode::Delayed
                    && self.self_target.allow_restart
                {
                    self_update::spawn_delayed_restart(
                        self.self_target.service_name.clone(),
                        outcome.unit_updated,
                    );
                }
                Ok(SelfStatusView {
                    state: out_state,
                    auto_update,
                })
            }
            Err(err) => {
                let partial = self.self_live_log.read().unwrap().clone();
                let log_text = match partial {
                    Some(mut p) => {
                        if !p.ends_with('\n') {
                            p.push('\n');
                        }
                        p.push_str(&format!("ERROR: {err}\n"));
                        p
                    }
                    None => format!("ERROR: {err}\n"),
                };
                let mut st = self.state.write().await;
                st.self_update.updating = false;
                st.self_update.status = UpdateStatus::Error;
                st.self_update.detail = Some(err.to_string());
                st.self_update.last_log = Some(log_text);
                let _ = st.save_atomic(&state_file);
                drop(st);
                drop(guard);
                Err(ApiError::internal(err))
            }
        }
    }

    pub async fn run_self_update(
        &self,
        force: bool,
        restart_mode: RestartMode,
    ) -> Result<SelfStatusView, ApiError> {
        let guard = self.acquire_self_update_guard().await?;
        self.run_self_update_with_guard(guard, force, restart_mode)
            .await
    }

    pub async fn spawn_self_update(self: &Arc<Self>, force: bool) -> Result<(), ApiError> {
        let guard = self.acquire_self_update_guard().await?;
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(err) = me
                .run_self_update_with_guard(guard, force, RestartMode::Delayed)
                .await
            {
                tracing::warn!(error = %err.1, "background self-update failed");
            }
        });
        Ok(())
    }

    pub async fn homarr_widget_status(&self) -> serde_json::Value {
        let cfg = self.config.read().await;
        let st = self.state.read().await.homarr_sync.clone();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "configured": cfg.homarr_sync_configured(),
            "auto_sync": cfg.homarr_auto_sync,
            "widget_id": st.widget_id.or_else(|| cfg.homarr_widget_id()),
            "synced_version": st.synced_version,
            "last_synced_at": st.last_synced_at,
            "last_error": st.last_error,
        })
    }

    pub async fn sync_homarr_widget(
        &self,
    ) -> Result<crate::integrations::homarr::SyncOutcome, ApiError> {
        let (homarr_url, api_key, cfg_widget_id, base_url, use_bearer, state_file) = {
            let cfg = self.config.read().await;
            (
                cfg.homarr_url(),
                cfg.homarr_api_key(),
                cfg.homarr_widget_id(),
                cfg.homarr_base_url(None),
                cfg.auth_token().is_some(),
                cfg.state_file.clone(),
            )
        };
        let (Some(homarr_url), Some(api_key)) = (homarr_url, api_key) else {
            return Err(ApiError::bad_request(
                "homarr_url and homarr_api_key must be configured",
            ));
        };

        let manifest = crate::integrations::homarr::build_widget(&base_url, use_bearer);
        let cached_id = self.state.read().await.homarr_sync.widget_id.clone();
        let preferred_id = cfg_widget_id.as_deref().or(cached_id.as_deref());

        let mut res = crate::integrations::homarr::sync_widget_to_homarr(
            &self.community.forge.http,
            &homarr_url,
            &api_key,
            preferred_id,
            &manifest,
        )
        .await;

        if cfg_widget_id.is_none() && cached_id.is_some() {
            if let Err(err) = &res {
                let msg = err.to_string();
                if msg.contains("404") || msg.contains("NOT_FOUND") {
                    res = crate::integrations::homarr::sync_widget_to_homarr(
                        &self.community.forge.http,
                        &homarr_url,
                        &api_key,
                        None,
                        &manifest,
                    )
                    .await;
                }
            }
        }

        match res {
            Ok(outcome) => {
                let mut st = self.state.write().await;
                st.homarr_sync.widget_id = Some(outcome.widget_id.clone());
                st.homarr_sync.synced_version = Some(outcome.version.clone());
                st.homarr_sync.last_synced_at = Some(outcome.synced_at);
                st.homarr_sync.last_error = None;
                st.save_atomic(&state_file).map_err(ApiError::internal)?;
                Ok(outcome)
            }
            Err(err) => {
                let mut st = self.state.write().await;
                st.homarr_sync.last_error = Some(err.to_string());
                let _ = st.save_atomic(&state_file);
                Err(ApiError::internal(err))
            }
        }
    }

    pub async fn patch_settings(&self, patch: SettingsPatch) -> Result<SettingsView, ApiError> {
        let mut cfg = self.config.write().await;
        if let Some(v) = patch.auto_update {
            cfg.auto_update = v;
        }
        if let Some(v) = patch.self_auto_update {
            cfg.self_auto_update = v;
        }
        if let Some(v) = patch.homarr_auto_sync {
            cfg.homarr_auto_sync = v;
        }
        if let Some(m) = patch.check_interval_minutes {
            if m == 0 || m > 10_080 {
                return Err(ApiError::bad_request(
                    "check_interval_minutes must be 1..=10080",
                ));
            }
            cfg.check_interval_minutes = m;
        }
        cfg.save_atomic(&self.config_path)
            .map_err(ApiError::internal)?;
        Ok(SettingsView {
            auto_update: cfg.auto_update,
            self_auto_update: cfg.self_auto_update,
            homarr_auto_sync: cfg.homarr_auto_sync,
            check_interval_minutes: cfg.check_interval_minutes,
        })
    }

    pub fn start_scheduler(self: Arc<Self>) {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let should_sync = {
                let cfg = self.config.read().await;
                let st = self.state.read().await;
                cfg.homarr_auto_sync
                    && cfg.homarr_sync_configured()
                    && st.homarr_sync.synced_version.as_deref() != Some(env!("CARGO_PKG_VERSION"))
            };
            if should_sync {
                match self.sync_homarr_widget().await {
                    Ok(outcome) => tracing::info!(
                        widget_id = %outcome.widget_id,
                        version = %outcome.version,
                        "synced Homarr custom widget"
                    ),
                    Err(err) => tracing::warn!(
                        error = %err.1,
                        "failed to auto-sync Homarr custom widget"
                    ),
                }
            }
            loop {
                let (interval, auto, self_auto) = {
                    let c = self.config.read().await;
                    (c.check_interval_minutes, c.auto_update, c.self_auto_update)
                };
                let due = self
                    .state
                    .read()
                    .await
                    .last_check
                    .is_none_or(|t| (Utc::now() - t).num_seconds() >= (interval as i64) * 60);
                if due && !self.is_checking() {
                    if let Ok(apps) = self.check_all().await {
                        let has_app_updates = apps.iter().any(|a| {
                            !a.ignored && a.auto_update && a.status == UpdateStatus::UpdateAvailable
                        });
                        let has_self_update = self_auto && self.should_auto_self_update().await;
                        if auto && (has_app_updates || has_self_update) {
                            let _ = self.update_all(true).await;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
    }
}

fn de_opt_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumOrStr {
        Num(u64),
        Str(String),
    }
    Ok(match Option::<NumOrStr>::deserialize(d)? {
        None => None,
        Some(NumOrStr::Num(n)) => Some(n),
        Some(NumOrStr::Str(s)) => Some(s.trim().parse::<u64>().map_err(de::Error::custom)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_patch_parses_int_and_string() {
        let a: SettingsPatch = serde_json::from_str(r#"{"check_interval_minutes": 60}"#).unwrap();
        let b: SettingsPatch =
            serde_json::from_str(r#"{"check_interval_minutes": "180"}"#).unwrap();
        assert_eq!(a.check_interval_minutes, Some(60));
        assert_eq!(b.check_interval_minutes, Some(180));
    }
}
