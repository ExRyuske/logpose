use crate::app::{ApiError, AppPatch, Engine, SettingsPatch};
use crate::integrations::mount_integrations;
use crate::self_update::RestartMode;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};

pub fn router(engine: Arc<Engine>) -> Router {
    let protected = Router::new()
        .route("/status", get(status))
        .route("/apps", get(list_apps))
        .route("/apps/check", post(check_apps))
        .route("/apps/update-all", post(update_all))
        .route("/apps/{id}", patch(patch_app))
        .route("/apps/{id}/changelog", get(changelog))
        .route("/apps/{id}/log", get(app_log))
        .route("/apps/{id}/update", post(update_app))
        .route("/self", get(self_status))
        .route("/self/check", post(check_self))
        .route("/self/update", post(update_self))
        .route("/self/changelog", get(self_changelog))
        .route("/self/log", get(self_log))
        .route("/settings", patch(patch_settings))
        .with_state(engine.clone())
        .nest("/integrations", mount_integrations(engine.clone()))
        .layer(middleware::from_fn_with_state(engine, bearer_auth));

    Router::new()
        .nest(
            "/api/v1",
            Router::new().route("/health", get(health)).merge(protected),
        )
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
}

async fn bearer_auth(
    State(engine): State<Arc<Engine>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let Some(expected) = engine.config.read().await.auth_token().map(str::to_string) else {
        return next.run(req).await;
    };
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .is_some_and(|tok| tok.trim() == expected);
    if ok {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response()
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

async fn status(State(engine): State<Arc<Engine>>) -> Response {
    let cfg = engine.config.read().await.clone();
    let (summary, _, last_check) = engine.list_apps(None).await;
    let last_auto_update = engine.state.read().await.last_auto_update;
    let self_update = engine.self_status().await;
    let homarr_widget = engine.homarr_widget_status().await;
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "provider": engine.provider.name(),
        "checking": engine.is_checking(),
        "last_check": last_check,
        "last_auto_update": last_auto_update,
        "summary": summary,
        "self_update": self_update,
        "homarr_widget": homarr_widget,
        "settings": {
            "auto_update": cfg.auto_update,
            "self_auto_update": cfg.self_auto_update,
            "homarr_auto_sync": cfg.homarr_auto_sync,
            "check_interval_minutes": cfg.check_interval_minutes
        },
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct AppsQuery {
    filter: Option<String>,
}

async fn list_apps(State(engine): State<Arc<Engine>>, Query(q): Query<AppsQuery>) -> Response {
    let (summary, apps, last_check) = engine.list_apps(q.filter.as_deref()).await;
    Json(json!({
        "provider": engine.provider.name(),
        "last_check": last_check,
        "summary": summary,
        "apps": apps,
    }))
    .into_response()
}

async fn patch_app(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(patch): Json<AppPatch>,
) -> Result<Response, ApiError> {
    Ok(Json(engine.patch_app(&id, patch).await?).into_response())
}

#[derive(Deserialize, Default)]
struct RefreshQuery {
    refresh: Option<bool>,
}

async fn changelog(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Query(q): Query<RefreshQuery>,
) -> Result<Response, ApiError> {
    Ok(Json(engine.changelog(&id, q.refresh.unwrap_or(false)).await?).into_response())
}

async fn app_log(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(Json(engine.app_log(&id).await?).into_response())
}

#[derive(Deserialize, Default)]
struct RunQuery {
    wait: Option<bool>,
    auto_only: Option<bool>,
    force: Option<bool>,
}

async fn check_apps(
    State(engine): State<Arc<Engine>>,
    Query(q): Query<RunQuery>,
) -> Result<Response, ApiError> {
    if q.wait.unwrap_or(false) {
        let apps = engine.check_all().await?;
        Ok((StatusCode::OK, Json(json!({ "count": apps.len() }))).into_response())
    } else {
        engine.spawn_check()?;
        Ok((StatusCode::ACCEPTED, Json(json!({ "queued": true }))).into_response())
    }
}

async fn update_app(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Query(q): Query<RunQuery>,
) -> Result<Response, ApiError> {
    if q.wait.unwrap_or(false) {
        Ok((StatusCode::OK, Json(engine.update_one(&id).await?)).into_response())
    } else {
        engine.spawn_update_one(id)?;
        Ok((StatusCode::ACCEPTED, Json(json!({ "queued": true }))).into_response())
    }
}

async fn update_all(
    State(engine): State<Arc<Engine>>,
    Query(q): Query<RunQuery>,
) -> Result<Response, ApiError> {
    let auto_only = q.auto_only.unwrap_or(false);
    if q.wait.unwrap_or(false) {
        let ids = engine.update_all(auto_only).await?;
        Ok((StatusCode::OK, Json(json!({ "updated": ids }))).into_response())
    } else {
        engine.spawn_update_all(auto_only);
        Ok((StatusCode::ACCEPTED, Json(json!({ "queued": true }))).into_response())
    }
}

async fn self_status(State(engine): State<Arc<Engine>>) -> Response {
    Json(engine.self_status().await).into_response()
}

async fn check_self(State(engine): State<Arc<Engine>>) -> Result<Response, ApiError> {
    Ok(Json(engine.check_self().await?).into_response())
}

async fn update_self(
    State(engine): State<Arc<Engine>>,
    Query(q): Query<RunQuery>,
) -> Result<Response, ApiError> {
    let force = q.force.unwrap_or(false);
    if q.wait.unwrap_or(false) {
        Ok((
            StatusCode::OK,
            Json(engine.run_self_update(force, RestartMode::Delayed).await?),
        )
            .into_response())
    } else {
        engine.spawn_self_update(force).await?;
        Ok((StatusCode::ACCEPTED, Json(json!({ "queued": true }))).into_response())
    }
}

async fn self_changelog(
    State(engine): State<Arc<Engine>>,
    Query(q): Query<RefreshQuery>,
) -> Result<Response, ApiError> {
    Ok(Json(engine.self_changelog(q.refresh.unwrap_or(false)).await?).into_response())
}

async fn self_log(State(engine): State<Arc<Engine>>) -> Response {
    Json(engine.self_log().await).into_response()
}

async fn patch_settings(
    State(engine): State<Arc<Engine>>,
    Json(patch): Json<SettingsPatch>,
) -> Result<Response, ApiError> {
    Ok(Json(engine.patch_settings(patch).await?).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::community::CommunityScripts;
    use crate::config::Config;
    use crate::forge::{ForgeClient, ForgeEndpoints};
    use crate::providers::MockProvider;
    use crate::self_update::{asset_name, build_test_archive, SelfUpdateTarget};
    use axum::http::Method;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn spawn_upstream() -> String {
        let asset = asset_name().unwrap();
        let sha_asset = format!("{asset}.sha256");
        let (archive, sha) = build_test_archive("9.9.9", "[Unit]\nDescription=updated\n");
        let asset_route = format!("/gh-web/ExRyuske/logpose/releases/download/v9.9.9/{asset}");
        let sha_route = format!("/gh-web/ExRyuske/logpose/releases/download/v9.9.9/{sha_asset}");

        let app = Router::new()
            .route("/cs/ct/homarr.sh", get(|| async { r#"check_for_gh_release "homarr" "homarr-labs/homarr""# }))
            .route("/cs/ct/adguard.sh", get(|| async { r#"APP="adguard""# }))
            .route("/cs/ct/jellyfin.sh", get(|| async { r#"APP="jellyfin""# }))
            .route("/cs/ct/pihole.sh", get(|| async { r#"APP="pihole""# }))
            .route("/gh-web/homarr-labs/homarr/releases/latest", get(|| async {
                (StatusCode::FOUND, [(header::LOCATION, "https://github.com/homarr-labs/homarr/releases/tag/v2.5.0")], "")
            }))
            .route("/gh-api/repos/homarr-labs/homarr/releases", get(|| async {
                Json(json!([
                    { "tag_name": "v2.5.0", "name": "v2.5.0", "body": "## Notes\n- Faster", "html_url": "https://github.com/homarr-labs/homarr/releases/tag/v2.5.0" },
                    { "tag_name": "v2.0.0", "name": "v2.0.0", "body": "old", "html_url": "https://github.com/homarr-labs/homarr/releases/tag/v2.0.0" }
                ]))
            }))
            .route("/gh-web/ExRyuske/logpose/releases/latest", get(|| async {
                (StatusCode::FOUND, [(header::LOCATION, "https://github.com/ExRyuske/logpose/releases/tag/v9.9.9")], "")
            }))
            .route("/gh-api/repos/ExRyuske/logpose/releases", get(|| async {
                Json(json!([
                    { "tag_name": "v9.9.9", "name": "v9.9.9", "body": "## Self\n- Added self-update", "html_url": "https://github.com/ExRyuske/logpose/releases/tag/v9.9.9" },
                    { "tag_name": "v0.1.2", "name": "v0.1.2", "body": "old", "html_url": "https://github.com/ExRyuske/logpose/releases/tag/v0.1.2" }
                ]))
            }))
            .route(&asset_route, get(move || {
                let data = archive.clone();
                async move { data }
            }))
            .route(&sha_route, get(move || {
                let text = sha.clone();
                async move { text }
            }))
            .route("/homarr/api/trpc/customWidget.list", get(|headers: axum::http::HeaderMap| async move {
                if headers.get("ApiKey").and_then(|v| v.to_str().ok()) != Some("admin.token") {
                    return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "json": { "message": "UNAUTHORIZED" } } })));
                }
                (StatusCode::OK, Json(json!({
                    "result": { "data": { "json": [
                        { "id": "w-99", "name": "LogPose", "migrationRequired": false, "sources": [{ "name": "LogPose" }] }
                    ] } }
                })))
            }))
            .route("/homarr/api/trpc/customWidget.update", post(|headers: axum::http::HeaderMap, Json(body): Json<serde_json::Value>| async move {
                if headers.get("ApiKey").and_then(|v| v.to_str().ok()) != Some("admin.token") {
                    return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "json": { "message": "UNAUTHORIZED" } } })));
                }
                let id = body["json"]["id"].as_str().unwrap_or("unknown");
                (StatusCode::OK, Json(json!({
                    "result": { "data": { "json": { "id": id, "managementPath": format!("/manage/custom-widgets/edit/{id}") } } }
                })))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    async fn body_json(r: Response) -> serde_json::Value {
        serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    #[tokio::test]
    async fn api_end_to_end() {
        let up = spawn_upstream().await;
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let cfg = Config {
            auth_token: Some("secret".into()),
            state_file: dir.path().join("state.json"),
            community_scripts_url: format!("{up}/cs"),
            homarr_url: Some(format!("{up}/homarr")),
            homarr_api_key: Some("admin.token".into()),
            ..Default::default()
        };
        cfg.save_atomic(&cfg_path).unwrap();
        let forge = ForgeClient::with_endpoints(
            None,
            None,
            ForgeEndpoints {
                github_api: format!("{up}/gh-api"),
                github_web: format!("{up}/gh-web"),
                ..Default::default()
            },
        )
        .unwrap();
        let exe_path = dir.path().join("logpose");
        let svc_path = dir.path().join("logpose.service");
        std::fs::write(&exe_path, "#!/bin/sh\necho old\n").unwrap();
        std::fs::write(&svc_path, "[Unit]\nDescription=old\n").unwrap();
        let target = SelfUpdateTarget {
            exe_path: exe_path.clone(),
            service_name: "logpose.service".into(),
            service_path: Some(svc_path.clone()),
            allow_restart: false,
            current_version: "0.1.2".into(),
        };
        let engine = Engine::new_with_target(
            cfg_path.clone(),
            cfg.clone(),
            Arc::new(MockProvider::demo()),
            CommunityScripts::new(cfg.community_scripts_url, forge),
            target,
        )
        .unwrap();
        let app = router(engine);

        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/apps")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        let req = |m: Method, uri: &str, body: &str| {
            Request::builder()
                .method(m)
                .uri(uri)
                .header(header::AUTHORIZATION, "Bearer secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };

        let r = app
            .clone()
            .oneshot(req(Method::POST, "/api/v1/apps/check?wait=true", ""))
            .await
            .unwrap();
        assert_eq!(body_json(r).await["count"].as_u64(), Some(4));

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/status", ""))
            .await
            .unwrap();
        let st = body_json(r).await;
        assert_eq!(
            st["self_update"]["status"].as_str(),
            Some("update_available")
        );
        assert_eq!(st["settings"]["self_auto_update"].as_bool(), Some(false));

        let r = app
            .clone()
            .oneshot(req(Method::POST, "/api/v1/self/check", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body_json(r).await["latest_version"].as_str(), Some("9.9.9"));

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/self", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body_json(r).await["latest_version"].as_str(), Some("9.9.9"));

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/self/changelog", ""))
            .await
            .unwrap();
        let self_cl = body_json(r).await;
        assert_eq!(self_cl["entries"][0]["tag"].as_str(), Some("v9.9.9"));
        assert_eq!(
            self_cl["entries"][0]["lines"][1].as_str(),
            Some("Added self-update")
        );

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/apps/101/changelog", ""))
            .await
            .unwrap();
        let cl = body_json(r).await;
        assert_eq!(cl["entries"][0]["tag"].as_str(), Some("v2.5.0"));
        assert_eq!(cl["entries"][0]["lines"][0].as_str(), Some("Notes"));
        assert_eq!(cl["entries"][0]["lines"][1].as_str(), Some("Faster"));

        let r = app
            .clone()
            .oneshot(req(
                Method::PATCH,
                "/api/v1/apps/101",
                r#"{"auto_update":true}"#,
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            Config::load_or_default(&cfg_path).unwrap().apps["101"].auto_update,
            Some(true)
        );

        let r = app
            .clone()
            .oneshot(req(
                Method::PATCH,
                "/api/v1/settings",
                r#"{"check_interval_minutes":"120","auto_update":true,"self_auto_update":true,"homarr_auto_sync":false}"#,
            ))
            .await
            .unwrap();
        let settings_body = body_json(r).await;
        assert_eq!(settings_body["check_interval_minutes"].as_u64(), Some(120));
        assert_eq!(settings_body["self_auto_update"].as_bool(), Some(true));
        assert_eq!(settings_body["homarr_auto_sync"].as_bool(), Some(false));
        let reloaded = Config::load_or_default(&cfg_path).unwrap();
        assert!(reloaded.self_auto_update);
        assert!(!reloaded.homarr_auto_sync);

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/integrations/homarr/export", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let export_body = body_json(r).await;
        assert_eq!(
            export_body["version"].as_str(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(export_body["filename"].as_str(), Some("logpose.json"));
        let parsed_export: serde_json::Value =
            serde_json::from_str(export_body["json"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed_export["$schema"].as_str(),
            Some("homarr-custom-widget-v2")
        );

        let r = app
            .clone()
            .oneshot(req(Method::POST, "/api/v1/integrations/homarr/sync", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let sync_body = body_json(r).await;
        assert_eq!(sync_body["ok"].as_bool(), Some(true));
        assert_eq!(sync_body["widget_id"].as_str(), Some("w-99"));

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/status", ""))
            .await
            .unwrap();
        let st_after = body_json(r).await;
        assert_eq!(
            st_after["homarr_widget"]["synced_version"].as_str(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            st_after["homarr_widget"]["widget_id"].as_str(),
            Some("w-99")
        );

        let r = app
            .clone()
            .oneshot(req(Method::POST, "/api/v1/self/update?wait=true", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(std::fs::read_to_string(&exe_path)
            .unwrap()
            .contains("logpose 9.9.9"));
        assert_eq!(
            std::fs::read_to_string(&svc_path).unwrap(),
            "[Unit]\nDescription=updated\n"
        );

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/self/log", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let self_log_body = body_json(r).await;
        assert_eq!(self_log_body["updating"].as_bool(), Some(false));
        let log_txt = self_log_body["log"].as_str().unwrap();
        assert!(log_txt.contains("SHA-256 verified"));
        assert!(log_txt.contains("Installed binary"));

        let r = app
            .clone()
            .oneshot(req(Method::POST, "/api/v1/apps/101/update?wait=true", ""))
            .await
            .unwrap();
        assert!(body_json(r).await["last_log"]
            .as_str()
            .unwrap()
            .contains("Updated successfully!"));

        let r = app
            .clone()
            .oneshot(req(Method::GET, "/api/v1/apps/101/log", ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let log_body = body_json(r).await;
        assert_eq!(log_body["updating"].as_bool(), Some(false));
        assert!(log_body["log"]
            .as_str()
            .unwrap()
            .contains("Updated successfully!"));

        for path in [
            "/api/v1/integrations/homarr/widget.json",
            "/api/v1/integrations/homarr/widgets/updates.json",
        ] {
            let r = app
                .clone()
                .oneshot(req(Method::GET, path, ""))
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let w = body_json(r).await;
            assert_eq!(w["$schema"].as_str(), Some("homarr-custom-widget-v2"));
            assert_eq!(w["name"].as_str(), Some("LogPose"));
        }
    }
}
