use crate::providers::{ChunkCallback, ExecOutput, RuntimeProvider, Workload};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use uuid::Uuid;

pub struct ProxmoxProvider;

impl ProxmoxProvider {
    async fn pct(&self, args: &[&str], timeout_secs: u64) -> Result<(Option<i32>, String, String)> {
        let mut cmd = Command::new("pct");
        cmd.args(args).kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
            .await
            .with_context(|| format!("pct {} timed out after {timeout_secs}s", args.join(" ")))?
            .context("failed to execute pct")?;
        Ok((
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        ))
    }
}

#[async_trait]
impl RuntimeProvider for ProxmoxProvider {
    fn name(&self) -> &'static str {
        "proxmox"
    }

    async fn list(&self) -> Result<Vec<Workload>> {
        let (code, stdout, stderr) = self.pct(&["list"], 30).await?;
        if code != Some(0) {
            bail!("pct list failed ({code:?}): {}", stderr.trim());
        }
        let mut workloads = Vec::new();
        for (id, running, list_name) in parse_pct_list(&stdout) {
            let (cfg_name, is_template, description) = match self.pct(&["config", &id], 30).await {
                Ok((Some(0), cfg_out, _)) => parse_pct_config(&cfg_out),
                _ => (None, false, None),
            };
            workloads.push(Workload {
                name: cfg_name.unwrap_or(list_name),
                id,
                running,
                is_template,
                description,
            });
        }
        Ok(workloads)
    }

    async fn read_file(&self, id: &str, path: &str) -> Result<Option<String>> {
        let (code, stdout, stderr) = self.pct(&["exec", id, "--", "cat", path], 20).await?;
        if code == Some(0) {
            return Ok(Some(stdout));
        }
        let err_lc = stderr.to_ascii_lowercase();
        if err_lc.contains("no such file") {
            return Ok(None);
        }

        let tmp = std::env::temp_dir().join(format!("logpose-{id}-{}", Uuid::new_v4()));
        let tmp_str = tmp.to_string_lossy().to_string();
        let res = self.pct(&["pull", id, path, &tmp_str], 20).await;
        let content = match res {
            Ok((Some(0), _, _)) => std::fs::read(&tmp)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).to_string()),
            Ok((_, _, pull_err)) => {
                let p = pull_err.to_ascii_lowercase();
                if p.contains("no such file")
                    || p.contains("does not exist")
                    || p.contains("failed to open")
                    || p.contains("cannot stat")
                    || err_lc.contains("not running")
                {
                    None
                } else {
                    let _ = std::fs::remove_file(&tmp);
                    bail!("failed to read {path} from CT {id}: {}", pull_err.trim());
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        let _ = std::fs::remove_file(&tmp);
        Ok(content)
    }

    async fn exec(&self, id: &str, cmd: &str) -> Result<ExecOutput> {
        let wrapper =
            "if command -v bash >/dev/null 2>&1; then exec bash -c \"$1\"; else exec sh -c \"$1\"; fi";
        let (code, stdout, stderr) = self
            .pct(&["exec", id, "--", "sh", "-c", wrapper, "_", cmd], 900)
            .await?;
        let output = if stderr.trim().is_empty() {
            stdout
        } else if stdout.trim().is_empty() {
            stderr
        } else {
            format!(
                "{}\n--- stderr ---\n{}",
                stdout.trim_end(),
                stderr.trim_end()
            )
        };
        Ok(ExecOutput { code, output })
    }

    async fn exec_streaming(
        &self,
        id: &str,
        cmd: &str,
        on_chunk: ChunkCallback,
    ) -> Result<ExecOutput> {
        let wrapper =
            "if command -v bash >/dev/null 2>&1; then exec bash -c \"$1\"; else exec sh -c \"$1\"; fi";
        let mut child = Command::new("pct")
            .args(["exec", id, "--", "sh", "-c", wrapper, "_", cmd])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("failed to spawn pct exec")?;

        let mut stdout = child.stdout.take().context("missing stdout pipe")?;
        let mut stderr = child.stderr.take().context("missing stderr pipe")?;

        let cb_out = on_chunk.clone();
        let out_task = tokio::spawn(async move {
            let mut acc = Vec::new();
            let mut buf = [0u8; 1024];
            while let Ok(n) = stdout.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..n]);
                cb_out(&String::from_utf8_lossy(&buf[..n]));
            }
            acc
        });

        let cb_err = on_chunk;
        let err_task = tokio::spawn(async move {
            let mut acc = Vec::new();
            let mut buf = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..n]);
                cb_err(&String::from_utf8_lossy(&buf[..n]));
            }
            acc
        });

        let status = tokio::time::timeout(Duration::from_secs(900), child.wait())
            .await
            .context("pct exec timed out after 900s")?
            .context("failed waiting for pct exec")?;

        let out_bytes = out_task.await.unwrap_or_default();
        let err_bytes = err_task.await.unwrap_or_default();
        let stdout_str = String::from_utf8_lossy(&out_bytes).to_string();
        let stderr_str = String::from_utf8_lossy(&err_bytes).to_string();
        let output = if stderr_str.trim().is_empty() {
            stdout_str
        } else if stdout_str.trim().is_empty() {
            stderr_str
        } else {
            format!(
                "{}\n--- stderr ---\n{}",
                stdout_str.trim_end(),
                stderr_str.trim_end()
            )
        };
        Ok(ExecOutput {
            code: status.code(),
            output,
        })
    }
}

pub fn parse_pct_list(output: &str) -> Vec<(String, bool, String)> {
    output
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 2 || !cols[0].chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let running = cols[1].eq_ignore_ascii_case("running");
            let name = match cols.len() {
                2 => cols[0].to_string(),
                3 => cols[2].to_string(),
                _ => cols[3..].join(" "), // cols[2] is optional Lock column
            };
            Some((cols[0].to_string(), running, name))
        })
        .collect()
}

pub fn parse_pct_config(output: &str) -> (Option<String>, bool, Option<String>) {
    let (mut hostname, mut template, mut description) = (None, false, None);
    for line in output.lines() {
        let Some((k, v)) = line.trim().split_once(':') else {
            continue;
        };
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match k.trim() {
            "hostname" => hostname = Some(val.to_string()),
            "template" => template = matches!(val, "1" | "true" | "yes"),
            "description" => description = Some(percent_decode(val)),
            _ => {}
        }
    }
    (hostname, template, description)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pct_list_and_config() {
        let list = "VMID Status Lock Name\n100 running homarr\n101 stopped backup adguard\n";
        assert_eq!(
            parse_pct_list(list),
            vec![
                ("100".into(), true, "homarr".into()),
                ("101".into(), false, "adguard".into()),
            ]
        );
        let cfg = "hostname: homarr\ntemplate: 1\ndescription: https%3A%2F%2Fcommunity-scripts.org%2Fscripts%3Fid%3Dhomarr\n";
        let (host, tpl, desc) = parse_pct_config(cfg);
        assert_eq!(host.as_deref(), Some("homarr"));
        assert!(tpl);
        assert_eq!(
            desc.as_deref(),
            Some("https://community-scripts.org/scripts?id=homarr")
        );
    }
}
