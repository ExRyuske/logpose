use crate::app::Engine;
use crate::integrations::Integration;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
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
            .with_state(engine)
    }
}

async fn widget_json(State(engine): State<Arc<Engine>>) -> Json<Value> {
    let cfg = engine.config.read().await;
    Json(build_widget(
        &cfg.homarr_base_url(None),
        cfg.auth_token().is_some(),
    ))
}

pub fn build_widget(base_url: &str, use_bearer: bool) -> Value {
    let auth = if use_bearer { "bearer" } else { "none" };
    let template = r#"<Stack gap="xs" p="xs" h="100%" mih={0}>
  <Group justify="space-between" gap="xs" wrap="wrap">
    <Group gap="xs" wrap="nowrap">
      <TablerIcon name="package" size={18} />
      <Text fw={700} size="sm">LogPose</Text>
      <Badge size="xs" variant="light">{data.apps?.provider ?? data.status?.provider ?? "runtime"}</Badge>
      {data.status?.self_update?.updating && <Badge size="xs" color="cyan" variant="light">updating</Badge>}
      {!data.status?.self_update?.updating && data.status?.self_update?.status === "update_available" && <Badge size="xs" color="orange" variant="light">v{data.status.self_update.latest_version}</Badge>}
    </Group>
    <Group gap={6} wrap="wrap" justify="flex-end">
      {(inputs.view ?? "apps") === "apps" && (
        <Group gap={6} wrap="nowrap">
          <ActionButton requestId="checkAll" label="Check" size="compact-xs" variant="light" />
          <ActionButton requestId="updateAll" label="Update all" size="compact-xs" color="orange" disabled={(data.apps?.summary?.updates_available ?? 0) === 0} />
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
      {!status.apps?.loading && status.apps?.ok !== false && (data.apps?.apps ?? []).length === 0 && (
        <Text size="xs" c="dimmed">No apps found. Click Check.</Text>
      )}

      <ScrollArea flex={1} mih={0} type="auto" offsetScrollbars>
        <Accordion
          bind="openApp"
          variant="contained"
          radius="sm"
          chevronPosition="left"
          chevronSize={14}
          styles={{
            control: { padding: "4px 6px" },
            label: { padding: 0 },
            content: { padding: "6px 8px 8px" },
          }}
        >
          {(data.apps?.apps ?? []).map((item) => (
            <Accordion.Item key={item.id} value={item.id}>
              <Group gap={6} wrap="nowrap" align="center" pr={6}>
                <Accordion.Control style={{ flex: 1, minWidth: 0 }}>
                  <Group gap={6} wrap="nowrap" justify="space-between" style={{ minWidth: 0 }}>
                    <Group gap={6} wrap="nowrap" style={{ minWidth: 0, flex: 1 }}>
                      <Text size="xs" fw={600} truncate="end">{item.name}</Text>
                      <Text size="xs" c="dimmed" truncate="end" style={{ flex: 1, minWidth: 0 }}>
                        {item.current_version && item.latest_version && item.current_version !== item.latest_version
                          ? `${item.current_version} → ${item.latest_version}`
                          : (item.current_version ?? item.latest_version ?? item.detail ?? item.slug)}
                      </Text>
                    </Group>
                    <Badge
                      size="xs"
                      style={{ flexShrink: 0 }}
                      color={item.updating ? "cyan" : item.status === "update_available" ? "orange" : item.status === "up_to_date" ? "green" : item.status === "error" ? "red" : "gray"}
                    >
                      {item.updating ? "updating" : item.status === "update_available" ? "update" : item.status === "up_to_date" ? "ok" : item.status}
                    </Badge>
                  </Group>
                </Accordion.Control>
                <ActionButton
                  requestId="updateOne"
                  label={item.updating ? "..." : "Update"}
                  size="compact-xs"
                  color={item.status === "update_available" ? "orange" : "blue"}
                  disabled={Boolean(item.updating)}
                  params={{ id: item.id }}
                />
              </Group>

              <Accordion.Panel>
                {inputs.openApp === item.id && (
                  <Stack gap={6}>
                    <Group justify="space-between" gap="xs" wrap="wrap">
                      <Text size="xs" c="dimmed">#{item.id} · {item.slug}{item.detail ? ` · ${item.detail}` : ""}</Text>
                      <ToggleSwitch
                        requestId="setAuto"
                        label="Auto"
                        size="xs"
                        initialValue={Boolean(item.auto_update)}
                        enabledParams={{ id: item.id, enabled: true }}
                        disabledParams={{ id: item.id, enabled: false }}
                      />
                    </Group>

                    <Accordion
                      bind="openSection"
                      variant="separated"
                      radius="xs"
                      chevronPosition="left"
                      chevronSize={12}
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
                                      <Stack gap={6}>
                                        {(cl.entries ?? []).length === 0 ? (
                                          <Text size="xs" c="dimmed">{cl.summary || "No release notes."}</Text>
                                        ) : (
                                          (cl.entries ?? []).map((entry) => (
                                            <Paper key={entry.tag} p="xs" radius="xs" withBorder>
                                              <Stack gap={4}>
                                                <Group justify="space-between" gap={4} wrap="wrap">
                                                  <Anchor href={entry.url} target="_blank" size="xs" fw={600}>{entry.title}</Anchor>
                                                  {entry.published_at && <Text size="xs" c="dimmed">{Date.toLocaleDateString(entry.published_at, "en-US")}</Text>}
                                                </Group>
                                                {(entry.lines ?? []).length === 0 ? (
                                                  <Text size="xs" c="dimmed">(no release notes)</Text>
                                                ) : (
                                                  <Stack gap={2}>
                                                    {(entry.lines ?? []).map((ln, idx) => (
                                                      <Text key={idx} size="xs" c="dimmed">• {ln}</Text>
                                                    ))}
                                                  </Stack>
                                                )}
                                              </Stack>
                                            </Paper>
                                          ))
                                        )}
                                      </Stack>
                                    </ScrollArea.Autosize>
                                  </Stack>
                                )}
                              </SubFetch>
                            )}
                          </Accordion.Panel>
                        </Accordion.Item>
                      )}
                    </Accordion>
                  </Stack>
                )}
              </Accordion.Panel>
            </Accordion.Item>
          ))}
        </Accordion>
      </ScrollArea>
    </Stack>
  ) : (
    <ScrollArea flex={1} mih={0} type="auto" offsetScrollbars>
      <Stack gap="xs">
        {status.status?.ok === false && (
          <Alert color="red" title="Error">
            <Text size="xs">{status.status?.error ?? status.status?.statusText ?? "Request failed"}</Text>
          </Alert>
        )}
        {data.status && (
          <Stack gap="xs">
            <Paper p="sm" radius="sm" withBorder>
              <Stack gap="xs">
                <Group justify="space-between" gap="xs" wrap="wrap">
                  <Group gap={6} wrap="nowrap">
                    <Text size="xs" fw={600}>LogPose</Text>
                    <Badge size="xs" variant="light">
                      {data.status.self_update?.status === "update_available" && data.status.self_update?.latest_version
                        ? `v${data.status.version ?? "—"} → v${data.status.self_update.latest_version}`
                        : `v${data.status.version ?? "—"}`}
                    </Badge>
                    <Badge
                      size="xs"
                      color={data.status.self_update?.updating ? "cyan" : data.status.self_update?.status === "update_available" ? "orange" : data.status.self_update?.status === "up_to_date" ? "green" : data.status.self_update?.status === "error" ? "red" : "gray"}
                    >
                      {data.status.self_update?.updating ? "updating" : data.status.self_update?.status === "update_available" ? "update" : data.status.self_update?.status === "up_to_date" ? "ok" : (data.status.self_update?.status ?? "unknown")}
                    </Badge>
                  </Group>
                  <Group gap={6} wrap="nowrap">
                    <ActionButton requestId="selfCheck" label="Check" size="compact-xs" variant="light" />
                    <ActionButton
                      requestId="selfUpdate"
                      label={data.status.self_update?.updating ? "..." : "Update"}
                      size="compact-xs"
                      color="orange"
                      disabled={Boolean(data.status.self_update?.updating) || data.status.self_update?.status !== "update_available"}
                    />
                  </Group>
                </Group>
                {data.status.self_update?.status === "error" && data.status.self_update?.detail && (
                  <Text size="xs" c="red">{data.status.self_update.detail}</Text>
                )}
                <ToggleSwitch
                  requestId="setSelfAuto"
                  label="Auto-update LogPose"
                  size="xs"
                  initialValue={Boolean(data.status.settings?.self_auto_update)}
                  enabledParams={{ enabled: true }}
                  disabledParams={{ enabled: false }}
                />
                {Boolean(data.status.settings?.self_auto_update) && !data.status.settings?.auto_update && (
                  <Text size="xs" c="dimmed">Enable Global auto-update below for scheduled runs.</Text>
                )}
                <Accordion
                  bind="openSelfSection"
                  variant="separated"
                  radius="xs"
                  chevronPosition="left"
                  chevronSize={12}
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
                      {inputs.openSelfSection === "self:log" && (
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
                      {inputs.openSelfSection === "self:changelog" && (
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
                                <Stack gap={6}>
                                  {(cl.entries ?? []).length === 0 ? (
                                    <Text size="xs" c="dimmed">{cl.summary || "No release notes."}</Text>
                                  ) : (
                                    (cl.entries ?? []).map((entry) => (
                                      <Paper key={entry.tag} p="xs" radius="xs" withBorder>
                                        <Stack gap={4}>
                                          <Group justify="space-between" gap={4} wrap="wrap">
                                            <Anchor href={entry.url} target="_blank" size="xs" fw={600}>{entry.title}</Anchor>
                                            {entry.published_at && <Text size="xs" c="dimmed">{Date.toLocaleDateString(entry.published_at, "en-US")}</Text>}
                                          </Group>
                                          {(entry.lines ?? []).length === 0 ? (
                                            <Text size="xs" c="dimmed">(no release notes)</Text>
                                          ) : (
                                            <Stack gap={2}>
                                              {(entry.lines ?? []).map((ln, idx) => (
                                                <Text key={idx} size="xs" c="dimmed">• {ln}</Text>
                                              ))}
                                            </Stack>
                                          )}
                                        </Stack>
                                      </Paper>
                                    ))
                                  )}
                                </Stack>
                              </ScrollArea.Autosize>
                            </Stack>
                          )}
                        </SubFetch>
                      )}
                    </Accordion.Panel>
                  </Accordion.Item>
                </Accordion>
              </Stack>
            </Paper>

            <Paper p="sm" radius="sm" withBorder>
              <Stack gap="xs">
                <Group justify="space-between" gap="xs" wrap="wrap">
                  <Text size="xs" c="dimmed">Last check</Text>
                  <Text size="xs">{data.status.last_check ? Date.toLocaleString(data.status.last_check, "en-US") : "never"}</Text>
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
          </Stack>
        )}
      </Stack>
    </ScrollArea>
  )}
</Stack>"#;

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
            "selfCheck": { "source": "default", "kind": "action", "method": "POST", "path": "/self/check", "trigger": "manual", "auth": "inherit", "permission": "modify", "invalidates": ["status"] },
            "selfUpdate": { "source": "default", "kind": "action", "method": "POST", "path": "/self/update", "trigger": "manual", "auth": "inherit", "permission": "modify", "confirmation": { "title": "Update LogPose", "message": "Download latest LogPose release and restart the service?", "confirmLabel": "Update" }, "invalidates": ["status"] },
            "setSelfAuto": { "source": "default", "kind": "action", "method": "PATCH", "path": "/settings", "trigger": "manual", "auth": "inherit", "permission": "modify", "body": { "self_auto_update": { "$param": "enabled" } }, "invalidates": ["status"] },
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
    use regex::Regex;
    use std::collections::BTreeSet;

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
            "selfCheck",
            "selfUpdate",
            "selfLog",
            "selfChangelog",
            "setSelfAuto",
        ] {
            assert!(reqs.contains_key(required), "missing request {required}");
        }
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
        assert!(!tpl.contains(r#"trigger="manual""#));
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
}
