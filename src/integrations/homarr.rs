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
    let template = r#"<Stack gap="xs" p="sm" h="100%" mih={0}>
  <Group justify="space-between" gap="xs" wrap="wrap">
    <Group gap="xs" wrap="nowrap">
      <TablerIcon name="package" size={18} />
      <Text fw={700} size="sm">LogPose</Text>
      <Badge size="xs" variant="light">{data.apps?.provider ?? data.status?.provider ?? "runtime"}</Badge>
    </Group>
    <Group gap="xs" wrap="nowrap">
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
      <Group justify="space-between" gap="xs" wrap="wrap">
        <Group gap={6} wrap="wrap">
          <Badge size="xs" color="gray" variant="outline">Total: {data.apps?.summary?.total ?? 0}</Badge>
          <Badge size="xs" color={(data.apps?.summary?.updates_available ?? 0) > 0 ? "orange" : "green"} variant="light">Updates: {data.apps?.summary?.updates_available ?? 0}</Badge>
          <Badge size="xs" color="blue" variant="light">Auto: {data.apps?.summary?.auto_update_enabled ?? 0}</Badge>
        </Group>
        <Group gap={6} wrap="wrap">
          <ActionButton requestId="checkAll" label="Check" size="xs" variant="light" />
          <ActionButton requestId="updateAll" label="Update all" size="xs" color="orange" disabled={(data.apps?.summary?.updates_available ?? 0) === 0} />
        </Group>
      </Group>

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
        <SimpleGrid cols={{ base: 1, sm: 2 }} spacing="xs">
          {(data.apps?.apps ?? []).map((item) => (
            <Paper key={item.id} p="xs" radius="sm" withBorder>
              <Stack gap={6}>
                <Group justify="space-between" align="flex-start" gap="xs" wrap="wrap">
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

                <Group justify="space-between" gap="xs" wrap="wrap">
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

                {item.updating && (
                  <Collapsible title="Live log" defaultOpen={true}>
                    <SubFetch
                      requestId="appLog"
                      trigger="auto"
                      refreshInterval={2}
                      params={{ id: item.id }}
                      loadingLabel="Waiting for output..."
                    >
                      {(lg) => (
                        <Stack gap={4} pt={4}>
                          <Group justify="space-between" gap="xs">
                            <Badge size="xs" color={lg.updating ? "cyan" : "green"}>{lg.updating ? "running" : "done"}</Badge>
                            <RefreshButton requestId="apps" size="xs" variant="subtle" />
                          </Group>
                          <ScrollArea.Autosize mah={160} type="auto">
                            <Code block>{lg.log || "Starting update..."}</Code>
                          </ScrollArea.Autosize>
                        </Stack>
                      )}
                    </SubFetch>
                  </Collapsible>
                )}

                {!item.updating && item.last_log && (
                  <Collapsible title="Last log">
                    <ScrollArea.Autosize mah={160} type="auto">
                      <Code block>{item.last_log}</Code>
                    </ScrollArea.Autosize>
                  </Collapsible>
                )}

                {item.forge && (
                  <Collapsible title="Changelog">
                    <SubFetch
                      requestId="changelog"
                      trigger="manual"
                      params={{ id: item.id }}
                      loadingLabel="Loading changelog..."
                      triggerAriaLabel="Load changelog"
                      triggerContent={<Badge size="sm" variant="light" color="blue">Load changelog</Badge>}
                    >
                      {(cl) => (
                        <Stack gap={6} pt={4}>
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
                  </Collapsible>
                )}
              </Stack>
            </Paper>
          ))}
        </SimpleGrid>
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
          <Paper p="sm" radius="sm" withBorder>
            <Stack gap="xs">
              <Group justify="space-between" gap="xs" wrap="wrap">
                <Text size="xs" c="dimmed">Version</Text>
                <Badge size="xs" variant="light">v{data.status.version ?? "—"}</Badge>
              </Group>
              <Group justify="space-between" gap="xs" wrap="wrap">
                <Text size="xs" c="dimmed">Last check</Text>
                <Text size="xs">{data.status.last_check ? Date.toLocaleString(data.status.last_check, "en-US") : "never"}</Text>
              </Group>
              <Group gap={6} wrap="wrap">
                <Badge size="xs" color="gray" variant="outline">Apps: {data.status.summary?.total ?? 0}</Badge>
                <Badge size="xs" color={(data.status.summary?.updates_available ?? 0) > 0 ? "orange" : "green"} variant="light">Updates: {data.status.summary?.updates_available ?? 0}</Badge>
                <Badge size="xs" color="blue" variant="light">Auto: {data.status.summary?.auto_update_enabled ?? 0}</Badge>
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
        let path_re = Regex::new(r"\{param:([A-Za-z][A-Za-z0-9_-]*)\}").unwrap();
        let tpl = obj["template"].as_str().unwrap();
        assert!(!tpl.contains("new Date") && !tpl.contains("fetch("));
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
