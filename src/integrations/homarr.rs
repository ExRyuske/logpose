use crate::app::{ApiError, Engine};
use crate::integrations::Integration;
use anyhow::{bail, Context, Result};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct HomarrV2;

impl Integration for HomarrV2 {
    fn id(&self) -> &'static str {
        "homarr"
    }

    fn routes(&self, engine: Arc<Engine>) -> Router {
        Router::new()
            .route("/widget.json", get(widget_json))
            // Keep legacy endpoint returning the unified widget.
            .route("/widgets/updates.json", get(widget_json))
            .route("/export", get(widget_export))
            .route("/sync", post(widget_sync))
            .with_state(engine)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncOutcome {
    pub ok: bool,
    pub widget_id: String,
    pub version: String,
    pub management_path: String,
    pub synced_at: DateTime<Utc>,
}

async fn widget_json(State(engine): State<Arc<Engine>>) -> Json<Value> {
    let cfg = engine.config.read().await;
    Json(build_widget(
        &cfg.homarr_base_url(None),
        cfg.auth_token().is_some(),
    ))
}

async fn widget_export(State(engine): State<Arc<Engine>>) -> Result<Json<Value>, ApiError> {
    let cfg = engine.config.read().await;
    let manifest = build_widget(&cfg.homarr_base_url(None), cfg.auth_token().is_some());
    let json = serde_json::to_string_pretty(&manifest).map_err(ApiError::internal)?;
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "filename": "logpose.json",
        "json": json,
    })))
}

async fn widget_sync(State(engine): State<Arc<Engine>>) -> Result<Json<SyncOutcome>, ApiError> {
    Ok(Json(engine.sync_homarr_widget().await?))
}

fn extract_trpc_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = v["error"]["json"]["message"]
            .as_str()
            .or_else(|| v["error"]["message"].as_str())
        {
            return format!("HTTP {status}: {msg}");
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {trimmed}")
    }
}

pub async fn sync_widget_to_homarr(
    http: &reqwest::Client,
    homarr_url: &str,
    api_key: &str,
    widget_id_override: Option<&str>,
    manifest: &Value,
) -> Result<SyncOutcome> {
    let base = homarr_url.trim().trim_end_matches('/');
    let api_key = api_key.trim();
    if base.is_empty() {
        bail!("homarr_url is empty");
    }
    if api_key.is_empty() {
        bail!("homarr_api_key is empty");
    }

    let widget_id = match widget_id_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => {
            let list_url = format!("{base}/api/trpc/customWidget.list");
            let resp = http
                .get(&list_url)
                .header("ApiKey", api_key)
                .send()
                .await
                .context("failed to reach Homarr customWidget.list")?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                bail!(
                    "Homarr customWidget.list failed: {}",
                    extract_trpc_error(status, &text)
                );
            }
            let payload: Value = serde_json::from_str(&text)
                .context("invalid JSON from Homarr customWidget.list")?;
            let items = payload["result"]["data"]["json"]
                .as_array()
                .or_else(|| payload["result"]["data"].as_array())
                .context("unexpected customWidget.list response shape")?;

            let candidates: Vec<&Value> = items
                .iter()
                .filter(|item| item["migrationRequired"].as_bool() != Some(true))
                .collect();

            let mut matched: Vec<String> = candidates
                .iter()
                .filter(|item| {
                    item["name"]
                        .as_str()
                        .is_some_and(|n| n.trim().eq_ignore_ascii_case("logpose"))
                })
                .filter_map(|item| item["id"].as_str().map(str::to_string))
                .collect();

            if matched.is_empty() {
                matched = candidates
                    .iter()
                    .filter(|item| {
                        item["sources"].as_array().is_some_and(|sources| {
                            sources.iter().any(|src| {
                                src["name"]
                                    .as_str()
                                    .is_some_and(|n| n.trim().eq_ignore_ascii_case("logpose"))
                            })
                        })
                    })
                    .filter_map(|item| item["id"].as_str().map(str::to_string))
                    .collect();
            }

            match matched.len() {
                0 => bail!(
                    "No LogPose custom widget found in Homarr; import it once first or set homarr_widget_id"
                ),
                1 => matched.remove(0),
                _ => bail!(
                    "Multiple LogPose custom widgets found in Homarr ({}); set homarr_widget_id in config.toml",
                    matched.join(", ")
                ),
            }
        }
    };

    let update_url = format!("{base}/api/trpc/customWidget.update");
    let body = json!({
        "json": {
            "id": widget_id,
            "description": manifest["description"],
            "options": manifest["options"],
            "requests": manifest["requests"],
            "template": manifest["template"],
        }
    });
    let resp = http
        .post(&update_url)
        .header("ApiKey", api_key)
        .json(&body)
        .send()
        .await
        .context("failed to reach Homarr customWidget.update")?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!(
            "Homarr customWidget.update failed: {}",
            extract_trpc_error(status, &text)
        );
    }
    let payload: Value =
        serde_json::from_str(&text).unwrap_or_else(|_| Value::Object(Default::default()));
    let management_path = payload["result"]["data"]["json"]["managementPath"]
        .as_str()
        .or_else(|| payload["result"]["data"]["managementPath"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("/manage/custom-widgets/edit/{widget_id}"));

    Ok(SyncOutcome {
        ok: true,
        widget_id,
        version: env!("CARGO_PKG_VERSION").to_string(),
        management_path,
        synced_at: Utc::now(),
    })
}

