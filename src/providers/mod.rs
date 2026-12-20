pub mod proxmox;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct Workload {
    pub id: String,
    pub name: String,
    pub running: bool,
    pub is_template: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub code: Option<i32>,
    pub output: String,
}

impl ExecOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

pub type ChunkCallback = Arc<dyn for<'a> Fn(&'a str) + Send + Sync + 'static>;

#[async_trait]
pub trait RuntimeProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn list(&self) -> Result<Vec<Workload>>;
    async fn read_file(&self, id: &str, path: &str) -> Result<Option<String>>;
    async fn exec(&self, id: &str, cmd: &str) -> Result<ExecOutput>;

    async fn exec_streaming(
        &self,
        id: &str,
        cmd: &str,
        on_chunk: ChunkCallback,
    ) -> Result<ExecOutput> {
        let out = self.exec(id, cmd).await?;
        if !out.output.is_empty() {
            on_chunk(&out.output);
        }
        Ok(out)
    }
}

pub fn build_provider(kind: &str) -> Result<Arc<dyn RuntimeProvider>> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "proxmox" | "pve" => Ok(Arc::new(proxmox::ProxmoxProvider)),
        "mock" | "demo" => Ok(Arc::new(MockProvider::demo())),
        other => bail!("unsupported provider '{other}' (expected 'proxmox' or 'mock')"),
    }
}

struct MockCt {
    workload: Workload,
    files: HashMap<String, String>,
    update_out: String,
    update_set: Option<(String, String)>,
}

pub struct MockProvider(Mutex<BTreeMap<String, MockCt>>);

impl MockProvider {
    pub fn demo() -> Self {
        let ct = |id: &str,
                  name: &str,
                  running: bool,
                  desc: Option<&str>,
                  files: &[(&str, &str)],
                  out: &str,
                  set: Option<(&str, &str)>| {
            (
                id.to_string(),
                MockCt {
                    workload: Workload {
                        id: id.into(),
                        name: name.into(),
                        running,
                        is_template: false,
                        description: desc.map(str::to_string),
                    },
                    files: files
                        .iter()
                        .map(|(k, v)| ((*k).into(), (*v).into()))
                        .collect(),
                    update_out: out.into(),
                    update_set: set.map(|(k, v)| (k.into(), v.into())),
                },
            )
        };
        Self(Mutex::new(BTreeMap::from([
            ct("101", "homarr", true, None, &[
                ("/usr/bin/update", "bash -c \"$(curl -fsSL https://raw.githubusercontent.com/community-scripts/ProxmoxVE/main/ct/homarr.sh)\""),
                ("/root/.homarr", "2.0.0\n"),
            ], "Checking for update: homarr\nUpdated successfully!\n", Some(("/root/.homarr", "2.5.0\n"))),
            ct("102", "adguard", true, None, &[
                ("/usr/bin/update", "bash -c \"$(curl -fsSL https://git.community-scripts.org/community-scripts/ProxmoxVE/raw/branch/main/ct/adguard.sh)\""),
            ], "No update required.\n", None),
            ct("103", "jellyfin", true, None, &[
                ("/usr/bin/update", "bash -c \"$(curl -fsSL https://raw.githubusercontent.com/community-scripts/ProxmoxVE/main/ct/jellyfin.sh)\""),
            ], "apt upgrade jellyfin done.\n", None),
            ct("104", "custom-db", true, Some("Internal database"), &[], "", None),
            ct("105", "pihole", false, Some("https://community-scripts.org/scripts?id=pihole"), &[], "pihole updated.\n", None),
        ])))
    }
}

#[async_trait]
impl RuntimeProvider for MockProvider {
    fn name(&self) -> &'static str {
        "mock"
    }

    async fn list(&self) -> Result<Vec<Workload>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .values()
            .map(|c| c.workload.clone())
            .collect())
    }

    async fn read_file(&self, id: &str, path: &str) -> Result<Option<String>> {
        let map = self.0.lock().unwrap();
        let ct = map
            .get(id)
            .ok_or_else(|| anyhow!("unknown workload {id}"))?;
        Ok(ct.files.get(path).cloned())
    }

    async fn exec(&self, id: &str, cmd: &str) -> Result<ExecOutput> {
        let mut map = self.0.lock().unwrap();
        let ct = map
            .get_mut(id)
            .ok_or_else(|| anyhow!("unknown workload {id}"))?;
        if cmd.contains("git.community-scripts.org") {
            if let Some(f) = ct.files.get_mut("/usr/bin/update") {
                *f = f
                    .replace(
                        "https://git.community-scripts.org/",
                        "https://raw.githubusercontent.com/",
                    )
                    .replace("/raw/branch/", "/");
            }
            return Ok(ExecOutput {
                code: Some(0),
                output: "repaired\n".into(),
            });
        }
        if cmd.contains("/usr/bin/update") {
            if let Some((k, v)) = ct.update_set.clone() {
                ct.files.insert(k, v);
            }
            return Ok(ExecOutput {
                code: Some(0),
                output: ct.update_out.clone(),
            });
        }
        Ok(ExecOutput {
            code: Some(0),
            output: String::new(),
        })
    }
}
