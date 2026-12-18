use crate::config::{App, AppOverride, UpdateStatus};
use crate::forge::{guess_tag, normalize_version, ForgeClient, ForgeKind, ForgeRef};
use crate::providers::{RuntimeProvider, Workload};
use anyhow::{bail, Result};
use chrono::Utc;
use regex::Regex;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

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
        let (resolved, forge_ref) = match self.fetch_script(&slug).await {
            Ok((res, body)) => (res, parse_forge_ref(&body)),
            Err(_) => (slug, None),
        };

        let mut app = App {
            id: wl.id.clone(),
            name: wl.name.clone(),
            slug: resolved,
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

        let Some(spec) = forge_ref else { return app };

        for path in [
            format!("/root/.{}", spec.version_key),
            format!("/opt/{}_version.txt", spec.version_key),
            format!("/opt/{}_version.txt", app.slug),
        ] {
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
    ) -> Result<(bool, String)> {
        if !app.running {
            bail!("workload {} ({}) is stopped", app.id, app.name);
        }
        let mut log = format!(
            "[{}] Updating {} (#{}, slug={})\n",
            Utc::now().to_rfc3339(),
            app.name,
            app.id,
            app.slug
        );
        if app.needs_url_repair {
            let fix = "sed -i -e 's|https://git[.]community-scripts[.]org/|https://raw.githubusercontent.com/|g' -e 's|/raw/branch/|/|g' -e 's|/raw/tag/|/|g' -e 's|/raw/commit/|/|g' /usr/bin/update";
            let _ = provider.exec(&app.id, fix).await;
            log.push_str("[info] Repaired legacy git.community-scripts.org URL\n");
        }
        let cmd =
            "export PHS_SILENT=1 DEBIAN_FRONTEND=noninteractive; clear() { :; }; /usr/bin/update";
        let out = provider.exec(&app.id, cmd).await?;
        log.push_str(&out.output);
        if !log.ends_with('\n') {
            log.push('\n');
        }
        let tail = if log.len() > 8192 {
            log[log.len() - 8192..].to_string()
        } else {
            log
        };
        Ok((out.success(), tail))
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

pub fn parse_forge_ref(script: &str) -> Option<ForgeRef> {
    type ForgePat = (Regex, Option<ForgeKind>, bool, usize);
    static PATS: OnceLock<Vec<ForgePat>> = OnceLock::new();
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
        if let Some(c) = re.captures(script) {
            let forge = match fixed_forge {
                Some(f) => *f,
                None => match c.get(1)?.as_str() {
                    "github" => ForgeKind::GitHub,
                    "gitlab" => ForgeKind::GitLab,
                    "codeberg" => ForgeKind::Codeberg,
                    _ => continue,
                },
            };
            let app = c.get(if *offset == 0 { 2 } else { 1 })?.as_str();
            let repo = c.get(if *offset == 0 { 3 } else { 2 })?.as_str();
            if !repo.contains('/') {
                continue;
            }
            let prefix_idx = if *offset == 0 { 4 } else { 3 };
            let tag_prefix = c
                .get(prefix_idx)
                .map(|m| m.as_str().to_string())
                .filter(|s| !s.is_empty());
            return Some(ForgeRef {
                forge,
                repo: repo.into(),
                is_tag: *is_tag,
                tag_prefix,
                version_key: app.to_ascii_lowercase().replace(' ', ""),
            });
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
        assert_eq!(
            parse_forge_ref(r#"check_for_gh_release "homarr" "homarr-labs/homarr""#),
            Some(ForgeRef {
                forge: ForgeKind::GitHub,
                repo: "homarr-labs/homarr".into(),
                is_tag: false,
                tag_prefix: None,
                version_key: "homarr".into(),
            })
        );
        assert_eq!(
            parse_forge_ref(r#"check_for_release "codeberg" "My App" "org/app" "" "" "rel-""#)
                .unwrap()
                .forge,
            ForgeKind::Codeberg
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
