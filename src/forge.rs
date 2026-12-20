use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, LOCATION, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    GitHub,
    GitLab,
    Codeberg,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeRef {
    pub forge: ForgeKind,
    pub repo: String,
    pub is_tag: bool,
    pub tag_prefix: Option<String>,
    pub version_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangelogEntry {
    pub tag: String,
    pub title: String,
    pub published_at: Option<DateTime<Utc>>,
    pub url: String,
    pub notes: String,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Changelog {
    pub id: String,
    pub slug: String,
    pub repo: Option<String>,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub compare_url: Option<String>,
    pub release_url: Option<String>,
    pub entries: Vec<ChangelogEntry>,
    pub summary: String,
    pub warning: Option<String>,
    pub fetched_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ForgeEndpoints {
    pub github_api: String,
    pub github_web: String,
    pub gitlab_api: String,
    pub gitlab_web: String,
    pub codeberg_api: String,
    pub codeberg_web: String,
}

impl Default for ForgeEndpoints {
    fn default() -> Self {
        Self {
            github_api: "https://api.github.com".into(),
            github_web: "https://github.com".into(),
            gitlab_api: "https://gitlab.com/api/v4".into(),
            gitlab_web: "https://gitlab.com".into(),
            codeberg_api: "https://codeberg.org/api/v1".into(),
            codeberg_web: "https://codeberg.org".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LatestInfo {
    pub version: String,
    pub tag: String,
    pub url: String,
}

#[derive(Clone)]
pub struct ForgeClient {
    pub http: Client,
    no_redirect: Client,
    github_token: Option<String>,
    gitlab_token: Option<String>,
    ep: ForgeEndpoints,
}

impl ForgeClient {
    pub fn new(github_token: Option<String>, gitlab_token: Option<String>) -> Result<Self> {
        Self::with_endpoints(github_token, gitlab_token, ForgeEndpoints::default())
    }

    pub fn with_endpoints(
        github_token: Option<String>,
        gitlab_token: Option<String>,
        ep: ForgeEndpoints,
    ) -> Result<Self> {
        let http = Client::builder()
            .user_agent("logpose")
            .timeout(Duration::from_secs(15))
            .build()?;
        let no_redirect = Client::builder()
            .user_agent("logpose")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            no_redirect,
            github_token,
            gitlab_token,
            ep,
        })
    }

    pub fn compare_url(&self, spec: &ForgeRef, from_tag: &str, to_tag: &str) -> String {
        match spec.forge {
            ForgeKind::GitHub => format!(
                "{}/{}/compare/{from_tag}...{to_tag}",
                self.ep.github_web, spec.repo
            ),
            ForgeKind::GitLab => format!(
                "{}/{}/-/compare/{from_tag}...{to_tag}",
                self.ep.gitlab_web, spec.repo
            ),
            ForgeKind::Codeberg => format!(
                "{}/{}/compare/{from_tag}...{to_tag}",
                self.ep.codeberg_web, spec.repo
            ),
        }
    }

    pub fn release_url(&self, spec: &ForgeRef, tag: &str) -> String {
        match spec.forge {
            ForgeKind::GitHub => format!("{}/{}/releases/tag/{tag}", self.ep.github_web, spec.repo),
            ForgeKind::GitLab => format!("{}/{}/-/releases/{tag}", self.ep.gitlab_web, spec.repo),
            ForgeKind::Codeberg => {
                format!("{}/{}/releases/tag/{tag}", self.ep.codeberg_web, spec.repo)
            }
        }
    }

    pub async fn latest_version(&self, spec: &ForgeRef) -> Result<LatestInfo> {
        match (spec.forge, spec.is_tag) {
            (ForgeKind::GitHub, false) => self.github_latest_release(spec).await,
            (ForgeKind::GitHub, true) => {
                let url = format!(
                    "{}/repos/{}/tags?per_page=30",
                    self.ep.github_api, spec.repo
                );
                self.pick_tag(spec, &url, self.github_token.as_deref(), false)
                    .await
            }
            (ForgeKind::GitLab, false) => {
                let list = self.fetch_gitlab_releases(spec, 1).await?;
                let first = list
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow!("no releases for {}", spec.repo))?;
                Ok(LatestInfo {
                    version: normalize_version(&first.tag, spec.tag_prefix.as_deref()),
                    tag: first.tag,
                    url: first.url,
                })
            }
            (ForgeKind::GitLab, true) => {
                let url = format!(
                    "{}/projects/{}/repository/tags?per_page=30",
                    self.ep.gitlab_api,
                    encode_repo(&spec.repo)
                );
                self.pick_tag(spec, &url, self.gitlab_token.as_deref(), true)
                    .await
            }
            (ForgeKind::Codeberg, false) => {
                let url = format!(
                    "{}/repos/{}/releases/latest",
                    self.ep.codeberg_api, spec.repo
                );
                let rel: GhRelease = self
                    .http
                    .get(&url)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                Ok(LatestInfo {
                    version: normalize_version(&rel.tag_name, spec.tag_prefix.as_deref()),
                    tag: rel.tag_name,
                    url: rel.html_url,
                })
            }
            (ForgeKind::Codeberg, true) => {
                let url = format!("{}/repos/{}/tags?limit=30", self.ep.codeberg_api, spec.repo);
                self.pick_tag(spec, &url, None, false).await
            }
        }
    }

    pub async fn changelog(
        &self,
        id: &str,
        slug: &str,
        spec: &ForgeRef,
        from_ver: Option<&str>,
        to_ver: Option<&str>,
    ) -> Result<Changelog> {
        let fetched = match spec.forge {
            ForgeKind::GitHub => self.fetch_github_releases(spec).await,
            ForgeKind::GitLab => self.fetch_gitlab_releases(spec, 15).await,
            ForgeKind::Codeberg => self.fetch_codeberg_releases(spec).await,
        };
        let releases = match fetched {
            Ok(list) => list,
            Err(err) if err.to_string().contains("403") || err.to_string().contains("429") => {
                let compare_url = match (from_ver, to_ver) {
                    (Some(a), Some(b))
                        if normalize_version(a, spec.tag_prefix.as_deref())
                            != normalize_version(b, spec.tag_prefix.as_deref()) =>
                    {
                        Some(self.compare_url(spec, &guess_tag(a), &guess_tag(b)))
                    }
                    _ => None,
                };
                return Ok(Changelog {
                    id: id.into(),
                    slug: slug.into(),
                    repo: Some(spec.repo.clone()),
                    from_version: from_ver.map(str::to_string),
                    to_version: to_ver.map(str::to_string),
                    compare_url,
                    release_url: to_ver.map(|v| self.release_url(spec, &guess_tag(v))),
                    entries: Vec::new(),
                    summary: "Changelog unavailable due to upstream rate limit.".into(),
                    warning: Some(
                        "Set github_token (or GITHUB_TOKEN) for full inline changelogs.".into(),
                    ),
                    fetched_at: Utc::now(),
                });
            }
            Err(err) => return Err(err),
        };

        let (selected, from_tag, to_tag) =
            slice_releases(&releases, from_ver, to_ver, spec.tag_prefix.as_deref());
        let entries: Vec<ChangelogEntry> = selected
            .into_iter()
            .map(|r| {
                let lines = extract_changelog_lines(&r.body);
                let notes = if lines.is_empty() {
                    String::new()
                } else {
                    truncate(&lines.join("\n"), 2500)
                };
                ChangelogEntry {
                    tag: r.tag.clone(),
                    title: if r.name.trim().is_empty() {
                        r.tag.clone()
                    } else {
                        r.name.trim().into()
                    },
                    published_at: r.published_at,
                    url: r.url.clone(),
                    notes,
                    lines,
                }
            })
            .collect();

        let compare_url = match (from_tag.as_deref(), to_tag.as_deref()) {
            (Some(a), Some(b)) if a != b => Some(self.compare_url(spec, a, b)),
            _ => None,
        };
        let release_url = to_tag.as_deref().map(|t| self.release_url(spec, t));
        let summary = if entries.is_empty() {
            "No release notes available.".into()
        } else {
            truncate(
                &entries
                    .iter()
                    .map(|e| {
                        format!(
                            "## {}\n{}",
                            e.title,
                            if e.notes.is_empty() {
                                "(no notes)"
                            } else {
                                &e.notes
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                6000,
            )
        };

        Ok(Changelog {
            id: id.into(),
            slug: slug.into(),
            repo: Some(spec.repo.clone()),
            from_version: from_ver.map(str::to_string),
            to_version: to_ver.map(str::to_string).or_else(|| {
                to_tag
                    .as_deref()
                    .map(|t| normalize_version(t, spec.tag_prefix.as_deref()))
            }),
            compare_url,
            release_url,
            entries,
            summary,
            warning: None,
            fetched_at: Utc::now(),
        })
    }

    pub async fn download_github_release_asset(
        &self,
        repo: &str,
        tag: &str,
        asset_name: &str,
    ) -> Result<Vec<u8>> {
        let web_url = format!(
            "{}/{repo}/releases/download/{tag}/{asset_name}",
            self.ep.github_web
        );
        let primary_resp = self
            .http
            .get(&web_url)
            .timeout(Duration::from_secs(120))
            .send()
            .await?;
        let primary_status = primary_resp.status();
        if primary_status.is_success() {
            return Ok(primary_resp.bytes().await?.to_vec());
        }

        if let Some(tok) = &self.github_token {
            let api_url = format!("{}/repos/{repo}/releases/tags/{tag}", self.ep.github_api);
            let rel_resp = self
                .http
                .get(&api_url)
                .header(ACCEPT, "application/vnd.github+json")
                .header(AUTHORIZATION, format!("Bearer {tok}"))
                .send()
                .await?;
            if rel_resp.status().is_success() {
                let rel: GhReleaseAssets = rel_resp.json().await?;
                if let Some(asset) = rel.assets.into_iter().find(|a| a.name == asset_name) {
                    let asset_resp = self
                        .http
                        .get(&asset.url)
                        .header(ACCEPT, "application/octet-stream")
                        .header(AUTHORIZATION, format!("Bearer {tok}"))
                        .timeout(Duration::from_secs(120))
                        .send()
                        .await?;
                    if asset_resp.status().is_success() {
                        return Ok(asset_resp.bytes().await?.to_vec());
                    }
                    bail!(
                        "failed to download {asset_name} from {repo}@{tag}: HTTP {} (API fallback HTTP {})",
                        primary_status,
                        asset_resp.status()
                    );
                }
            }
        }

        bail!("failed to download {asset_name} from {repo}@{tag}: HTTP {primary_status}");
    }

    async fn github_latest_release(&self, spec: &ForgeRef) -> Result<LatestInfo> {
        let has_prefix = spec.tag_prefix.as_deref().is_some_and(|p| !p.is_empty());

        if has_prefix {
            let prefix = spec.tag_prefix.as_deref().unwrap();
            if let Ok(list) = self.fetch_github_releases(spec).await {
                if let Some(rel) = list.into_iter().find(|r| r.tag.starts_with(prefix)) {
                    return Ok(LatestInfo {
                        version: normalize_version(&rel.tag, spec.tag_prefix.as_deref()),
                        tag: rel.tag,
                        url: rel.url,
                    });
                }
            }
        } else if let Some(tok) = &self.github_token {
            let url = format!("{}/repos/{}/releases/latest", self.ep.github_api, spec.repo);
            let resp = self
                .http
                .get(&url)
                .header(ACCEPT, "application/vnd.github+json")
                .header(AUTHORIZATION, format!("Bearer {tok}"))
                .header(USER_AGENT, "logpose")
                .send()
                .await?;
            if resp.status() == StatusCode::OK {
                let rel: GhRelease = resp.json().await?;
                return Ok(LatestInfo {
                    version: normalize_version(&rel.tag_name, spec.tag_prefix.as_deref()),
                    tag: rel.tag_name,
                    url: rel.html_url,
                });
            }
            if !matches!(
                resp.status(),
                StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
            ) {
                bail!("GitHub API HTTP {} for {}", resp.status(), spec.repo);
            }
        }

        // Redirect consumes zero GitHub API quota.
        let url = format!("{}/{}/releases/latest", self.ep.github_web, spec.repo);
        if let Ok(resp) = self.no_redirect.get(&url).send().await {
            if let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) {
                if let Some((_, raw_tag)) = loc.split_once("/releases/tag/") {
                    let tag = percent_decode(raw_tag.split(['?', '#']).next().unwrap_or(raw_tag));
                    if !tag.is_empty()
                        && spec
                            .tag_prefix
                            .as_deref()
                            .is_none_or(|p| tag.starts_with(p))
                    {
                        let url = self.release_url(spec, &tag);
                        return Ok(LatestInfo {
                            version: normalize_version(&tag, spec.tag_prefix.as_deref()),
                            tag,
                            url,
                        });
                    }
                }
            }
        }

        // Fallback for repos that only have tags, prereleases, or prefixed releases.
        if let Ok(list) = self.fetch_github_releases(spec).await {
            if let Some(rel) = list.into_iter().find(|r| {
                spec.tag_prefix
                    .as_deref()
                    .is_none_or(|p| r.tag.starts_with(p))
            }) {
                return Ok(LatestInfo {
                    version: normalize_version(&rel.tag, spec.tag_prefix.as_deref()),
                    tag: rel.tag,
                    url: rel.url,
                });
            }
        }
        let tags_url = format!(
            "{}/repos/{}/tags?per_page=20",
            self.ep.github_api, spec.repo
        );
        self.pick_tag(spec, &tags_url, self.github_token.as_deref(), false)
            .await
    }

    async fn pick_tag(
        &self,
        spec: &ForgeRef,
        url: &str,
        token: Option<&str>,
        gitlab: bool,
    ) -> Result<LatestInfo> {
        let mut req = self.http.get(url);
        if let Some(tok) = token {
            req = if gitlab {
                req.header("PRIVATE-TOKEN", tok)
            } else {
                req.header(AUTHORIZATION, format!("Bearer {tok}"))
            };
        }
        let tags: Vec<TagObj> = req.send().await?.error_for_status()?.json().await?;
        let tag = tags
            .into_iter()
            .find(|t| {
                spec.tag_prefix
                    .as_deref()
                    .is_none_or(|p| t.name.starts_with(p))
            })
            .ok_or_else(|| anyhow!("no matching tag for {}", spec.repo))?
            .name;
        Ok(LatestInfo {
            version: normalize_version(&tag, spec.tag_prefix.as_deref()),
            url: self.release_url(spec, &tag),
            tag,
        })
    }

    async fn fetch_github_releases(&self, spec: &ForgeRef) -> Result<Vec<RawRelease>> {
        let url = format!(
            "{}/repos/{}/releases?per_page=15",
            self.ep.github_api, spec.repo
        );
        let mut req = self
            .http
            .get(&url)
            .header(ACCEPT, "application/vnd.github+json");
        if let Some(tok) = &self.github_token {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            bail!("GitHub releases HTTP {} for {}", resp.status(), spec.repo);
        }
        let items: Vec<GhRelease> = resp.json().await.context("bad GitHub releases JSON")?;
        Ok(items
            .into_iter()
            .filter(|r| !r.draft)
            .map(|r| RawRelease {
                tag: r.tag_name,
                name: r.name.unwrap_or_default(),
                body: r.body.unwrap_or_default(),
                url: r.html_url,
                published_at: r.published_at,
            })
            .collect())
    }

    async fn fetch_gitlab_releases(
        &self,
        spec: &ForgeRef,
        limit: usize,
    ) -> Result<Vec<RawRelease>> {
        let url = format!(
            "{}/projects/{}/releases?per_page={limit}",
            self.ep.gitlab_api,
            encode_repo(&spec.repo)
        );
        let mut req = self.http.get(&url);
        if let Some(tok) = &self.gitlab_token {
            req = req.header("PRIVATE-TOKEN", tok);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            bail!("GitLab releases HTTP {} for {}", resp.status(), spec.repo);
        }
        let items: Vec<GlRelease> = resp.json().await?;
        Ok(items
            .into_iter()
            .map(|r| RawRelease {
                url: r
                    .links
                    .and_then(|l| l.self_link)
                    .unwrap_or_else(|| self.release_url(spec, &r.tag_name)),
                tag: r.tag_name,
                name: r.name.unwrap_or_default(),
                body: r.description.unwrap_or_default(),
                published_at: r.released_at,
            })
            .collect())
    }

    async fn fetch_codeberg_releases(&self, spec: &ForgeRef) -> Result<Vec<RawRelease>> {
        let url = format!(
            "{}/repos/{}/releases?limit=15",
            self.ep.codeberg_api, spec.repo
        );
        let resp = self.http.get(&url).send().await?;
        if !resp.status().is_success() {
            bail!("Codeberg releases HTTP {} for {}", resp.status(), spec.repo);
        }
        let items: Vec<GhRelease> = resp.json().await?;
        Ok(items
            .into_iter()
            .filter(|r| !r.draft)
            .map(|r| RawRelease {
                tag: r.tag_name,
                name: r.name.unwrap_or_default(),
                body: r.body.unwrap_or_default(),
                url: r.html_url,
                published_at: r.published_at,
            })
            .collect())
    }
}

struct RawRelease {
    tag: String,
    name: String,
    body: String,
    url: String,
    published_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct GhReleaseAssets {
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    draft: bool,
    published_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct GlRelease {
    tag_name: String,
    name: Option<String>,
    description: Option<String>,
    released_at: Option<DateTime<Utc>>,
    #[serde(rename = "_links")]
    links: Option<GlLinks>,
}

#[derive(Deserialize)]
struct GlLinks {
    #[serde(rename = "self")]
    self_link: Option<String>,
}

#[derive(Deserialize)]
struct TagObj {
    name: String,
}

pub fn normalize_version(raw: &str, prefix: Option<&str>) -> String {
    let mut s = raw.trim();
    // Only strip non-numeric prefixes (e.g. "app-", "release-"), never major-version filters like "v4.".
    if let Some(p) = prefix.filter(|p| !p.is_empty() && p.chars().all(|c| !c.is_ascii_digit())) {
        s = s.strip_prefix(p).unwrap_or(s);
    }
    s.strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s)
        .trim()
        .to_string()
}

pub fn guess_tag(ver: &str) -> String {
    let t = ver.trim();
    if t.starts_with('v') || t.starts_with('V') {
        t.into()
    } else {
        format!("v{t}")
    }
}

fn slice_releases<'a>(
    releases: &'a [RawRelease],
    from_ver: Option<&str>,
    to_ver: Option<&str>,
    prefix: Option<&str>,
) -> (Vec<&'a RawRelease>, Option<String>, Option<String>) {
    if releases.is_empty() {
        return (Vec::new(), None, None);
    }
    let start = to_ver
        .map(|v| normalize_version(v, prefix))
        .and_then(|t| {
            releases
                .iter()
                .position(|r| normalize_version(&r.tag, prefix) == t)
        })
        .unwrap_or(0);
    let to_tag = Some(releases[start].tag.clone());
    if let Some(from_n) = from_ver
        .map(|v| normalize_version(v, prefix))
        .filter(|v| !v.is_empty())
    {
        if let Some(off) = releases[start..]
            .iter()
            .position(|r| normalize_version(&r.tag, prefix) == from_n)
        {
            let end = start + off;
            let from_tag = Some(releases[end].tag.clone());
            let slice = if end == start {
                &releases[start..=start]
            } else {
                &releases[start..end]
            };
            return (slice.iter().collect(), from_tag, to_tag);
        }
    }
    let end = (start + 5).min(releases.len());
    (releases[start..end].iter().collect(), None, to_tag)
}

pub fn extract_changelog_lines(md: &str) -> Vec<String> {
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    static IMG: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static HEAD: OnceLock<Regex> = OnceLock::new();
    static BULLET: OnceLock<Regex> = OnceLock::new();

    let s = COMMENT
        .get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap())
        .replace_all(md, "");
    let s = IMG
        .get_or_init(|| Regex::new(r"!\[[^\]]*\]\([^)]+\)").unwrap())
        .replace_all(&s, "");
    let s = LINK
        .get_or_init(|| Regex::new(r"\[([^\]]+)\]\([^)]+\)").unwrap())
        .replace_all(&s, "$1");
    let s = TAG
        .get_or_init(|| Regex::new(r"<[^>]+>").unwrap())
        .replace_all(&s, "");
    let head_re = HEAD.get_or_init(|| Regex::new(r"^#{1,6}\s+").unwrap());
    let bullet_re = BULLET.get_or_init(|| Regex::new(r"^[-*+]\s+").unwrap());

    let mut out = Vec::new();
    for raw in s.lines() {
        let mut line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.to_ascii_lowercase().starts_with("full changelog:") {
            continue;
        }
        let cleaned = head_re.replace(line, "");
        let cleaned = bullet_re.replace(cleaned.trim(), "");
        let cleaned = cleaned.replace("**", "").replace("__", "").replace('`', "");
        line = cleaned.trim();
        if line.is_empty() {
            continue;
        }
        out.push(truncate(line, 180));
        if out.len() >= 12 {
            break;
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let b = input.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.into()
    } else {
        format!("{}...", s.chars().take(max).collect::<String>())
    }
}

fn encode_repo(repo: &str) -> String {
    repo.replace('/', "%2F")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_versions_and_slices_changelog() {
        assert_eq!(normalize_version("app-v1.2.3", Some("app-")), "1.2.3");
        assert_eq!(
            normalize_version("v4.0.20.3014", Some("v4.")),
            "4.0.20.3014"
        );
        let lines = extract_changelog_lines(
            "<!-- comment -->\n## Changes\n- Added **feature** ([PR #1](https://example.com))\n* Fixed <b>bug</b>\nFull Changelog: https://github.com/a/b/compare/1...2\n",
        );
        assert_eq!(lines, vec!["Changes", "Added feature (PR #1)", "Fixed bug"]);
        let mk = |t: &str| RawRelease {
            tag: t.into(),
            name: t.into(),
            body: "notes".into(),
            url: String::new(),
            published_at: None,
        };
        let rels = vec![mk("v2.5.0"), mk("v2.4.0"), mk("v2.3.0")];
        let (out, from, to) = slice_releases(&rels, Some("2.3.0"), Some("2.5.0"), None);
        assert_eq!(
            out.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(),
            vec!["v2.5.0", "v2.4.0"]
        );
        assert_eq!(from.as_deref(), Some("v2.3.0"));
        assert_eq!(to.as_deref(), Some("v2.5.0"));
    }
}