pub fn build_widget(base_url: &str, use_bearer: bool) -> Value {
    let auth = if use_bearer { "bearer" } else { "none" };
    let template = r#"<Stack gap="xs" p="xs" h="100%" mih={0}>
  <Group justify="space-between" gap="xs" wrap="wrap">
    <Group gap="xs" wrap="nowrap">
      <TablerIcon name="package" size={18} />
      <Text fw={700} size="sm">LogPose</Text>
      <Badge size="xs" variant="light">{data.apps?.provider ?? data.status?.provider ?? "runtime"}</Badge>
    </Group>
    <Group gap="xs" wrap="wrap" justify="flex-end">
      {(inputs.view ?? "apps") === "apps" && (
        <Group gap="xs" wrap="nowrap">
          <ActionButton requestId="checkAll" label="Check" size="xs" variant="light" />
          <ActionButton requestId="updateAll" label="Update all" size="xs" color="orange" disabled={(data.apps?.summary?.updates_available ?? 0) === 0} />
        </Group>
      )}
      <SegmentedControl
        bind="view"
        size="xs"
        defaultValue="apps"
        data={[{ value: "apps", label: "Apps" }, { value: "control", label: "Control" }]}
      />
      <RefreshButton size="xs" variant="subtle" />
    </Group>
  </Group>

  {(inputs.view ?? "apps") === "apps" ? (
    <Stack gap="xs" flex={1} mih={0}>
      {status.apps?.ok === false && (
        <Alert color="red" title="Error">
          <Text size="xs">{status.apps?.error ?? status.apps?.statusText ?? "Request failed"}</Text>
        </Alert>
      )}
      {status.apps?.loading && !data.apps && <Text size="xs" c="dimmed">Loading...</Text>}
      {!status.apps?.loading && status.apps?.ok !== false && !data.status && (data.apps?.apps ?? []).length === 0 && (
        <Text size="xs" c="dimmed">No apps found. Click Check.</Text>
      )}

      <ScrollArea flex={1} mih={0} type="auto" offsetScrollbars>
        {data.status && ((options.filter ?? "all") === "all" || ((options.filter ?? "all") === "updates" && data.status.self_update?.status === "update_available") || ((options.filter ?? "all") === "auto_update" && Boolean(data.status.settings?.self_auto_update))) && (
          <Paper p="xs" radius="sm" withBorder mb="xs">
            <Group justify="space-between" align="flex-start" gap="xs" wrap="wrap" mb={6}>
              <Stack gap={0} style={{ minWidth: 0, flex: 1 }}>
                <Text size="sm" fw={600} lineClamp={1}>
                  LogPose <Text span size="xs" c="dimmed">self</Text>
                </Text>
                <Text size="xs" c="dimmed" lineClamp={1}>
                  logpose · {data.status.self_update?.current_version ?? data.status.version ?? "—"} → {data.status.self_update?.latest_version ?? "—"}
                </Text>
              </Stack>
              <Badge size="xs" color={data.status.self_update?.updating ? "cyan" : data.status.self_update?.status === "update_available" ? "orange" : data.status.self_update?.status === "up_to_date" ? "green" : data.status.self_update?.status === "error" ? "red" : "gray"}>
                {data.status.self_update?.updating ? "updating" : (data.status.self_update?.status ?? "unknown")}
              </Badge>
            </Group>

            <Group justify="space-between" gap="xs" wrap="wrap" mb={6}>
              <ToggleSwitch
                requestId="setSelfAuto"
                label="Auto"
                size="xs"
                initialValue={Boolean(data.status.settings?.self_auto_update)}
                enabledParams={{ enabled: true }}
                disabledParams={{ enabled: false }}
              />
              <ActionButton
                requestId="selfUpdate"
                label={data.status.self_update?.updating ? "Updating..." : "Update"}
                size="xs"
                color={data.status.self_update?.status === "update_available" ? "orange" : "blue"}
                disabled={Boolean(data.status.self_update?.updating) || data.status.self_update?.status !== "update_available"}
              />
            </Group>

            <Accordion
              bind="openSection"
              variant="separated"
              radius="xs"
              chevronPosition="left"
              chevronSize={12}
              keepMounted={false}
              transitionDuration={0}
              styles={{
                control: { padding: "4px 6px" },
                label: { padding: 0 },
                content: { padding: "6px 8px" },
              }}
            >
              <Accordion.Item value="self:log">
                <Accordion.Control>
                  <Group gap={6} wrap="nowrap">
                    <Text size="xs" fw={600}>{data.status.self_update?.updating ? "Live log" : "Log"}</Text>
                    {data.status.self_update?.updating && <Badge size="xs" color="cyan">running</Badge>}
                  </Group>
                </Accordion.Control>
                <Accordion.Panel>
                  {inputs.openSection === "self:log" && (
                    <SubFetch
                      requestId="selfLog"
                      trigger="auto"
                      refreshInterval={data.status.self_update?.updating ? 2 : 0}
                      loadingLabel="Loading log..."
                    >
                      {(lg) => (
                        <Stack gap={4}>
                          <Group justify="space-between" gap="xs">
                            <Badge size="xs" color={lg.updating ? "cyan" : lg.status === "error" ? "red" : "gray"}>
                              {lg.updating ? "running" : (lg.status ?? "log")}
                            </Badge>
                            <RefreshButton requestId="selfLog" size="xs" variant="subtle" />
                          </Group>
                          <ScrollArea.Autosize mah={180} type="auto">
                            <Code block>{lg.log || (lg.updating ? "Starting update..." : "No self-update logs yet.")}</Code>
                          </ScrollArea.Autosize>
                        </Stack>
                      )}
                    </SubFetch>
                  )}
                </Accordion.Panel>
              </Accordion.Item>

              <Accordion.Item value="self:changelog">
                <Accordion.Control>
                  <Text size="xs" fw={600}>Changelog</Text>
                </Accordion.Control>
                <Accordion.Panel>
                  {inputs.openSection === "self:changelog" && (
                    <SubFetch
                      requestId="selfChangelog"
                      trigger="auto"
                      loadingLabel="Loading changelog..."
                    >
                      {(cl) => (
                        <Stack gap={6}>
                          <Group justify="space-between" gap={4} wrap="wrap">
                            <Text size="xs" fw={600}>{cl.from_version ?? "—"} → {cl.to_version ?? "—"}</Text>
                            <Group gap={6} wrap="nowrap">
                              {cl.compare_url && <Anchor href={cl.compare_url} target="_blank" size="xs">Compare</Anchor>}
                              <RefreshButton requestId="selfChangelog" size="xs" variant="subtle" />
                            </Group>
                          </Group>
                          {cl.warning && <Alert color="orange" p="xs"><Text size="xs">{cl.warning}</Text></Alert>}
                          <ScrollArea.Autosize mah={200} type="auto">
                            {(cl.entries ?? []).length === 0 && (
                              <Text size="xs" c="dimmed">{cl.summary || "No release notes."}</Text>
                            )}
                            {(cl.entries ?? []).map((entry) => (
                              <Paper key={entry.tag} p="xs" radius="xs" withBorder mb={6}>
                                <Group justify="space-between" gap={4} wrap="wrap" mb={4}>
                                  <Anchor href={entry.url} target="_blank" size="xs" fw={600}>{entry.title}</Anchor>
                                  {entry.published_at && <Text size="xs" c="dimmed">{Date.toLocaleDateString(entry.published_at, "en-US")}</Text>}
                                </Group>
                                <Text size="xs" c="dimmed" style={{ whiteSpace: "pre-line" }}>
                                  {(entry.lines ?? []).length === 0 ? "(no release notes)" : "• " + entry.lines.join("\n• ")}
                                </Text>
                              </Paper>
                            ))}
                          </ScrollArea.Autosize>
                        </Stack>
                      )}
                    </SubFetch>
                  )}
                </Accordion.Panel>
              </Accordion.Item>
            </Accordion>
          </Paper>
        )}

        {(data.apps?.apps ?? []).map((item) => (
          <Paper key={item.id} p="xs" radius="sm" withBorder mb="xs">
            <Group justify="space-between" align="flex-start" gap="xs" wrap="wrap" mb={6}>
              <Stack gap={0} style={{ minWidth: 0, flex: 1 }}>
                <Text size="sm" fw={600} lineClamp={1}>
                  {item.name} <Text span size="xs" c="dimmed">#{item.id}</Text>
                </Text>
                <Text size="xs" c="dimmed" lineClamp={1}>
                  {item.slug} · {item.current_version || item.latest_version ? `${item.current_version ?? "—"} → ${item.latest_version ?? "—"}` : (item.detail ?? "—")}
                </Text>
              </Stack>
              <Badge size="xs" color={item.updating ? "cyan" : item.status === "update_available" ? "orange" : item.status === "up_to_date" ? "green" : item.status === "error" ? "red" : "gray"}>
                {item.updating ? "updating" : item.status}
              </Badge>
            </Group>

            <Group justify="space-between" gap="xs" wrap="wrap" mb={6}>
              <ToggleSwitch
                requestId="setAuto"
                label="Auto"
                size="xs"
                initialValue={Boolean(item.auto_update)}
                enabledParams={{ id: item.id, enabled: true }}
                disabledParams={{ id: item.id, enabled: false }}
              />
              <ActionButton
                requestId="updateOne"
                label={item.updating ? "Updating..." : "Update"}
                size="xs"
                color={item.status === "update_available" ? "orange" : "blue"}
                disabled={Boolean(item.updating)}
                params={{ id: item.id }}
              />
            </Group>

            <Accordion
              bind="openSection"
              variant="separated"
              radius="xs"
              chevronPosition="left"
              chevronSize={12}
              keepMounted={false}
              transitionDuration={0}
              styles={{
                control: { padding: "4px 6px" },
                label: { padding: 0 },
                content: { padding: "6px 8px" },
              }}
            >
              <Accordion.Item value={`${item.id}:log`}>
                <Accordion.Control>
                  <Group gap={6} wrap="nowrap">
                    <Text size="xs" fw={600}>{item.updating ? "Live log" : "Log"}</Text>
                    {item.updating && <Badge size="xs" color="cyan">running</Badge>}
                  </Group>
                </Accordion.Control>
                <Accordion.Panel>
                  {inputs.openSection === `${item.id}:log` && (
                    <SubFetch
                      requestId="appLog"
                      trigger="auto"
                      refreshInterval={item.updating ? 2 : 0}
                      params={{ id: item.id }}
                      loadingLabel="Loading log..."
                    >
                      {(lg) => (
                        <Stack gap={4}>
                          <Group justify="space-between" gap="xs">
                            <Badge size="xs" color={lg.updating ? "cyan" : lg.status === "error" ? "red" : "gray"}>
                              {lg.updating ? "running" : (lg.status ?? "log")}
                            </Badge>
                            <RefreshButton requestId="appLog" size="xs" variant="subtle" />
                          </Group>
                          <ScrollArea.Autosize mah={180} type="auto">
                            <Code block>{lg.log || (lg.updating ? "Starting update..." : "No update logs yet.")}</Code>
                          </ScrollArea.Autosize>
                        </Stack>
                      )}
                    </SubFetch>
                  )}
                </Accordion.Panel>
              </Accordion.Item>

              {item.forge && (
                <Accordion.Item value={`${item.id}:changelog`}>
                  <Accordion.Control>
                    <Text size="xs" fw={600}>Changelog</Text>
                  </Accordion.Control>
                  <Accordion.Panel>
                    {inputs.openSection === `${item.id}:changelog` && (
                      <SubFetch
                        requestId="changelog"
                        trigger="auto"
                        params={{ id: item.id }}
                        loadingLabel="Loading changelog..."
                      >
                        {(cl) => (
                          <Stack gap={6}>
                            <Group justify="space-between" gap={4} wrap="wrap">
                              <Text size="xs" fw={600}>{cl.from_version ?? "—"} → {cl.to_version ?? "—"}</Text>
                              <Group gap={6} wrap="nowrap">
                                {cl.compare_url && <Anchor href={cl.compare_url} target="_blank" size="xs">Compare</Anchor>}
                                <RefreshButton requestId="changelog" size="xs" variant="subtle" />
                              </Group>
                            </Group>
                            {cl.warning && <Alert color="orange" p="xs"><Text size="xs">{cl.warning}</Text></Alert>}
                            <ScrollArea.Autosize mah={200} type="auto">
                              {(cl.entries ?? []).length === 0 && (
                                <Text size="xs" c="dimmed">{cl.summary || "No release notes."}</Text>
                              )}
                              {(cl.entries ?? []).map((entry) => (
                                <Paper key={entry.tag} p="xs" radius="xs" withBorder mb={6}>
                                  <Group justify="space-between" gap={4} wrap="wrap" mb={4}>
                                    <Anchor href={entry.url} target="_blank" size="xs" fw={600}>{entry.title}</Anchor>
                                    {entry.published_at && <Text size="xs" c="dimmed">{Date.toLocaleDateString(entry.published_at, "en-US")}</Text>}
                                  </Group>
                                  <Text size="xs" c="dimmed" style={{ whiteSpace: "pre-line" }}>
                                    {(entry.lines ?? []).length === 0 ? "(no release notes)" : "• " + entry.lines.join("\n• ")}
                                  </Text>
                                </Paper>
                              ))}
                            </ScrollArea.Autosize>
                          </Stack>
                        )}
                      </SubFetch>
                    )}
                  </Accordion.Panel>
                </Accordion.Item>
              )}
            </Accordion>
          </Paper>
        ))}
      </ScrollArea>
    </Stack>
  ) : (
    <ScrollArea flex={1} mih={0} type="auto" offsetScrollbars>
      {status.status?.ok === false && (
        <Alert color="red" title="Error" mb="xs">
          <Text size="xs">{status.status?.error ?? status.status?.statusText ?? "Request failed"}</Text>
        </Alert>
      )}
      {data.status && (
        <Stack gap="xs">
          <Paper p="xs" radius="sm" withBorder>
            <Stack gap="xs">
              <Group justify="space-between" gap="xs" wrap="wrap">
                <Text size="sm" fw={600}>Settings</Text>
                <Text size="xs" c="dimmed">Last check: {data.status.last_check ? Date.toLocaleString(data.status.last_check, "en-US") : "never"}</Text>
              </Group>
              <ToggleSwitch
                requestId="setGlobalAuto"
                label="Global auto-update"
                size="xs"
                initialValue={Boolean(data.status.settings?.auto_update)}
                enabledParams={{ enabled: true }}
                disabledParams={{ enabled: false }}
              />
              <Group gap="xs" align="flex-end" wrap="wrap">
                <Select
                  bind="interval"
                  label="Check interval"
                  size="xs"
                  defaultValue={String(data.status.settings?.check_interval_minutes ?? 60)}
                  data={[{ value: "15", label: "15 min" }, { value: "30", label: "30 min" }, { value: "60", label: "1 hour" }, { value: "360", label: "6 hours" }, { value: "1440", label: "Daily" }]}
                />
                <ActionButton
                  requestId="setInterval"
                  label="Save"
                  size="xs"
                  variant="light"
                  params={{ minutes: inputs.interval ?? String(data.status.settings?.check_interval_minutes ?? 60) }}
                />
              </Group>
              <Group gap="xs" wrap="wrap">
                <ActionButton requestId="checkAll" label="Check now" size="xs" variant="light" />
                <ActionButton requestId="runAuto" label="Run auto-updates" size="xs" color="orange" />
              </Group>
            </Stack>
          </Paper>

          <Paper p="xs" radius="sm" withBorder>
            <Group justify="space-between" align="flex-start" gap="xs" wrap="wrap" mb={6}>
              <Stack gap={0} style={{ minWidth: 0, flex: 1 }}>
                <Text size="sm" fw={600} lineClamp={1}>Homarr widget</Text>
                <Text size="xs" c="dimmed" lineClamp={1}>
                  widget · __WIDGET_VERSION__ → {data.status.version ?? "—"}
                </Text>
              </Stack>
              <Badge size="xs" color={data.status.version && data.status.version !== "__WIDGET_VERSION__" ? "orange" : "green"}>
                {data.status.version && data.status.version !== "__WIDGET_VERSION__" ? "update_available" : "up_to_date"}
              </Badge>
            </Group>

            <Group justify="space-between" gap="xs" wrap="wrap" mb={6}>
              {data.status.homarr_widget?.configured ? (
                <ToggleSwitch
                  requestId="setHomarrAutoSync"
                  label="Auto"
                  size="xs"
                  initialValue={Boolean(data.status.settings?.homarr_auto_sync)}
                  enabledParams={{ enabled: true }}
                  disabledParams={{ enabled: false }}
                />
              ) : (
                <Text size="xs" c="dimmed">Configure homarr_url & homarr_api_key for auto-sync</Text>
              )}
              <ActionButton
                requestId="syncWidget"
                label="Update widget"
                size="xs"
                color={data.status.version && data.status.version !== "__WIDGET_VERSION__" ? "orange" : "blue"}
                disabled={!data.status.homarr_widget?.configured}
              />
            </Group>

            {data.status.homarr_widget?.last_error && (
              <Text size="xs" c="red" mb={6}>{data.status.homarr_widget.last_error}</Text>
            )}

            <Accordion
              bind="openControlSection"
              variant="separated"
              radius="xs"
              chevronPosition="left"
              chevronSize={12}
              keepMounted={false}
              transitionDuration={0}
              styles={{
                control: { padding: "4px 6px" },
                label: { padding: 0 },
                content: { padding: "6px 8px" },
              }}
            >
              <Accordion.Item value="widget:export">
                <Accordion.Control>
                  <Text size="xs" fw={600}>Export JSON</Text>
                </Accordion.Control>
                <Accordion.Panel>
                  {inputs.openControlSection === "widget:export" && (
                    <SubFetch
                      requestId="widgetExport"
                      trigger="auto"
                      loadingLabel="Building widget JSON..."
                    >
                      {(exp) => (
                        <Stack gap={6}>
                          <Group justify="space-between" gap="xs" wrap="wrap">
                            <Group gap="xs" wrap="nowrap">
                              <CopyButton value={exp.json} />
                              <Text size="xs" c="dimmed">v{exp.version}</Text>
                            </Group>
                            <Anchor href="/manage/custom-widgets" target="_blank" size="xs">Open Homarr Widgets</Anchor>
                          </Group>
                          <Text size="xs" c="dimmed">Copy JSON, open Homarr Custom Widgets, and press Ctrl+V to import.</Text>
                        </Stack>
                      )}
                    </SubFetch>
                  )}
                </Accordion.Panel>
              </Accordion.Item>
            </Accordion>
          </Paper>
        </Stack>
      )}
    </ScrollArea>
  )}
</Stack>"#
        .replace("__WIDGET_VERSION__", env!("CARGO_PKG_VERSION"));

    json!({
        "$schema": "homarr-custom-widget-v2",
        "name": "LogPose",
        "description": "Monitor Community Scripts updates, view clean changelogs, stream live update logs, and control LogPose.",
        "sources": { "default": { "type": "http", "name": "LogPose", "baseUrl": base_url, "auth": auth } },
        "options": {
            "filter": {
                "label": "Filter",
                "control": "select",
                "default": "all",
                "choices": [
                    { "label": "All", "value": "all" },
                    { "label": "Updates available", "value": "updates" },
                    { "label": "Auto-update", "value": "auto_update" }
                ]
            }
        },
        "requests": {
            "apps": { "source": "default", "kind": "query", "method": "GET", "path": "/apps", "trigger": "load", "query": { "filter": { "$option": "filter" } }, "auth": "inherit", "permission": "view", "cacheSeconds": 10 },
            "status": { "source": "default", "kind": "query", "method": "GET", "path": "/status", "trigger": "load", "auth": "inherit", "permission": "view", "cacheSeconds": 10 },
            "changelog": { "source": "default", "kind": "query", "method": "GET", "path": "/apps/{param:id}/changelog", "trigger": "manual", "auth": "inherit", "permission": "view", "cacheSeconds": 60 },
            "appLog": { "source": "default", "kind": "query", "method": "GET", "path": "/apps/{param:id}/log", "trigger": "manual", "auth": "inherit", "permission": "view", "cacheSeconds": 0 },
            "selfChangelog": { "source": "default", "kind": "query", "method": "GET", "path": "/self/changelog", "trigger": "manual", "auth": "inherit", "permission": "view", "cacheSeconds": 60 },
            "selfLog": { "source": "default", "kind": "query", "method": "GET", "path": "/self/log", "trigger": "manual", "auth": "inherit", "permission": "view", "cacheSeconds": 0 },
            "selfUpdate": { "source": "default", "kind": "action", "method": "POST", "path": "/self/update", "trigger": "manual", "auth": "inherit", "permission": "modify", "confirmation": { "title": "Update LogPose", "message": "Download latest LogPose release and restart the service?", "confirmLabel": "Update" }, "invalidates": ["status"] },
            "setSelfAuto": { "source": "default", "kind": "action", "method": "PATCH", "path": "/settings", "trigger": "manual", "auth": "inherit", "permission": "modify", "body": { "self_auto_update": { "$param": "enabled" } }, "invalidates": ["status"] },
            "widgetExport": { "source": "default", "kind": "query", "method": "GET", "path": "/integrations/homarr/export", "trigger": "manual", "auth": "inherit", "permission": "view", "cacheSeconds": 0 },
            "syncWidget": { "source": "default", "kind": "action", "method": "POST", "path": "/integrations/homarr/sync", "trigger": "manual", "auth": "inherit", "permission": "modify", "confirmation": { "title": "Update Homarr widget", "message": "Push the latest LogPose widget definition to Homarr?", "confirmLabel": "Update" }, "invalidates": ["status"] },
            "setHomarrAutoSync": { "source": "default", "kind": "action", "method": "PATCH", "path": "/settings", "trigger": "manual", "auth": "inherit", "permission": "modify", "body": { "homarr_auto_sync": { "$param": "enabled" } }, "invalidates": ["status"] },
            "checkAll": { "source": "default", "kind": "action", "method": "POST", "path": "/apps/check", "trigger": "manual", "auth": "inherit", "permission": "modify", "invalidates": ["apps", "status"] },
            "updateOne": { "source": "default", "kind": "action", "method": "POST", "path": "/apps/{param:id}/update", "trigger": "manual", "auth": "inherit", "permission": "modify", "confirmation": { "title": "Update app", "message": "Run Community Scripts update?", "confirmLabel": "Update" }, "invalidates": ["apps", "status"] },
            "updateAll": { "source": "default", "kind": "action", "method": "POST", "path": "/apps/update-all", "trigger": "manual", "auth": "inherit", "permission": "modify", "confirmation": { "title": "Update all", "message": "Queue updates for all outdated apps?", "confirmLabel": "Update all" }, "invalidates": ["apps", "status"] },
            "runAuto": { "source": "default", "kind": "action", "method": "POST", "path": "/apps/update-all", "trigger": "manual", "query": { "auto_only": "true" }, "auth": "inherit", "permission": "modify", "confirmation": { "title": "Run auto-updates", "message": "Update apps with auto-update enabled?", "confirmLabel": "Run" }, "invalidates": ["apps", "status"] },
            "setAuto": { "source": "default", "kind": "action", "method": "PATCH", "path": "/apps/{param:id}", "trigger": "manual", "auth": "inherit", "permission": "modify", "body": { "auto_update": { "$param": "enabled" } }, "invalidates": ["apps", "status"] },
            "setGlobalAuto": { "source": "default", "kind": "action", "method": "PATCH", "path": "/settings", "trigger": "manual", "auth": "inherit", "permission": "modify", "body": { "auto_update": { "$param": "enabled" } }, "invalidates": ["status"] },
            "setInterval": { "source": "default", "kind": "action", "method": "PATCH", "path": "/settings", "trigger": "manual", "auth": "inherit", "permission": "modify", "body": { "check_interval_minutes": { "$param": "minutes" } }, "invalidates": ["status"] }
        },
        "template": template
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use regex::Regex;
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    fn collect_params(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Array(xs) => xs.iter().for_each(|x| collect_params(x, out)),
            Value::Object(m) => {
                if m.len() == 1 {
                    if let Some(Value::String(n)) = m.get("$param") {
                        out.insert(n.clone());
                        return;
                    }
                }
                m.values().for_each(|x| collect_params(x, out));
            }
            _ => {}
        }
    }

    fn validate(manifest: &Value) {
        let obj = manifest.as_object().unwrap();
        assert_eq!(obj["$schema"].as_str(), Some("homarr-custom-widget-v2"));
        assert!(obj["sources"]["default"]["baseUrl"]
            .as_str()
            .unwrap()
            .starts_with("http"));
        assert!(matches!(
            obj["sources"]["default"]["auth"].as_str(),
            Some("none" | "bearer")
        ));

        let reqs = obj["requests"].as_object().unwrap();
        for required in [
            "selfUpdate",
            "selfLog",
            "selfChangelog",
            "setSelfAuto",
            "syncWidget",
            "setHomarrAutoSync",
            "widgetExport",
        ] {
            assert!(reqs.contains_key(required), "missing request {required}");
        }
        assert!(!reqs.contains_key("selfCheck"));
        let path_re = Regex::new(r"\{param:([A-Za-z][A-Za-z0-9_-]*)\}").unwrap();
        let tpl = obj["template"].as_str().unwrap();
        assert!(!tpl.contains("new Date") && !tpl.contains("fetch("));
        assert!(
            !tpl.contains("Total:")
                && !tpl.contains("Updates:")
                && !tpl.contains("Auto:")
                && !tpl.contains("Apps:")
        );
        assert!(!tpl.contains("<Collapsible"));
        assert!(!tpl.contains("<SimpleGrid"));
        assert!(!tpl.contains(r#"trigger="manual""#));
        assert!(tpl.contains("keepMounted={false}"));
        assert!(tpl.contains("transitionDuration={0}"));
        assert!(!tpl.contains("(entry.lines ?? []).map"));
        assert!(!tpl.contains("__WIDGET_VERSION__"));
        assert!(tpl.contains(env!("CARGO_PKG_VERSION")));
        assert!(tpl.contains("<CopyButton"));
        assert!(!tpl.contains("compact-xs"));
        assert!(tpl.len() <= 50_000);

        let cb_re = Regex::new(r"\(([A-Za-z_][A-Za-z0-9_]*)(?:,\s*[A-Za-z_][A-Za-z0-9_]*)?\)\s*=>")
            .unwrap();
        for cap in cb_re.captures_iter(tpl) {
            assert!(
                !matches!(&cap[1], "data" | "status" | "options" | "inputs"),
                "callback arg '{}' shadows Homarr global",
                &cap[1]
            );
        }

        let tag_re =
            Regex::new(r#"<(ActionButton|ToggleSwitch|SubFetch|RefreshButton)\b([^>]*)/?>"#)
                .unwrap();
        let id_re = Regex::new(r#"requestId="([^"]+)""#).unwrap();
        let p_re = Regex::new(r#"\bparams=\{\{([^}]*)\}\}"#).unwrap();
        let ep_re = Regex::new(r#"\benabledParams=\{\{([^}]*)\}\}"#).unwrap();
        let dp_re = Regex::new(r#"\bdisabledParams=\{\{([^}]*)\}\}"#).unwrap();
        let k_re = Regex::new(r#"([A-Za-z_][A-Za-z0-9_]*)\s*:"#).unwrap();

        for cap in tag_re.captures_iter(tpl) {
            let (comp, attrs) = (&cap[1], &cap[2]);
            let Some(id_cap) = id_re.captures(attrs) else {
                assert_eq!(comp, "RefreshButton", "{comp} requires literal requestId");
                continue;
            };
            let rid = &id_cap[1];
            let req = reqs
                .get(rid)
                .unwrap_or_else(|| panic!("unknown request {rid}"));
            let expected_kind = match comp {
                "ActionButton" | "ToggleSwitch" => "action",
                _ => "query",
            };
            assert_eq!(
                req["kind"].as_str(),
                Some(expected_kind),
                "{comp} {rid} kind mismatch"
            );
            if comp == "SubFetch" {
                assert_eq!(
                    req["trigger"].as_str(),
                    Some("manual"),
                    "SubFetch request '{rid}' must have trigger: manual"
                );
            }
            let mut want = BTreeSet::new();
            for c in path_re.captures_iter(req["path"].as_str().unwrap()) {
                want.insert(c[1].to_string());
            }
            if let Some(q) = req.get("query") {
                collect_params(q, &mut want);
            }
            if let Some(b) = req.get("body") {
                collect_params(b, &mut want);
            }
            if comp == "ToggleSwitch" {
                for re in [&ep_re, &dp_re] {
                    let got: BTreeSet<_> = re
                        .captures(attrs)
                        .map(|c| c[1].to_string())
                        .unwrap_or_default()
                        .split(',')
                        .filter_map(|s| k_re.captures(s).map(|c| c[1].to_string()))
                        .collect();
                    assert_eq!(got, want, "{comp} {rid}");
                }
            } else if comp == "ActionButton" || comp == "SubFetch" {
                let inner = p_re
                    .captures(attrs)
                    .map(|c| c[1].to_string())
                    .unwrap_or_default();
                let got: BTreeSet<_> = k_re
                    .captures_iter(&inner)
                    .map(|c| c[1].to_string())
                    .collect();
                assert_eq!(got, want, "{comp} {rid}");
            }
        }
    }

    #[test]
    fn unified_widget_passes_homarr_v2_checks() {
        validate(&build_widget("http://10.0.0.10:8080/api/v1", true));
        validate(&build_widget("http://10.0.0.10:8080/api/v1", false));
    }

    #[tokio::test]
    async fn syncs_widget_via_homarr_trpc_api() {
        let captured = Arc::new(Mutex::new(None::<Value>));
        let cap_ref = captured.clone();
        let app = Router::new()
            .route(
                "/api/trpc/customWidget.list",
                get(|headers: HeaderMap| async move {
                    if headers.get("ApiKey").and_then(|v| v.to_str().ok()) != Some("id.secret") {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "json": { "message": "UNAUTHORIZED" } } })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "result": {
                                "data": {
                                    "json": [
                                        { "id": "legacy-1", "name": "LogPose", "migrationRequired": true, "sources": [] },
                                        { "id": "other-1", "name": "Weather", "migrationRequired": false, "sources": [{ "name": "OpenWeather" }] },
                                        { "id": "lp-42", "name": "LogPose", "migrationRequired": false, "sources": [{ "name": "LogPose" }] }
                                    ]
                                }
                            }
                        })),
                    )
                }),
            )
            .route(
                "/api/trpc/customWidget.update",
                post(move |headers: HeaderMap, Json(body): Json<Value>| {
                    let cap_ref = cap_ref.clone();
                    async move {
                        if headers.get("ApiKey").and_then(|v| v.to_str().ok()) != Some("id.secret") {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "error": { "json": { "message": "UNAUTHORIZED" } } })),
                            );
                        }
                        *cap_ref.lock().unwrap() = Some(body.clone());
                        let id = body["json"]["id"].as_str().unwrap_or("unknown");
                        (
                            StatusCode::OK,
                            Json(json!({
                                "result": {
                                    "data": {
                                        "json": {
                                            "id": id,
                                            "managementPath": format!("/manage/custom-widgets/edit/{id}")
                                        }
                                    }
                                }
                            })),
                        )
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        let http = reqwest::Client::new();
        let manifest = build_widget("http://10.0.0.10:8080/api/v1", true);

        let outcome = sync_widget_to_homarr(&http, &base, "id.secret", None, &manifest)
            .await
            .unwrap();
        assert!(outcome.ok);
        assert_eq!(outcome.widget_id, "lp-42");
        assert_eq!(outcome.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(outcome.management_path, "/manage/custom-widgets/edit/lp-42");

        let sent = captured.lock().unwrap().clone().unwrap();
        let inner = sent["json"].as_object().unwrap();
        assert_eq!(inner["id"].as_str(), Some("lp-42"));
        assert!(inner.contains_key("description"));
        assert!(inner.contains_key("options"));
        assert!(inner.contains_key("requests"));
        assert!(inner.contains_key("template"));
        for forbidden in ["$schema", "name", "sources", "secrets"] {
            assert!(
                !inner.contains_key(forbidden),
                "unexpected field '{forbidden}' in customWidget.update body"
            );
        }

        let err = sync_widget_to_homarr(&http, &base, "wrong.key", None, &manifest)
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("401") && err.to_string().contains("UNAUTHORIZED"));

        // Empty list case
        let empty_app = Router::new().route(
            "/api/trpc/customWidget.list",
            get(|| async { Json(json!({ "result": { "data": { "json": [] } } })) }),
        );
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener2, empty_app).await.unwrap();
        });
        let missing_err = sync_widget_to_homarr(
            &http,
            &format!("http://{addr2}"),
            "id.secret",
            None,
            &manifest,
        )
        .await
        .err()
        .unwrap();
        assert!(missing_err
            .to_string()
            .contains("No LogPose custom widget found"));
    }
}
