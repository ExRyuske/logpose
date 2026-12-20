use crate::config::{App, AppOverride, UpdateStatus};
use crate::forge::{guess_tag, normalize_version, ForgeClient, ForgeKind, ForgeRef};
use crate::providers::{ChunkCallback, RuntimeProvider, Workload};
use anyhow::{bail, Result};
use chrono::Utc;
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

const OS_CHECK_CMD: &str = r#"if command -v apt-get >/dev/null 2>&1; then apt-get update -qq >/dev/null 2>&1 || true; apt list --upgradable 2>/dev/null | grep -v '^Listing' || true; elif command -v apk >/dev/null 2>&1; then apk update -q >/dev/null 2>&1 || true; apk list -u 2>/dev/null || true; else echo "__UNSUPPORTED__"; fi"#;

pub struct CommunityScripts {
    base_url: String,
    pub forge: ForgeClient,
    cache: RwLock<HashMap<String, (String, String, Instant)>>,
}

impl CommunityScripts {
    pub fn new(base_url: String, forge: ForgeClient) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            forge,
            cache: RwLock::new(HashMap::new()),
        }
    }

    pub async fn detect(
        &self,
        provider: &dyn RuntimeProvider,
        wl: &Workload,
        ov: Option<&AppOverride>,
    ) -> Option<(String, String, bool)> {
        if ov.is_some_and(|o| o.ignored) {
            return None;
        }
        if let Some(slug) = ov
            .and_then(|o| o.slug.as_deref())
            .map(str::trim)
            .filter(|s| valid_slug(s))
        {
            let repair = provider
                .read_file(&wl.id, "/usr/bin/update")
                .await
                .ok()
                .flatten()
                .is_some_and(|c| c.contains("git.community-scripts.org"));
            return Some((slug.to_string(), "config_override".into(), repair));
        }
        if let Ok(Some(script)) = provider.read_file(&wl.id, "/usr/bin/update").await {
            if let Some((slug, repair)) = parse_update_script(&script) {
                return Some((slug, "update_script".into(), repair));
            }
        }
        if let Some(desc) = wl.description.as_deref() {
            if let Some(slug) = parse_description(desc, &wl.name) {
                return Some((slug, "description_fallback".into(), false));
            }
        }
        None
    }

    pub async fn check(
        &self,
        provider: &dyn RuntimeProvider,
        wl: &Workload,
        slug: String,
        detection: String,
        needs_url_repair: bool,
        auto_update: bool,
    ) -> App {
        let now = Utc::now();
        let (resolved, parsed_forge) = match self.fetch_script(&slug).await {
            Ok((res, body)) => {
                let parsed = parse_forge_ref(&body, &res);
                (res, parsed)
            }
            Err(_) => (slug, None),
        };
        let (forge_ref, app_raw) = match parsed_forge {
            Some((r, raw)) => (Some(r), raw),
            None => (None, resolved.clone()),
        };

        let mut app = App {
            id: wl.id.clone(),
            name: wl.name.clone(),
            slug: resolved.clone(),
            running: wl.running,
            detection,
            needs_url_repair,
            forge: forge_ref.clone(),
            current_version: None,
            latest_version: None,
            latest_tag: None,
            status: UpdateStatus::CheckUnsupported,
            detail: Some("No forge release check in ct script".into()),
            release_url: None,
            compare_url: None,
            auto_update,
            ignored: false,
            updating: false,
            last_checked_at: Some(now),
            last_updated_at: None,
            last_log: None,
        };

        let Some(spec) = forge_ref else {
            if !wl.running {
                app.detail =
                    Some("Stopped container (OS update check requires running container)".into());
                return app;
            }
            if let Ok(out) = provider.exec(&wl.id, OS_CHECK_CMD).await {
                if out.success() {
                    let (st, cur, lat, detail) = parse_os_upgradable(&out.output, &app.slug);
                    app.status = st;
                    app.current_version = cur;
                    app.latest_version = lat;
                    app.detail = detail;
                }
            }
            return app;
        };

        let mut paths = vec![
            format!("/root/.{}", spec.version_key),
            format!("/root/.{}", app.slug),
            format!("/opt/{}_version.txt", spec.version_key),
            format!("/opt/{}_version.txt", app.slug),
            format!("/opt/{app_raw}/version.txt"),
            format!("/opt/{}/version.txt", app.slug),
        ];
        paths.dedup();

        for path in paths {
            if let Ok(Some(txt)) = provider.read_file(&wl.id, &path).await {
                let ver = txt.lines().next().unwrap_or("").trim();
                if !ver.is_empty() {
                    app.current_version = Some(normalize_version(ver, spec.tag_prefix.as_deref()));
                    break;
                }
            }
        }

        match self.forge.latest_version(&spec).await {
            Ok(latest) => {
                app.latest_version = Some(latest.version.clone());
                app.latest_tag = Some(latest.tag.clone());
                app.release_url = Some(latest.url);
                match app.current_version.as_deref() {
                    Some(cur) if cur == latest.version => {
                        app.status = UpdateStatus::UpToDate;
                        app.detail = Some(format!("Up to date ({})", latest.version));
                    }
                    Some(cur) => {
                        app.status = UpdateStatus::UpdateAvailable;
                        app.detail = Some(format!("{cur} -> {}", latest.version));
                        app.compare_url =
                            Some(self.forge.compare_url(&spec, &guess_tag(cur), &latest.tag));
                    }
                    None => {
                        app.status = UpdateStatus::Unknown;
                        app.detail = Some(format!(
                            "Installed version unknown; latest {}",
                            latest.version
                        ));
                    }
                }
            }
            Err(err) => {
                app.status = UpdateStatus::Error;
                app.detail = Some(err.to_string());
            }
        }
        app
    }

    pub async fn update(
        &self,
        provider: &dyn RuntimeProvider,
        app: &App,
        on_log: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Result<(bool, String)> {
        if !app.running {
            bail!("workload {} ({}) is stopped", app.id, app.name);
        }
        let header = format!(
            "[{}] Updating {} (#{}, slug={})\n",
            Utc::now().to_rfc3339(),
            app.name,
            app.id,
            app.slug
        );
        let raw_buf = Arc::new(Mutex::new(header));
        if app.needs_url_repair {
            let fix = "sed -i -e 's|https://git[.]community-scripts[.]org/|https://raw.githubusercontent.com/|g' -e 's|/raw/branch/|/|g' -e 's|/raw/tag/|/|g' -e 's|/raw/commit/|/|g' /usr/bin/update";
            let _ = provider.exec(&app.id, fix).await;
            raw_buf
                .lock()
                .unwrap()
                .push_str("[info] Repaired legacy git.community-scripts.org URL\n");
        }
        on_log(tail_utf8(&raw_buf.lock().unwrap(), 8192));

        let buf_cb = raw_buf.clone();
        let log_cb = on_log.clone();
        let on_chunk: ChunkCallback = Arc::new(move |chunk| {
            let cleaned = {
                let mut guard = buf_cb.lock().unwrap();
                guard.push_str(chunk);
                clean_terminal_output(&guard)
            };
            log_cb(tail_utf8(&cleaned, 8192));
        });

        let cmd =
            "export PHS_SILENT=1 DEBIAN_FRONTEND=noninteractive; clear() { :; }; /usr/bin/update";
        let out = provider.exec_streaming(&app.id, cmd, on_chunk).await?;
        let final_clean = {
            let guard = raw_buf.lock().unwrap();
            let mut text = clean_terminal_output(&guard);
            if !text.ends_with('\n') {
                text.push('\n');
            }
            tail_utf8(&text, 8192)
        };
        on_log(final_clean.clone());
        Ok((out.success(), final_clean))
    }

    async fn fetch_script(&self, slug: &str) -> Result<(String, String)> {
        if let Some((res, body, ts)) = self.cache.read().unwrap().get(slug).cloned() {
            if ts.elapsed() < Duration::from_secs(3600) {
                return Ok((res, body));
            }
        }
        let mut candidates = vec![slug.to_string()];
        if let Some(s) = slug.strip_prefix("alpine-") {
            candidates.push(s.into());
        }
        static VER_RE: OnceLock<Regex> = OnceLock::new();
        let trimmed = VER_RE
            .get_or_init(|| Regex::new(r"-v[0-9]+$").unwrap())
            .replace(slug, "")
            .to_string();
        if trimmed != slug {
            candidates.push(trimmed);
        }
        if slug == "pbs" {
            candidates.push("proxmox-backup-server".into());
        }
        for c in candidates {
            let url = format!("{}/ct/{c}.sh", self.base_url);
            if let Ok(resp) = self.forge.http.get(&url).send().await {
                if resp.status().is_success() {
                    let body = resp.text().await?;
                    self.cache
                        .write()
                        .unwrap()
                        .insert(slug.into(), (c.clone(), body.clone(), Instant::now()));
                    return Ok((c, body));
                }
            }
        }
        bail!("ct script not found for '{slug}'")
    }
}

