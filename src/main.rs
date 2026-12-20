mod api;
mod app;
mod community;
mod config;
mod forge;
mod integrations;
mod providers;
mod self_update;

use crate::app::Engine;
use crate::community::CommunityScripts;
use crate::config::Config;
use crate::forge::ForgeClient;
use crate::integrations::homarr::build_widget;
use crate::providers::build_provider;
use crate::self_update::RestartMode;
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "logpose",
    version,
    about = "Standalone Community Scripts updater & Homarr v2 integration"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start HTTP API server and scheduler
    Serve {
        #[arg(
            short,
            long,
            default_value = "/etc/logpose/config.toml",
            env = "LOGPOSE_CONFIG"
        )]
        config: PathBuf,
        #[arg(long)]
        provider: Option<String>,
    },
    /// Discover apps (no tags required) and check for updates
    Check {
        #[arg(
            short,
            long,
            default_value = "/etc/logpose/config.toml",
            env = "LOGPOSE_CONFIG"
        )]
        config: PathBuf,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print release changelog for a workload
    Changelog {
        id: String,
        #[arg(
            short,
            long,
            default_value = "/etc/logpose/config.toml",
            env = "LOGPOSE_CONFIG"
        )]
        config: PathBuf,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        refresh: bool,
    },
    /// Update one workload or all outdated workloads
    Update {
        id: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(
            short,
            long,
            default_value = "/etc/logpose/config.toml",
            env = "LOGPOSE_CONFIG"
        )]
        config: PathBuf,
        #[arg(long)]
        provider: Option<String>,
    },
    /// Export or sync unified Homarr v2 Custom Widget JSON manifest
    Homarr {
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        no_auth: bool,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        sync: bool,
        #[arg(long, env = "HOMARR_URL")]
        homarr_url: Option<String>,
        #[arg(long, env = "HOMARR_API_KEY")]
        homarr_api_key: Option<String>,
        #[arg(long, env = "HOMARR_WIDGET_ID")]
        widget_id: Option<String>,
        #[arg(
            short,
            long,
            default_value = "/etc/logpose/config.toml",
            env = "LOGPOSE_CONFIG"
        )]
        config: PathBuf,
    },
    /// Check for or install LogPose self-updates from GitHub Releases
    SelfUpdate {
        #[arg(long)]
        check: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_restart: bool,
        #[arg(
            short,
            long,
            default_value = "/etc/logpose/config.toml",
            env = "LOGPOSE_CONFIG"
        )]
        config: PathBuf,
    },
    /// Generate starter config.toml
    #[command(alias = "init-config")]
    Init {
        #[arg(short, long, default_value = "/etc/logpose/config.toml")]
        out: PathBuf,
        #[arg(long)]
        force: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    match Cli::parse().cmd {
        Cmd::Serve { config, provider } => {
            let engine = init_engine(&config, provider)?;
            let bind = engine.config.read().await.bind.clone();
            let app = api::router(engine.clone());
            engine.start_scheduler();
            let listener = tokio::net::TcpListener::bind(&bind)
                .await
                .with_context(|| format!("failed to bind {bind}"))?;
            tracing::info!(%bind, "logpose listening");
            axum::serve(listener, app).await?;
        }
        Cmd::Check {
            config,
            provider,
            json,
        } => {
            let engine = init_engine(&config, provider)?;
            let apps = engine.check_all().await.map_err(|e| anyhow::anyhow!(e.1))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&apps)?);
            } else {
                println!(
                    "{:<6} {:<18} {:<16} {:<10} {:<10} {:<18} {:<5} DETECTED",
                    "ID", "NAME", "SLUG", "CURRENT", "LATEST", "STATUS", "AUTO"
                );
                for a in apps {
                    println!(
                        "{:<6} {:<18} {:<16} {:<10} {:<10} {:<18} {:<5} {}",
                        a.id,
                        a.name,
                        a.slug,
                        a.current_version.as_deref().unwrap_or("—"),
                        a.latest_version.as_deref().unwrap_or("—"),
                        a.status,
                        if a.auto_update { "on" } else { "off" },
                        a.detection
                    );
                }
            }
        }
        Cmd::Changelog {
            id,
            config,
            provider,
            refresh,
        } => {
            let engine = init_engine(&config, provider)?;
            if !engine.state.read().await.apps.contains_key(&id) {
                let _ = engine.check_all().await.map_err(|e| anyhow::anyhow!(e.1))?;
            }
            let cl = engine
                .changelog(&id, refresh)
                .await
                .map_err(|e| anyhow::anyhow!(e.1))?;
            println!(
                "{} (#{}) {} -> {}",
                cl.slug,
                cl.id,
                cl.from_version.as_deref().unwrap_or("?"),
                cl.to_version.as_deref().unwrap_or("?")
            );
            if let Some(u) = cl.compare_url {
                println!("Compare: {u}");
            }
            if let Some(w) = cl.warning {
                println!("Warning: {w}");
            }
            println!("\n{}", cl.summary);
        }
        Cmd::Update {
            id,
            all,
            config,
            provider,
        } => {
            if id.is_none() && !all {
                bail!("specify <id> or --all");
            }
            let engine = init_engine(&config, provider)?;
            let _ = engine.check_all().await.map_err(|e| anyhow::anyhow!(e.1))?;
            if all {
                let ids = engine
                    .update_all(false)
                    .await
                    .map_err(|e| anyhow::anyhow!(e.1))?;
                println!("Updated {} app(s): {:?}", ids.len(), ids);
            } else {
                let app = engine
                    .update_one(&id.unwrap())
                    .await
                    .map_err(|e| anyhow::anyhow!(e.1))?;
                println!("{} ({}): {}", app.name, app.id, app.status);
                if let Some(log) = app.last_log {
                    print!("{log}");
                }
            }
        }
        Cmd::Homarr {
            base_url,
            no_auth,
            out,
            sync,
            homarr_url,
            homarr_api_key,
            widget_id,
            config,
        } => {
            let cfg = Config::load_or_default(&config)?;
            let url = cfg.homarr_base_url(base_url.as_deref());
            let bearer = !no_auth && cfg.auth_token().is_some();
            let val = build_widget(&url, bearer);
            if sync {
                let target_url = homarr_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| cfg.homarr_url())
                    .ok_or_else(|| anyhow::anyhow!("set --homarr-url or homarr_url in config"))?;
                let api_key = homarr_api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| cfg.homarr_api_key())
                    .ok_or_else(|| {
                        anyhow::anyhow!("set --homarr-api-key or homarr_api_key in config")
                    })?;
                let wid = widget_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| cfg.homarr_widget_id());
                let http = reqwest::Client::builder()
                    .user_agent("logpose")
                    .timeout(std::time::Duration::from_secs(15))
                    .build()?;
                let outcome = crate::integrations::homarr::sync_widget_to_homarr(
                    &http,
                    &target_url,
                    &api_key,
                    wid.as_deref(),
                    &val,
                )
                .await?;
                println!(
                    "Synced Homarr widget {} to v{} ({})",
                    outcome.widget_id, outcome.version, outcome.management_path
                );
            } else {
                let json = serde_json::to_string_pretty(&val)?;
                if let Some(target) = out {
                    let path = if target.is_dir() {
                        target.join("logpose.json")
                    } else {
                        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty())
                        {
                            std::fs::create_dir_all(parent)?;
                        }
                        target
                    };
                    std::fs::write(&path, json)?;
                    println!("Wrote {}", path.display());
                } else {
                    println!("{json}");
                }
            }
        }
        Cmd::SelfUpdate {
            check,
            force,
            json,
            no_restart,
            config,
        } => {
            let engine = init_engine(&config, None)?;
            if check {
                let st = engine
                    .check_self()
                    .await
                    .map_err(|e| anyhow::anyhow!(e.1))?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&st)?);
                } else {
                    match st.state.latest_version.as_deref() {
                        Some(latest) => println!(
                            "LogPose v{} -> v{} ({})",
                            st.state.current_version, latest, st.state.status
                        ),
                        None => println!(
                            "LogPose v{} ({})",
                            st.state.current_version, st.state.status
                        ),
                    }
                    if let Some(url) = st.state.release_url {
                        println!("Release: {url}");
                    }
                    if let Some(detail) = st.state.detail {
                        println!("{detail}");
                    }
                }
            } else {
                let mode = if no_restart {
                    RestartMode::None
                } else {
                    RestartMode::Immediate
                };
                let st = engine
                    .run_self_update(force, mode)
                    .await
                    .map_err(|e| anyhow::anyhow!(e.1))?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&st)?);
                } else {
                    println!(
                        "LogPose v{} ({})",
                        st.state.current_version,
                        st.state.detail.as_deref().unwrap_or("done")
                    );
                    if let Some(log) = st.state.last_log {
                        print!("{log}");
                    }
                }
            }
        }
        Cmd::Init { out, force } => {
            if out.exists() && !force {
                bail!("{} already exists (use --force)", out.display());
            }
            let tok = format!("lp_{}", Uuid::new_v4().simple());
            config::write_atomic(&out, Config::example_toml(&tok).as_bytes())?;
            println!("Wrote {}\nauth_token = {tok}", out.display());
        }
    }
    Ok(())
}

fn init_engine(config_path: &Path, provider_override: Option<String>) -> Result<Arc<Engine>> {
    let mut cfg = Config::load_or_default(config_path)?;
    if let Some(kind) = provider_override {
        cfg.provider = kind;
    }
    let provider = build_provider(&cfg.provider)?;
    let forge = ForgeClient::new(cfg.github_token(), cfg.gitlab_token())?;
    let community = CommunityScripts::new(cfg.community_scripts_url.clone(), forge);
    Engine::new(config_path.to_path_buf(), cfg, provider, community)
}
