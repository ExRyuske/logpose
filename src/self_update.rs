use crate::config::{write_atomic, SelfUpdateState, UpdateStatus};
use crate::forge::{guess_tag, normalize_version, ForgeClient, ForgeKind, ForgeRef};
use anyhow::{bail, Context, Result};
use chrono::Utc;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct SelfUpdateTarget {
    pub exe_path: PathBuf,
    pub service_name: String,
    pub service_path: Option<PathBuf>,
    pub allow_restart: bool,
    pub current_version: String,
}

impl SelfUpdateTarget {
    pub fn system() -> Self {
        let exe_path = std::env::current_exe()
            .ok()
            .map(|p| fs::canonicalize(&p).unwrap_or(p))
            .map(strip_deleted_suffix)
            .unwrap_or_else(|| PathBuf::from("/usr/local/bin/logpose"));
        let service_name = std::env::var("LOGPOSE_SERVICE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "logpose.service".into());
        let service_path = Some(PathBuf::from(format!("/etc/systemd/system/{service_name}")));
        Self {
            exe_path,
            service_name,
            service_path,
            allow_restart: true,
            current_version: env!("CARGO_PKG_VERSION").into(),
        }
    }
}

fn strip_deleted_suffix(path: PathBuf) -> PathBuf {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return path;
    };
    if let Some(stripped) = name.strip_suffix(" (deleted)") {
        path.with_file_name(stripped)
    } else {
        path
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartMode {
    None,
    Immediate,
    Delayed,
}

pub fn self_forge_ref(repo: &str) -> ForgeRef {
    ForgeRef {
        forge: ForgeKind::GitHub,
        repo: repo.to_string(),
        is_tag: false,
        tag_prefix: None,
        version_key: "logpose".into(),
    }
}

fn parse_semver(raw: &str) -> Option<((u64, u64, u64), bool)> {
    let norm = normalize_version(raw, None);
    let no_build = norm.split('+').next().unwrap_or(&norm);
    let (core, has_pre) = match no_build.split_once('-') {
        Some((c, pre)) => (c, !pre.is_empty()),
        None => (no_build, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(((major, minor, patch), has_pre))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some((cur_core, cur_pre)), Some((lat_core, lat_pre))) => {
            if lat_core > cur_core {
                true
            } else if lat_core < cur_core {
                false
            } else {
                cur_pre && !lat_pre
            }
        }
        _ => normalize_version(current, None) != normalize_version(latest, None),
    }
}

pub fn asset_name() -> Result<String> {
    if std::env::consts::OS != "linux" {
        bail!(
            "self-update is supported on Linux only (got {})",
            std::env::consts::OS
        );
    }
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => bail!("unsupported architecture for self-update: {other}"),
    };
    Ok(format!("logpose-linux-{arch}.tar.gz"))
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{word:08x}");
    }
    out
}

pub fn parse_sha256_file(content: &str, asset_name: &str) -> Result<String> {
    let lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        bail!("SHA-256 checksum file is empty");
    }

    let mut matched = None;
    for line in &lines {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if let Some(raw_name) = parts.next() {
            let clean = raw_name.trim_start_matches('*').trim_start_matches("./");
            if clean == asset_name {
                matched = Some(hash);
                break;
            }
        }
    }

    let chosen = match matched {
        Some(h) => h,
        None if lines.len() == 1 => lines[0]
            .split_whitespace()
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing hash in SHA-256 file"))?,
        None => bail!("no SHA-256 entry matching {asset_name}"),
    };

    if chosen.len() != 64 || !chosen.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("invalid SHA-256 digest '{chosen}'");
    }
    Ok(chosen.to_ascii_lowercase())
}