pub fn clean_terminal_output(raw: &str) -> String {
    static OSC_RE: OnceLock<Regex> = OnceLock::new();
    static CSI_RE: OnceLock<Regex> = OnceLock::new();
    static ESC_RE: OnceLock<Regex> = OnceLock::new();

    let s = OSC_RE
        .get_or_init(|| Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap())
        .replace_all(raw, "");
    let s = CSI_RE
        .get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap())
        .replace_all(&s, "");
    let s = ESC_RE
        .get_or_init(|| Regex::new(r"\x1b[@-Z\\-_]").unwrap())
        .replace_all(&s, "");

    let mut lines = Vec::new();
    let mut prev_blank = false;
    for raw_line in s.split('\n') {
        // Keep only the final non-empty segment after carriage returns (spinner cleanup).
        let effective = raw_line
            .split('\r')
            .map(str::trim_end)
            .rfind(|seg| !seg.trim().is_empty())
            .unwrap_or("");
        if effective.trim().is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            lines.push(effective.to_string());
            prev_blank = false;
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn tail_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let start = text.len() - max_bytes;
    let safe = text
        .char_indices()
        .find(|(i, _)| *i >= start)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    text[safe..].to_string()
}

pub fn parse_os_upgradable(
    output: &str,
    slug: &str,
) -> (UpdateStatus, Option<String>, Option<String>, Option<String>) {
    if output.contains("__UNSUPPORTED__") {
        return (
            UpdateStatus::CheckUnsupported,
            None,
            None,
            Some("No supported package manager or forge check".into()),
        );
    }

    static APT_RE: OnceLock<Regex> = OnceLock::new();
    static APK_RE: OnceLock<Regex> = OnceLock::new();
    let apt_re = APT_RE.get_or_init(|| {
        Regex::new(r"^([a-zA-Z0-9.+_-]+)/\S+\s+(\S+)\s+\S+\s+\[upgradable from:\s*([^\]]+)\]")
            .unwrap()
    });
    let apk_re = APK_RE.get_or_init(|| {
        Regex::new(r"^(\S+)-([0-9][^\s]*)\s+\S+\s+\{([^}]+)\}.*\[upgradable from:\s*([^\]]+)\]")
            .unwrap()
    });

    let mut pkgs: Vec<(String, String, String)> = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("Listing")
            || line.starts_with("WARNING:")
            || line.starts_with("fetch ")
        {
            continue;
        }
        if let Some(c) = apt_re.captures(line) {
            pkgs.push((c[1].into(), c[3].trim().into(), c[2].trim().into()));
        } else if let Some(c) = apk_re.captures(line) {
            let pkg_name = c[3].trim();
            let from_raw = c[4].trim();
            let from_ver = from_raw
                .strip_prefix(&format!("{pkg_name}-"))
                .unwrap_or(from_raw);
            pkgs.push((pkg_name.into(), from_ver.into(), c[2].trim().into()));
        }
    }

    if pkgs.is_empty() {
        return (
            UpdateStatus::UpToDate,
            None,
            None,
            Some("Up to date (OS packages)".into()),
        );
    }

    let slug_lc = slug.to_ascii_lowercase();
    let target_alias = match slug_lc.as_str() {
        "plex" => "plexmediaserver",
        "docker" => "docker-ce",
        "transmission" => "transmission-daemon",
        other => other,
    };

    let matched = pkgs
        .iter()
        .find(|(name, _, _)| {
            name.eq_ignore_ascii_case(target_alias) || name.eq_ignore_ascii_case(slug)
        })
        .cloned();

    let count = pkgs.len();
    let preview = pkgs
        .iter()
        .take(3)
        .map(|(n, _, _)| n.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if count > 3 {
        format!(", +{}", count - 3)
    } else {
        String::new()
    };

    if let Some((_, cur, lat)) = matched {
        (
            UpdateStatus::UpdateAvailable,
            Some(cur),
            Some(lat),
            Some(format!("{count} OS pkg(s): {preview}{suffix}")),
        )
    } else {
        (
            UpdateStatus::UpdateAvailable,
            None,
            Some(format!("{count} pkg(s)")),
            Some(format!("{preview}{suffix}")),
        )
    }
}