pub async fn check_latest(
    forge: &ForgeClient,
    repo: &str,
    current_version: &str,
    prev: &SelfUpdateState,
) -> SelfUpdateState {
    let spec = self_forge_ref(repo);
    let mut next = SelfUpdateState {
        repo: repo.to_string(),
        current_version: current_version.to_string(),
        latest_version: prev.latest_version.clone(),
        latest_tag: prev.latest_tag.clone(),
        status: prev.status,
        detail: prev.detail.clone(),
        release_url: prev.release_url.clone(),
        compare_url: prev.compare_url.clone(),
        updating: prev.updating,
        pending_restart_version: prev.pending_restart_version.clone(),
        last_checked_at: Some(Utc::now()),
        last_updated_at: prev.last_updated_at,
        last_log: prev.last_log.clone(),
    };

    match forge.latest_version(&spec).await {
        Ok(latest) => {
            next.latest_version = Some(latest.version.clone());
            next.latest_tag = Some(latest.tag.clone());
            next.release_url = Some(latest.url);
            if is_newer_version(current_version, &latest.version) {
                next.status = UpdateStatus::UpdateAvailable;
                next.detail = Some(format!("{current_version} -> {}", latest.version));
                next.compare_url =
                    Some(forge.compare_url(&spec, &guess_tag(current_version), &latest.tag));
            } else {
                next.status = UpdateStatus::UpToDate;
                next.compare_url = None;
                next.detail = Some(if current_version == latest.version {
                    format!("Up to date ({current_version})")
                } else {
                    format!(
                        "Up to date ({current_version}; latest release {})",
                        latest.version
                    )
                });
            }
        }
        Err(err) => {
            next.status = UpdateStatus::Error;
            next.detail = Some(err.to_string());
        }
    }
    next
}

pub struct InstallOutcome {
    pub updated: bool,
    pub target_version: String,
    pub target_tag: String,
    pub release_url: String,
    pub unit_updated: bool,
    pub service_active: bool,
    pub log: String,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn push_log(log: &mut String, on_log: &Arc<dyn Fn(String) + Send + Sync>, line: &str) {
    log.push_str(line);
    log.push('\n');
    on_log(log.clone());
}

async fn is_service_active(service_name: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", service_name])
        .status()
        .await
        .is_ok_and(|s| s.success())
}

pub async fn perform_update(
    forge: &ForgeClient,
    repo: &str,
    target: &SelfUpdateTarget,
    force: bool,
    restart_mode: RestartMode,
    on_log: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<InstallOutcome> {
    let mut log = String::new();
    let spec = self_forge_ref(repo);
    push_log(
        &mut log,
        &on_log,
        &format!(
            "[{}] Starting LogPose self-update (current v{})...",
            Utc::now().to_rfc3339(),
            target.current_version
        ),
    );

    let latest = forge
        .latest_version(&spec)
        .await
        .with_context(|| format!("failed to check latest release for {repo}"))?;

    if !force && !is_newer_version(&target.current_version, &latest.version) {
        push_log(
            &mut log,
            &on_log,
            &format!(
                "Already up to date (v{}; latest v{}).",
                target.current_version, latest.version
            ),
        );
        return Ok(InstallOutcome {
            updated: false,
            target_version: latest.version,
            target_tag: latest.tag,
            release_url: latest.url,
            unit_updated: false,
            service_active: false,
            log,
        });
    }

    let asset = asset_name()?;
    let sha_asset = format!("{asset}.sha256");

    push_log(
        &mut log,
        &on_log,
        &format!("Downloading {asset} ({})...", latest.tag),
    );
    let tarball = forge
        .download_github_release_asset(repo, &latest.tag, &asset)
        .await?;

    push_log(&mut log, &on_log, &format!("Downloading {sha_asset}..."));
    let sha_bytes = forge
        .download_github_release_asset(repo, &latest.tag, &sha_asset)
        .await?;
    let sha_text = std::str::from_utf8(&sha_bytes).context("SHA-256 file is not valid UTF-8")?;
    let expected = parse_sha256_file(sha_text, &asset)?;
    let actual = sha256_hex(&tarball);
    if actual != expected {
        bail!("SHA-256 mismatch for {asset}: expected {expected}, got {actual}");
    }
    push_log(
        &mut log,
        &on_log,
        &format!("SHA-256 verified ({}...)", &actual[..12]),
    );

    let tmp_dir = std::env::temp_dir().join(format!("logpose-self-update-{}", Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir)
        .with_context(|| format!("failed to create temp dir {}", tmp_dir.display()))?;
    let _tmp_guard = TempDirGuard(tmp_dir.clone());

    let archive_path = tmp_dir.join(&asset);
    fs::write(&archive_path, &tarball)
        .with_context(|| format!("failed to write {}", archive_path.display()))?;
    let extract_dir = tmp_dir.join("extract");
    fs::create_dir_all(&extract_dir)
        .with_context(|| format!("failed to create {}", extract_dir.display()))?;

    push_log(&mut log, &on_log, "Extracting archive...");
    let tar_out = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(&extract_dir)
        .output()
        .await
        .context("failed to run tar")?;
    if !tar_out.status.success() {
        let stderr = String::from_utf8_lossy(&tar_out.stderr);
        let stdout = String::from_utf8_lossy(&tar_out.stdout);
        bail!(
            "tar extraction failed ({}): {}{}",
            tar_out.status,
            stderr.trim(),
            stdout.trim()
        );
    }

    let extracted_bin = extract_dir.join("logpose");
    let meta = fs::symlink_metadata(&extracted_bin)
        .with_context(|| format!("extracted binary missing: {}", extracted_bin.display()))?;
    if !meta.file_type().is_file() {
        bail!("extracted logpose entry is not a regular file");
    }
    fs::set_permissions(&extracted_bin, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("failed to chmod {}", extracted_bin.display()))?;

    let ver_out = Command::new(&extracted_bin)
        .arg("--version")
        .output()
        .await
        .context("failed to execute extracted binary with --version")?;
    let ver_stdout = String::from_utf8_lossy(&ver_out.stdout);
    let ver_stderr = String::from_utf8_lossy(&ver_out.stderr);
    if !ver_out.status.success() || !ver_stdout.to_ascii_lowercase().contains("logpose") {
        bail!(
            "extracted binary verification failed ({}): {} {}",
            ver_out.status,
            ver_stdout.trim(),
            ver_stderr.trim()
        );
    }
    push_log(
        &mut log,
        &on_log,
        &format!("Verified binary: {}", ver_stdout.trim()),
    );

    let bin_bytes = fs::read(&extracted_bin)
        .with_context(|| format!("failed to read {}", extracted_bin.display()))?;
    let parent = target
        .exe_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("failed to create {}", parent.display()))?;
    let file_name = target
        .exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("logpose");
    let staged = parent.join(format!(".{file_name}.new.{}", Uuid::new_v4()));
    let install_res = (|| -> Result<()> {
        fs::write(&staged, &bin_bytes)
            .with_context(|| format!("failed to write {}", staged.display()))?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("failed to chmod {}", staged.display()))?;
        fs::rename(&staged, &target.exe_path).with_context(|| {
            format!(
                "failed to replace {} with {}",
                target.exe_path.display(),
                staged.display()
            )
        })?;
        Ok(())
    })();
    if let Err(err) = install_res {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }
    push_log(
        &mut log,
        &on_log,
        &format!("Installed binary to {}", target.exe_path.display()),
    );

    let mut unit_updated = false;
    if let Some(svc_path) = &target.service_path {
        if svc_path.exists() {
            let extracted_unit = extract_dir.join("deploy").join("logpose.service");
            if let Ok(unit_meta) = fs::symlink_metadata(&extracted_unit) {
                if unit_meta.file_type().is_file() {
                    match (fs::read(&extracted_unit), fs::read(svc_path)) {
                        (Ok(new_bytes), Ok(old_bytes)) if new_bytes != old_bytes => {
                            match write_atomic(svc_path, &new_bytes).and_then(|()| {
                                fs::set_permissions(svc_path, fs::Permissions::from_mode(0o644))
                                    .with_context(|| {
                                        format!("failed to chmod {}", svc_path.display())
                                    })
                            }) {
                                Ok(()) => {
                                    unit_updated = true;
                                    push_log(
                                        &mut log,
                                        &on_log,
                                        &format!("Updated systemd unit at {}", svc_path.display()),
                                    );
                                }
                                Err(err) => {
                                    push_log(
                                        &mut log,
                                        &on_log,
                                        &format!(
                                            "Warning: failed to update {}: {err}",
                                            svc_path.display()
                                        ),
                                    );
                                }
                            }
                        }
                        (Err(err), _) => {
                            push_log(
                                &mut log,
                                &on_log,
                                &format!("Warning: failed to read extracted unit file: {err}"),
                            );
                        }
                        (_, Err(err)) => {
                            push_log(
                                &mut log,
                                &on_log,
                                &format!("Warning: failed to read {}: {err}", svc_path.display()),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let mut service_active = false;
    if target.allow_restart && restart_mode != RestartMode::None {
        service_active = is_service_active(&target.service_name).await;
        match restart_mode {
            RestartMode::Immediate => {
                if service_active {
                    push_log(&mut log, &on_log, "Reloading systemd daemon...");
                    let _ = Command::new("systemctl")
                        .arg("daemon-reload")
                        .status()
                        .await;
                    push_log(
                        &mut log,
                        &on_log,
                        &format!("Restarting {}...", target.service_name),
                    );
                    let status = Command::new("systemctl")
                        .args(["restart", &target.service_name])
                        .status()
                        .await
                        .with_context(|| format!("failed to restart {}", target.service_name))?;
                    if !status.success() {
                        bail!(
                            "systemctl restart {} exited with {status}",
                            target.service_name
                        );
                    }
                    push_log(
                        &mut log,
                        &on_log,
                        &format!("Restarted {}.", target.service_name),
                    );
                } else {
                    push_log(
                        &mut log,
                        &on_log,
                        &format!(
                            "Updated binary; {} is not active (restart manually if running).",
                            target.service_name
                        ),
                    );
                }
            }
            RestartMode::Delayed => {
                if service_active {
                    push_log(
                        &mut log,
                        &on_log,
                        &format!("Restarting {} in 2s...", target.service_name),
                    );
                } else {
                    push_log(
                        &mut log,
                        &on_log,
                        &format!(
                            "Updated binary; {} is not active (restart manually).",
                            target.service_name
                        ),
                    );
                }
            }
            RestartMode::None => {}
        }
    }

    Ok(InstallOutcome {
        updated: true,
        target_version: latest.version,
        target_tag: latest.tag,
        release_url: latest.url,
        unit_updated,
        service_active,
        log,
    })
}

pub fn spawn_delayed_restart(service_name: String, unit_updated: bool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if unit_updated {
            let _ = Command::new("systemctl")
                .arg("daemon-reload")
                .status()
                .await;
        }
        let _ = Command::new("systemctl")
            .args(["--no-block", "restart", &service_name])
            .status()
            .await;
    });
}

#[cfg(test)]
pub fn build_test_archive(version: &str, unit_content: &str) -> (Vec<u8>, String) {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage");
    fs::create_dir_all(stage.join("deploy")).unwrap();
    let bin = stage.join("logpose");
    fs::write(&bin, format!("#!/bin/sh\necho \"logpose {version}\"\n")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(stage.join("deploy").join("logpose.service"), unit_content).unwrap();

    let asset = asset_name().unwrap();
    let archive = dir.path().join(&asset);
    let status = std::process::Command::new("tar")
        .args(["-C"])
        .arg(&stage)
        .arg("-czf")
        .arg(&archive)
        .arg(".")
        .status()
        .unwrap();
    assert!(status.success(), "tar failed to create test archive");
    let bytes = fs::read(&archive).unwrap();
    let sha = format!("{}  {asset}\n", sha256_hex(&bytes));
    (bytes, sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::ForgeEndpoints;
    use axum::http::{header, StatusCode};
    use axum::routing::get;
    use axum::Router;

    async fn spawn_release_server(
        tag: &'static str,
        archive: Vec<u8>,
        sha: String,
    ) -> (String, String) {
        let asset = asset_name().unwrap();
        let sha_asset = format!("{asset}.sha256");
        let asset_route = format!("/gh-web/ExRyuske/logpose/releases/download/{tag}/{asset}");
        let sha_route = format!("/gh-web/ExRyuske/logpose/releases/download/{tag}/{sha_asset}");

        let app = Router::new()
            .route(
                "/gh-web/ExRyuske/logpose/releases/latest",
                get(move || async move {
                    (
                        StatusCode::FOUND,
                        [(
                            header::LOCATION,
                            format!("https://github.com/ExRyuske/logpose/releases/tag/{tag}"),
                        )],
                        "",
                    )
                }),
            )
            .route(
                &asset_route,
                get(move || {
                    let data = archive.clone();
                    async move { data }
                }),
            )
            .route(
                &sha_route,
                get(move || {
                    let text = sha.clone();
                    async move { text }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        (format!("{base}/gh-api"), format!("{base}/gh-web"))
    }

    #[test]
    fn sha256_nist_vectors_and_parser() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let h1 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let h2 = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert_eq!(
            parse_sha256_file(
                &format!("{h2}  ./logpose-linux-x86_64.tar.gz\n"),
                "logpose-linux-x86_64.tar.gz"
            )
            .unwrap(),
            h1
        );
        assert_eq!(
            parse_sha256_file(
                &format!("0000000000000000000000000000000000000000000000000000000000000000 *other.tar.gz\n{h1} *logpose-linux-x86_64.tar.gz\n"),
                "logpose-linux-x86_64.tar.gz"
            )
            .unwrap(),
            h1
        );
        assert_eq!(
            parse_sha256_file(h1, "logpose-linux-x86_64.tar.gz").unwrap(),
            h1
        );
        assert!(parse_sha256_file(
            "0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz\n1111111111111111111111111111111111111111111111111111111111111111  another.tar.gz\n",
            "logpose-linux-x86_64.tar.gz"
        )
        .is_err());
        assert!(parse_sha256_file(
            "not-a-hash  logpose-linux-x86_64.tar.gz\n",
            "logpose-linux-x86_64.tar.gz"
        )
        .is_err());
        assert!(parse_sha256_file("   \n", "logpose-linux-x86_64.tar.gz").is_err());
    }

    #[test]
    fn semver_comparison_avoids_downgrade() {
        assert!(is_newer_version("0.1.2", "0.1.3"));
        assert!(!is_newer_version("0.1.2", "0.1.2"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("0.1.9", "0.2.0"));
        assert!(is_newer_version("0.1.2-rc.1", "0.1.2"));
        assert!(!is_newer_version("0.1.2", "0.1.2-rc.1"));
        assert!(is_newer_version("v0.1.2", "v0.1.10"));
    }

    #[tokio::test]
    async fn perform_update_downloads_verifies_and_replaces_binary() {
        let new_unit = "[Unit]\nDescription=new\n";
        let (archive, sha) = build_test_archive("9.9.9", new_unit);
        let (gh_api, gh_web) = spawn_release_server("v9.9.9", archive, sha).await;
        let forge = ForgeClient::with_endpoints(
            None,
            None,
            ForgeEndpoints {
                github_api: gh_api,
                github_web: gh_web,
                ..Default::default()
            },
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let exe_path = dir.path().join("logpose");
        let svc_path = dir.path().join("logpose.service");
        fs::write(&exe_path, "#!/bin/sh\necho old\n").unwrap();
        fs::write(&svc_path, "[Unit]\nDescription=old\n").unwrap();

        let target = SelfUpdateTarget {
            exe_path: exe_path.clone(),
            service_name: "logpose.service".into(),
            service_path: Some(svc_path.clone()),
            allow_restart: false,
            current_version: "0.1.2".into(),
        };

        let outcome = perform_update(
            &forge,
            "ExRyuske/logpose",
            &target,
            false,
            RestartMode::None,
            Arc::new(|_| {}),
        )
        .await
        .unwrap();

        assert!(outcome.updated);
        assert!(outcome.unit_updated);
        assert_eq!(outcome.target_version, "9.9.9");
        assert!(outcome.log.contains("SHA-256 verified"));
        assert!(outcome.log.contains("Verified binary: logpose 9.9.9"));
        assert!(outcome.log.contains("Installed binary"));
        assert!(fs::read_to_string(&exe_path)
            .unwrap()
            .contains("logpose 9.9.9"));
        assert_eq!(
            fs::metadata(&exe_path).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(fs::read_to_string(&svc_path).unwrap(), new_unit);
        assert_eq!(
            fs::metadata(&svc_path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[tokio::test]
    async fn perform_update_rejects_bad_sha256_without_touching_binary() {
        let (archive, _) = build_test_archive("9.9.9", "[Unit]\nDescription=new\n");
        let asset = asset_name().unwrap();
        let bad_sha =
            format!("0000000000000000000000000000000000000000000000000000000000000000  {asset}\n");
        let (gh_api, gh_web) = spawn_release_server("v9.9.9", archive, bad_sha).await;
        let forge = ForgeClient::with_endpoints(
            None,
            None,
            ForgeEndpoints {
                github_api: gh_api,
                github_web: gh_web,
                ..Default::default()
            },
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let exe_path = dir.path().join("logpose");
        fs::write(&exe_path, "ORIGINAL_BINARY").unwrap();
        let target = SelfUpdateTarget {
            exe_path: exe_path.clone(),
            service_name: "logpose.service".into(),
            service_path: None,
            allow_restart: false,
            current_version: "0.1.2".into(),
        };

        let err = perform_update(
            &forge,
            "ExRyuske/logpose",
            &target,
            false,
            RestartMode::None,
            Arc::new(|_| {}),
        )
        .await
        .err()
        .expect("expected SHA-256 mismatch error");
        assert!(err.to_string().contains("SHA-256 mismatch"));
        assert_eq!(fs::read_to_string(&exe_path).unwrap(), "ORIGINAL_BINARY");
    }

    #[tokio::test]
    async fn perform_update_skips_when_already_up_to_date() {
        let (archive, sha) = build_test_archive("0.1.2", "[Unit]\nDescription=same\n");
        let (gh_api, gh_web) = spawn_release_server("v0.1.2", archive, sha).await;
        let forge = ForgeClient::with_endpoints(
            None,
            None,
            ForgeEndpoints {
                github_api: gh_api,
                github_web: gh_web,
                ..Default::default()
            },
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let exe_path = dir.path().join("logpose");
        fs::write(&exe_path, "ORIGINAL_BINARY").unwrap();
        let target = SelfUpdateTarget {
            exe_path: exe_path.clone(),
            service_name: "logpose.service".into(),
            service_path: None,
            allow_restart: false,
            current_version: "0.1.2".into(),
        };

        let outcome = perform_update(
            &forge,
            "ExRyuske/logpose",
            &target,
            false,
            RestartMode::None,
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        assert!(!outcome.updated);
        assert!(outcome.log.contains("Already up to date"));
        assert_eq!(fs::read_to_string(&exe_path).unwrap(), "ORIGINAL_BINARY");
    }
}