pub fn parse_update_script(content: &str) -> Option<(String, bool)> {
    let lc = content.to_ascii_lowercase();
    if !(lc.contains("community-scripts")
        || lc.contains("proxmoxve")
        || lc.contains("tteck")
        || lc.contains("update_script_name")
        || lc.contains("script_slug"))
    {
        return None;
    }
    static RE1: OnceLock<Regex> = OnceLock::new();
    static RE2: OnceLock<Regex> = OnceLock::new();
    static RE3: OnceLock<Regex> = OnceLock::new();
    let slug = RE1
        .get_or_init(|| {
            Regex::new(r#"(?m)^\s*(?:export\s+)?UPDATE_SCRIPT_NAME=["']?([a-zA-Z0-9._-]+)"#)
                .unwrap()
        })
        .captures(content)
        .or_else(|| {
            RE2.get_or_init(|| {
                Regex::new(r#"(?m)^\s*(?:export\s+)?SCRIPT_SLUG=["']?([a-zA-Z0-9._-]+)"#).unwrap()
            })
            .captures(content)
        })
        .or_else(|| {
            RE3.get_or_init(|| Regex::new(r#"/ct/([a-zA-Z0-9._-]+)\.sh"#).unwrap())
                .captures(content)
        })
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .filter(|s| valid_slug(s))?;
    Some((slug, lc.contains("git.community-scripts.org")))
}

pub fn parse_description(desc: &str, fallback_name: &str) -> Option<String> {
    let lc = desc.to_ascii_lowercase();
    if !(lc.contains("community-scripts") || lc.contains("helper-scripts") || lc.contains("tteck"))
    {
        return None;
    }
    static ID_RE: OnceLock<Regex> = OnceLock::new();
    static CT_RE: OnceLock<Regex> = OnceLock::new();
    ID_RE
        .get_or_init(|| Regex::new(r#"scripts\?id=([a-zA-Z0-9._-]+)"#).unwrap())
        .captures(desc)
        .or_else(|| {
            CT_RE
                .get_or_init(|| Regex::new(r#"/ct/([a-zA-Z0-9._-]+)\.sh"#).unwrap())
                .captures(desc)
        })
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .filter(|s| valid_slug(s))
        .or_else(|| {
            let n = fallback_name.trim().to_ascii_lowercase();
            valid_slug(&n).then_some(n)
        })
}

fn extract_update_script_body(script: &str) -> Option<&str> {
    static FN_RE: OnceLock<Regex> = OnceLock::new();
    let m = FN_RE
        .get_or_init(|| Regex::new(r"(?m)^(?:function\s+)?update_script\s*\(\)\s*\{").unwrap())
        .find(script)?;
    let rest = &script[m.start()..];
    let end = rest.find("\n}").map(|i| i + 2).unwrap_or(rest.len());
    Some(&rest[..end])
}

fn is_valid_repo(repo: &str) -> bool {
    static REPO_RE: OnceLock<Regex> = OnceLock::new();
    if repo.contains('$') || !repo.contains('/') {
        return false;
    }
    if !REPO_RE
        .get_or_init(|| Regex::new(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._/-]+$").unwrap())
        .is_match(repo)
    {
        return false;
    }
    !matches!(
        repo.to_ascii_lowercase().as_str(),
        "intel/compute-runtime" | "intel/intel-graphics-compiler" | "jdx/mise" | "ie13/jbig2enc"
    )
}

pub fn parse_forge_ref(script: &str, slug: &str) -> Option<(ForgeRef, String)> {
    let body = extract_update_script_body(script);
    if let Some(b) = body {
        if let Some(found) = parse_forge_in_slice(b, slug, true) {
            return Some(found);
        }
    }
    parse_forge_in_slice(script, slug, false)
}

fn parse_forge_in_slice(
    text: &str,
    slug: &str,
    allow_fetch_fallback: bool,
) -> Option<(ForgeRef, String)> {
    type ForgePat = (Regex, Option<ForgeKind>, bool, usize);
    static PATS: OnceLock<Vec<ForgePat>> = OnceLock::new();
    static LATEST_GH_RE: OnceLock<Regex> = OnceLock::new();
    static API_GH_RE: OnceLock<Regex> = OnceLock::new();
    static FETCH_GH_RE: OnceLock<Regex> = OnceLock::new();

    let pats = PATS.get_or_init(|| {
        vec![
            (Regex::new(r#"check_for_release\s+["']?(github|gitlab|codeberg)["']?\s+["']([^"']+)["']\s+["']([^"']+)["'](?:\s+["'][^"']*["'])?(?:\s+["'][^"']*["'])?(?:\s+["']([^"']*)["'])?"#).unwrap(), None, false, 0),
            (Regex::new(r#"check_for_gh_release\s+["']([^"']+)["']\s+["']([^"']+)["'](?:\s+["'][^"']*["'])?(?:\s+["'][^"']*["'])?(?:\s+["']([^"']*)["'])?"#).unwrap(), Some(ForgeKind::GitHub), false, 1),
            (Regex::new(r#"check_for_gl_release\s+["']([^"']+)["']\s+["']([^"']+)["']"#).unwrap(), Some(ForgeKind::GitLab), false, 1),
            (Regex::new(r#"check_for_codeberg_release\s+["']([^"']+)["']\s+["']([^"']+)["']"#).unwrap(), Some(ForgeKind::Codeberg), false, 1),
            (Regex::new(r#"check_for_gh_tag\s+["']([^"']+)["']\s+["']([^"']+)["'](?:\s+["']([^"']*)["'])?"#).unwrap(), Some(ForgeKind::GitHub), true, 1),
            (Regex::new(r#"check_for_gl_tag\s+["']([^"']+)["']\s+["']([^"']+)["'](?:\s+["']([^"']*)["'])?"#).unwrap(), Some(ForgeKind::GitLab), true, 1),
        ]
    });
    for (re, fixed_forge, is_tag, offset) in pats {
        for c in re.captures_iter(text) {
            let forge = match fixed_forge {
                Some(f) => *f,
                None => match c.get(1)?.as_str() {
                    "github" => ForgeKind::GitHub,
                    "gitlab" => ForgeKind::GitLab,
                    "codeberg" => ForgeKind::Codeberg,
                    _ => continue,
                },
            };
            let app_raw = c.get(if *offset == 0 { 2 } else { 1 })?.as_str();
            let repo = c.get(if *offset == 0 { 3 } else { 2 })?.as_str();
            if !is_valid_repo(repo) {
                continue;
            }
            let prefix_idx = if *offset == 0 { 4 } else { 3 };
            let tag_prefix = c
                .get(prefix_idx)
                .map(|m| m.as_str().to_string())
                .filter(|s| !s.is_empty());
            return Some((
                ForgeRef {
                    forge,
                    repo: repo.into(),
                    is_tag: *is_tag,
                    tag_prefix,
                    version_key: app_raw.to_ascii_lowercase().replace(' ', ""),
                },
                app_raw.to_string(),
            ));
        }
    }

    if let Some(c) = LATEST_GH_RE
        .get_or_init(|| Regex::new(r#"get_latest_github_release\s+["']([^"']+)["']"#).unwrap())
        .captures_iter(text)
        .find(|c| is_valid_repo(&c[1]))
    {
        return Some((
            ForgeRef {
                forge: ForgeKind::GitHub,
                repo: c[1].into(),
                is_tag: false,
                tag_prefix: None,
                version_key: slug.to_ascii_lowercase().replace(' ', ""),
            },
            slug.to_string(),
        ));
    }

    if let Some(c) = API_GH_RE
        .get_or_init(|| {
            Regex::new(
                r#"api\.github\.com/repos/([A-Za-z0-9._-]+/[A-Za-z0-9._-]+)/releases/latest"#,
            )
            .unwrap()
        })
        .captures_iter(text)
        .find(|c| is_valid_repo(&c[1]))
    {
        return Some((
            ForgeRef {
                forge: ForgeKind::GitHub,
                repo: c[1].into(),
                is_tag: false,
                tag_prefix: None,
                version_key: slug.to_ascii_lowercase().replace(' ', ""),
            },
            slug.to_string(),
        ));
    }

    if allow_fetch_fallback {
        for c in FETCH_GH_RE
            .get_or_init(|| {
                Regex::new(r#"fetch_and_deploy_gh_release\s+["']([^"']+)["']\s+["']([^"']+)["']"#)
                    .unwrap()
            })
            .captures_iter(text)
        {
            let app_raw = &c[1];
            let repo = &c[2];
            if !is_valid_repo(repo) {
                continue;
            }
            return Some((
                ForgeRef {
                    forge: ForgeKind::GitHub,
                    repo: repo.into(),
                    is_tag: false,
                    tag_prefix: None,
                    version_key: app_raw.to_ascii_lowercase().replace(' ', ""),
                },
                app_raw.to_string(),
            ));
        }
    }

    None
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::MockProvider;

    #[test]
    fn cleans_ansi_and_carriage_return_spinners() {
        let raw = "\x1b[32m  -\x1b[0m Checking\r\x1b[32m  /\x1b[0m Checking\r\x1b[32m[OK]\x1b[0m Updated successfully!\n\n\nDone\x1b]0;title\x07\n";
        assert_eq!(
            clean_terminal_output(raw),
            "[OK] Updated successfully!\n\nDone"
        );
    }

    #[test]
    fn parses_os_upgradable_apt_and_apk() {
        let apt = "Listing...\nWARNING: apt does not have a stable CLI interface.\njellyfin/unknown 10.10.3+deb12 amd64 [upgradable from: 10.10.2+deb12]\ncurl/stable 8.5.0-2 amd64 [upgradable from: 8.5.0-1]\n";
        let (st, cur, lat, detail) = parse_os_upgradable(apt, "jellyfin");
        assert_eq!(st, UpdateStatus::UpdateAvailable);
        assert_eq!(cur.as_deref(), Some("10.10.2+deb12"));
        assert_eq!(lat.as_deref(), Some("10.10.3+deb12"));
        assert!(detail.unwrap().contains("2 OS pkg(s)"));

        assert_eq!(
            parse_os_upgradable("Listing...\n", "grafana").0,
            UpdateStatus::UpToDate
        );
        assert_eq!(
            parse_os_upgradable("__UNSUPPORTED__\n", "foo").0,
            UpdateStatus::CheckUnsupported
        );
    }

    #[test]
    fn parses_scripts_descriptions_and_forge_refs() {
        assert_eq!(
            parse_update_script("curl https://git.community-scripts.org/x/ct/ollama.sh"),
            Some(("ollama".into(), true))
        );
        assert_eq!(
            parse_description(
                "<a href='https://community-scripts.org/scripts?id=pihole'>",
                "dns"
            ),
            Some("pihole".into())
        );
        let (r, raw) = parse_forge_ref(
            r#"check_for_gh_release "Sonarr" "Sonarr/Sonarr" "" "" "v4.""#,
            "sonarr",
        )
        .unwrap();
        assert_eq!(raw, "Sonarr");
        assert_eq!(r.tag_prefix.as_deref(), Some("v4."));
        assert_eq!(r.version_key, "sonarr");

        assert_eq!(
            parse_forge_ref(
                r#"check_for_release "codeberg" "My App" "org/app" "" "" "rel-""#,
                "app"
            )
            .unwrap()
            .0
            .forge,
            ForgeKind::Codeberg
        );

        let jellyfin_like = "function update_script() {\n  fetch_and_deploy_gh_release \"intel\" \"intel/compute-runtime\" \"binary\"\n}\n";
        assert!(parse_forge_ref(jellyfin_like, "jellyfin").is_none());

        let fallback = "function update_script() {\n  fetch_and_deploy_gh_release \"navidrome\" \"navidrome/navidrome\" \"binary\"\n}\n";
        assert_eq!(
            parse_forge_ref(fallback, "navidrome").unwrap().0.repo,
            "navidrome/navidrome"
        );
    }

    #[tokio::test]
    async fn detects_mock_workloads_without_tags() {
        let cs = CommunityScripts::new(
            "http://127.0.0.1:1".into(),
            ForgeClient::new(None, None).unwrap(),
        );
        let p = MockProvider::demo();
        let mut found = Vec::new();
        for wl in p.list().await.unwrap() {
            if let Some((slug, method, repair)) = cs.detect(&p, &wl, None).await {
                found.push((wl.id, slug, method, repair));
            }
        }
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].1, "homarr");
        assert!(found[1].3); // adguard legacy URL
        assert_eq!(found[3].2, "description_fallback");
    }
}
