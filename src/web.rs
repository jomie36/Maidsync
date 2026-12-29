use crate::config::{
    decode_friend_invite, decode_group_invite, encode_friend_invite, encode_group_invite, new_id,
    resolve_safe_path, save_config, Friend, Group, SharedFolder,
};
use crate::p2p::{
    connect_peer, download_file_conn, download_folder_conn, list_entries_conn, list_folders_conn,
    ping_conn, preview_file_conn, upload_file_conn,
};
use crate::protocol::MAX_PREVIEW_BYTES;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{delete, get, post, put};
use axum::Router;
use futures_util::stream::Stream;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

const UI_HTML: &str = include_str!("ui.html");
const MAX_DRAG_UPLOAD_BYTES: usize = 512 * 1024 * 1024; // 512 MiB

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/state", get(get_state))
        .route("/api/events", get(events_sse))
        .route("/api/device", put(update_device))
        .route("/api/settings", put(update_settings))
        .route("/api/folders", post(add_folder))
        .route("/api/folders/{id}", put(update_folder))
        .route("/api/folders/{id}", delete(delete_folder))
        .route("/api/friends", post(add_friend))
        .route("/api/friends/{id}", delete(delete_friend))
        .route("/api/friends/{id}/status", get(friend_status))
        .route("/api/friends/{id}/folders", get(friend_folders))
        .route("/api/friends/{id}/entries", get(friend_entries))
        .route("/api/friends/{id}/preview", get(friend_preview))
        .route("/api/groups", post(add_group))
        .route("/api/groups/join", post(join_group))
        .route("/api/groups/{id}", put(update_group))
        .route("/api/groups/{id}", delete(delete_group))
        .route("/api/groups/{id}/invite", get(group_invite))
        .route("/api/download", post(start_download))
        .route("/api/upload", post(start_upload))
        .route(
            "/api/upload-raw",
            post(upload_raw).layer(DefaultBodyLimit::max(MAX_DRAG_UPLOAD_BYTES)),
        )
        .route("/api/transfers/{id}/cancel", post(cancel_transfer))
        .route("/api/pick-folder", post(pick_folder))
        .route("/api/pick-file", post(pick_file))
        .with_state(state)
}

struct ApiErr(StatusCode, String);

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn bad_req(msg: impl Into<String>) -> ApiErr {
    ApiErr(StatusCode::BAD_REQUEST, msg.into())
}

fn internal_err(err: impl std::fmt::Display) -> ApiErr {
    ApiErr(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
}

async fn index() -> Html<&'static str> {
    Html(UI_HTML)
}

async fn build_state_json(state: &AppState) -> serde_json::Value {
    let cfg = state.config.read().await.clone();
    let transfers = state.list_transfers().await;
    let peer_statuses = state.get_peer_statuses().await;
    let invite_code = encode_friend_invite(&state.device_id, &cfg.device_name);
    let data_dir = state
        .config_path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "data_dir": data_dir,
        "device_id": state.device_id,
        "device_name": cfg.device_name,
        "invite_code": invite_code,
        "upload_limit_kbps": cfg.upload_limit_kbps,
        "default_download_dir": cfg.default_download_dir,
        "monitor_interval_secs": cfg.monitor_interval_secs,
        "default_explorer_view": cfg.default_explorer_view,
        "theme": cfg.theme,
        "notify_transfers": cfg.notify_transfers,
        "folders": cfg.folders,
        "friends": cfg.friends,
        "groups": cfg.groups,
        "peer_statuses": peer_statuses,
        "transfers": transfers,
    })
}

async fn get_state(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(build_state_json(&state).await)
}

async fn events_sse(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.subscribe();
    let init_state = state.clone();
    let initial = tokio_stream::once(Ok(Event::default()
        .event("state")
        .data(build_state_json(&init_state).await.to_string())));

    let updates = BroadcastStream::new(rx).filter_map(move |item| match item {
        Ok(()) => Some(state.clone()),
        Err(_) => None,
    });
    let update_stream = futures_util::StreamExt::then(updates, |st| async move {
        let data = build_state_json(&st).await.to_string();
        Ok(Event::default().event("state").data(data))
    });

    Sse::new(initial.chain(update_stream)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(20))
            .text("ping"),
    )
}

#[derive(Deserialize)]
struct UpdateDeviceBody {
    device_name: String,
}

async fn update_device(
    State(state): State<Arc<AppState>>,
    Json(body): Json<UpdateDeviceBody>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let name = body.device_name.trim().to_string();
    if name.is_empty() {
        return Err(bad_req("Gerätename darf nicht leer sein."));
    }
    let mut cfg = state.config.write().await;
    cfg.device_name = name.clone();
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(json!({ "device_name": name })))
}

#[derive(Deserialize)]
struct UpdateSettingsBody {
    upload_limit_kbps: Option<u64>,
    default_download_dir: Option<String>,
    monitor_interval_secs: Option<u64>,
    default_explorer_view: Option<String>,
    theme: Option<String>,
    notify_transfers: Option<bool>,
}

async fn update_settings(
    State(state): State<Arc<AppState>>,
    Json(body): Json<UpdateSettingsBody>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mut cfg = state.config.write().await;
    if let Some(limit) = body.upload_limit_kbps {
        cfg.upload_limit_kbps = limit;
    }
    if let Some(dir) = body.default_download_dir {
        let trimmed = dir.trim().to_string();
        if !trimmed.is_empty() && !Path::new(&trimmed).is_dir() {
            return Err(bad_req(
                "Standard-Download-Ordner existiert nicht oder ist kein Ordner.",
            ));
        }
        cfg.default_download_dir = trimmed;
    }
    if let Some(secs) = body.monitor_interval_secs {
        if !(5..=300).contains(&secs) {
            return Err(bad_req("Prüfintervall muss zwischen 5 und 300 Sekunden liegen."));
        }
        cfg.monitor_interval_secs = secs;
    }
    if let Some(view) = body.default_explorer_view {
        if view != "details" && view != "tiles" {
            return Err(bad_req("Ungültige Explorer-Standardansicht."));
        }
        cfg.default_explorer_view = view;
    }
    if let Some(theme) = body.theme {
        if !matches!(theme.as_str(), "obsidian" | "arctic" | "warm") {
            return Err(bad_req("Unbekanntes Theme."));
        }
        cfg.theme = theme;
    }
    if let Some(notify) = body.notify_transfers {
        cfg.notify_transfers = notify;
    }
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    let resp = json!({
        "upload_limit_kbps": cfg.upload_limit_kbps,
        "default_download_dir": cfg.default_download_dir,
        "monitor_interval_secs": cfg.monitor_interval_secs,
        "default_explorer_view": cfg.default_explorer_view,
        "theme": cfg.theme,
        "notify_transfers": cfg.notify_transfers,
    });
    drop(cfg);
    state.notify_change();
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct FolderBody {
    label: String,
    path: String,
    #[serde(default)]
    shared_with: Vec<String>,
    #[serde(default)]
    shared_groups: Vec<String>,
    #[serde(default)]
    allow_upload: bool,
}

async fn add_folder(
    State(state): State<Arc<AppState>>,
    Json(body): Json<FolderBody>,
) -> Result<Json<SharedFolder>, ApiErr> {
    let label = body.label.trim().to_string();
    let path_str = body.path.trim().to_string();
    if label.is_empty() {
        return Err(bad_req("Ordnername darf nicht leer sein."));
    }
    let p = Path::new(&path_str);
    if !p.is_dir() && !p.is_file() {
        return Err(bad_req("Pfad existiert nicht (weder Ordner noch Datei)."));
    }
    let allow_upload = body.allow_upload && p.is_dir();
    let folder = SharedFolder {
        id: format!("fld-{}", new_id()),
        label,
        path: path_str,
        shared_with: body.shared_with,
        shared_groups: body.shared_groups,
        allow_upload,
    };
    let mut cfg = state.config.write().await;
    cfg.folders.push(folder.clone());
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(folder))
}

async fn update_folder(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<FolderBody>,
) -> Result<Json<SharedFolder>, ApiErr> {
    let label = body.label.trim().to_string();
    let path_str = body.path.trim().to_string();
    if label.is_empty() {
        return Err(bad_req("Ordnername darf nicht leer sein."));
    }
    let p = Path::new(&path_str);
    if !p.is_dir() && !p.is_file() {
        return Err(bad_req("Pfad existiert nicht (weder Ordner noch Datei)."));
    }
    let allow_upload = body.allow_upload && p.is_dir();
    let mut cfg = state.config.write().await;
    let folder = cfg
        .folders
        .iter_mut()
        .find(|f| f.id == id)
        .ok_or_else(|| ApiErr(StatusCode::NOT_FOUND, "Ordner nicht gefunden.".into()))?;
    folder.label = label;
    folder.path = path_str;
    folder.shared_with = body.shared_with;
    folder.shared_groups = body.shared_groups;
    folder.allow_upload = allow_upload;
    let updated = folder.clone();
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(updated))
}

async fn delete_folder(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mut cfg = state.config.write().await;
    let before = cfg.folders.len();
    cfg.folders.retain(|f| f.id != id);
    if cfg.folders.len() == before {
        return Err(ApiErr(
            StatusCode::NOT_FOUND,
            "Ordner nicht gefunden.".into(),
        ));
    }
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct FriendBody {
    device_id: String,
    #[serde(default)]
    name: String,
}

async fn add_friend(
    State(state): State<Arc<AppState>>,
    Json(body): Json<FriendBody>,
) -> Result<Json<Friend>, ApiErr> {
    let (device_id, name) =
        decode_friend_invite(&body.device_id, &body.name).map_err(|e| bad_req(e.to_string()))?;
    if name.is_empty() {
        return Err(bad_req(
            "Name darf nicht leer sein (oder füge einen MS1:-Einladungscode ein).",
        ));
    }
    if device_id == state.device_id {
        return Err(bad_req(
            "Du kannst deine eigene Geräte-ID nicht als Freund hinzufügen.",
        ));
    }
    EndpointId::from_str(&device_id).map_err(|_| bad_req("Ungültige Geräte-ID."))?;

    let mut cfg = state.config.write().await;
    if cfg.friends.iter().any(|f| f.device_id == device_id) {
        return Err(bad_req("Dieser Freund ist bereits hinzugefügt."));
    }
    let friend = Friend { device_id, name };
    cfg.friends.push(friend.clone());
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(friend))
}

async fn delete_friend(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mut cfg = state.config.write().await;
    let before = cfg.friends.len();
    cfg.friends.retain(|f| f.device_id != id);
    if cfg.friends.len() == before {
        return Err(ApiErr(
            StatusCode::NOT_FOUND,
            "Freund nicht gefunden.".into(),
        ));
    }
    for folder in &mut cfg.folders {
        folder.shared_with.retain(|fid| fid != &id);
    }
    for group in &mut cfg.groups {
        group.members.retain(|mid| mid != &id);
    }
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.remove_peer_status(&id).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct GroupBody {
    name: String,
    #[serde(default)]
    members: Vec<String>,
}

async fn add_group(
    State(state): State<Arc<AppState>>,
    Json(body): Json<GroupBody>,
) -> Result<Json<Group>, ApiErr> {
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(bad_req("Gruppenname darf nicht leer sein."));
    }
    let mut members: Vec<String> = Vec::new();
    for m in body.members {
        let id = m.trim().to_string();
        if !id.is_empty() && id != state.device_id && !members.contains(&id) {
            members.push(id);
        }
    }
    let group = Group {
        id: format!("grp-{}", new_id()),
        name,
        members,
    };
    let mut cfg = state.config.write().await;
    cfg.groups.push(group.clone());
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(group))
}

async fn update_group(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<GroupBody>,
) -> Result<Json<Group>, ApiErr> {
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(bad_req("Gruppenname darf nicht leer sein."));
    }
    let mut members: Vec<String> = Vec::new();
    for m in body.members {
        let mid = m.trim().to_string();
        if !mid.is_empty() && mid != state.device_id && !members.contains(&mid) {
            members.push(mid);
        }
    }
    let mut cfg = state.config.write().await;
    let group = cfg
        .groups
        .iter_mut()
        .find(|g| g.id == id)
        .ok_or_else(|| ApiErr(StatusCode::NOT_FOUND, "Gruppe nicht gefunden.".into()))?;
    group.name = name;
    group.members = members;
    let updated = group.clone();
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(updated))
}

async fn delete_group(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mut cfg = state.config.write().await;
    let before = cfg.groups.len();
    cfg.groups.retain(|g| g.id != id);
    if cfg.groups.len() == before {
        return Err(ApiErr(
            StatusCode::NOT_FOUND,
            "Gruppe nicht gefunden.".into(),
        ));
    }
    for folder in &mut cfg.folders {
        folder.shared_groups.retain(|gid| gid != &id);
    }
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(json!({ "ok": true })))
}

async fn group_invite(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let cfg = state.config.read().await;
    let group = cfg
        .groups
        .iter()
        .find(|g| g.id == id)
        .ok_or_else(|| ApiErr(StatusCode::NOT_FOUND, "Gruppe nicht gefunden.".into()))?;
    let mut members = vec![Friend {
        device_id: state.device_id.clone(),
        name: cfg.device_name.clone(),
    }];
    for mid in &group.members {
        if let Some(f) = cfg.friends.iter().find(|f| f.device_id == *mid) {
            members.push(f.clone());
        } else {
            members.push(Friend {
                device_id: mid.clone(),
                name: mid.chars().take(10).collect(),
            });
        }
    }
    let code = encode_group_invite(&group.name, &members).map_err(internal_err)?;
    Ok(Json(json!({ "code": code, "group_name": group.name })))
}

#[derive(Deserialize)]
struct JoinGroupBody {
    code: String,
}

async fn join_group(
    State(state): State<Arc<AppState>>,
    Json(body): Json<JoinGroupBody>,
) -> Result<Json<Group>, ApiErr> {
    let (name, invite_members) =
        decode_group_invite(&body.code).map_err(|e| bad_req(e.to_string()))?;
    let mut cfg = state.config.write().await;
    let mut member_ids = Vec::new();
    for m in invite_members {
        if m.device_id == state.device_id {
            continue;
        }
        if EndpointId::from_str(&m.device_id).is_err() {
            continue;
        }
        if !cfg.friends.iter().any(|f| f.device_id == m.device_id) {
            cfg.friends.push(m.clone());
        }
        if !member_ids.contains(&m.device_id) {
            member_ids.push(m.device_id);
        }
    }
    let group = if let Some(existing) = cfg.groups.iter_mut().find(|g| g.name == name) {
        for id in member_ids {
            if !existing.members.contains(&id) {
                existing.members.push(id);
            }
        }
        existing.clone()
    } else {
        let g = Group {
            id: format!("grp-{}", new_id()),
            name,
            members: member_ids,
        };
        cfg.groups.push(g.clone());
        g
    };
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    drop(cfg);
    state.notify_change();
    Ok(Json(group))
}

async fn friend_status(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Json<serde_json::Value> {
    let device_name = state.config.read().await.device_name.clone();
    match connect_peer(&state.endpoint, &id).await {
        Ok(conn) => match ping_conn(&conn, device_name).await {
            Ok(remote_name) => {
                state
                    .set_peer_status(&id, true, Some(remote_name.clone()), None)
                    .await;
                Json(json!({ "online": true, "device_name": remote_name }))
            }
            Err(err) => {
                let msg = err.to_string();
                state
                    .set_peer_status(&id, false, None, Some(msg.clone()))
                    .await;
                Json(json!({ "online": false, "error": msg }))
            }
        },
        Err(err) => {
            let msg = err.to_string();
            state
                .set_peer_status(&id, false, None, Some(msg.clone()))
                .await;
            Json(json!({ "online": false, "error": msg }))
        }
    }
}

async fn friend_folders(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let conn = connect_peer(&state.endpoint, &id)
        .await
        .map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let folders = list_folders_conn(&conn)
        .await
        .map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({ "folders": folders })))
}

#[derive(Deserialize)]
struct EntriesQuery {
    folder_id: String,
    #[serde(default)]
    rel_path: String,
}

async fn friend_entries(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<EntriesQuery>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let conn = connect_peer(&state.endpoint, &id)
        .await
        .map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let entries = list_entries_conn(&conn, &q.folder_id, &q.rel_path)
        .await
        .map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({ "entries": entries })))
}

fn content_type_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "txt" | "md" | "log" | "csv" | "json" | "toml" | "yaml" | "yml" | "rs" | "js" | "css"
        | "html" | "ini" | "cfg" => "text/plain; charset=utf-8",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

async fn friend_preview(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<EntriesQuery>,
) -> Result<Response, ApiErr> {
    let conn = connect_peer(&state.endpoint, &id)
        .await
        .map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let (bytes, total_size, truncated) =
        preview_file_conn(&conn, &q.folder_id, &q.rel_path, MAX_PREVIEW_BYTES)
            .await
            .map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let ctype = content_type_for_path(&q.rel_path);
    let mut resp = Response::new(axum::body::Body::from(bytes));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(v) = HeaderValue::from_str(&total_size.to_string()) {
        headers.insert("x-total-size", v);
    }
    headers.insert(
        "x-truncated",
        HeaderValue::from_static(if truncated { "true" } else { "false" }),
    );
    Ok(resp)
}

#[derive(Deserialize)]
struct DownloadItem {
    rel_path: String,
    is_dir: bool,
}

#[derive(Deserialize)]
struct DownloadBody {
    friend_id: String,
    folder_id: String,
    items: Vec<DownloadItem>,
    dest_dir: String,
}

async fn start_download(
    State(state): State<Arc<AppState>>,
    Json(body): Json<DownloadBody>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    if body.items.is_empty() {
        return Err(bad_req("Keine Dateien oder Ordner ausgewählt."));
    }
    let dest = PathBuf::from(body.dest_dir.trim());
    if !dest.is_dir() {
        return Err(bad_req("Zielordner existiert nicht."));
    }
    let count = body.items.len();
    tokio::spawn(async move {
        let conn = match connect_peer(&state.endpoint, &body.friend_id).await {
            Ok(c) => c,
            Err(err) => {
                let (id, _) = state
                    .start_transfer(
                        "download",
                        &body.friend_id,
                        &body.folder_id,
                        "Verbindung",
                        0,
                        0,
                    )
                    .await;
                state
                    .finish_transfer(&id, "failed", Some(err.to_string()), None)
                    .await;
                return;
            }
        };
        for item in body.items {
            let name = Path::new(&item.rel_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".into());
            let target = match resolve_safe_path(&dest, &name, false) {
                Ok(p) => p,
                Err(err) => {
                    let (id, _) = state
                        .start_transfer(
                            "download",
                            &body.friend_id,
                            &body.folder_id,
                            &item.rel_path,
                            0,
                            0,
                        )
                        .await;
                    state
                        .finish_transfer(&id, "failed", Some(err.to_string()), None)
                        .await;
                    continue;
                }
            };
            let res = if item.is_dir {
                download_folder_conn(
                    &state,
                    &conn,
                    &body.friend_id,
                    &body.folder_id,
                    &item.rel_path,
                    &target,
                )
                .await
            } else {
                download_file_conn(
                    &state,
                    &conn,
                    &body.friend_id,
                    &body.folder_id,
                    &item.rel_path,
                    &target,
                )
                .await
            };
            if let Err(err) = res {
                eprintln!("[download] failed {}: {err:#}", item.rel_path);
            }
        }
    });
    Ok(Json(json!({ "started": count })))
}

#[derive(Deserialize)]
struct UploadBody {
    friend_id: String,
    folder_id: String,
    local_file: String,
    #[serde(default)]
    remote_dir: String,
}

async fn start_upload(
    State(state): State<Arc<AppState>>,
    Json(body): Json<UploadBody>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let local_file = PathBuf::from(body.local_file.trim());
    if !local_file.is_file() {
        return Err(bad_req("Ausgewählte Datei existiert nicht."));
    }
    tokio::spawn(async move {
        let conn = match connect_peer(&state.endpoint, &body.friend_id).await {
            Ok(c) => c,
            Err(err) => {
                let (id, _) = state
                    .start_transfer("upload", &body.friend_id, &body.folder_id, "Verbindung", 0, 0)
                    .await;
                state
                    .finish_transfer(&id, "failed", Some(err.to_string()), None)
                    .await;
                return;
            }
        };
        if let Err(err) = upload_file_conn(
            &state,
            &conn,
            &body.friend_id,
            &body.folder_id,
            &local_file,
            &body.remote_dir,
        )
        .await
        {
            eprintln!("[upload] failed: {err:#}");
        }
    });
    Ok(Json(json!({ "started": 1 })))
}

#[derive(Deserialize)]
struct UploadRawQuery {
    friend_id: String,
    folder_id: String,
    #[serde(default)]
    remote_dir: String,
    file_name: String,
}

async fn upload_raw(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UploadRawQuery>,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clean_name = Path::new(q.file_name.trim())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && n != "." && n != "..")
        .ok_or_else(|| bad_req("Ungültiger Dateiname."))?;

    let tmp_dir = std::env::temp_dir().join(format!("maidsync_drop_{}", new_id()));
    tokio::fs::create_dir_all(&tmp_dir)
        .await
        .map_err(internal_err)?;
    let tmp_file = tmp_dir.join(&clean_name);
    tokio::fs::write(&tmp_file, &body)
        .await
        .map_err(internal_err)?;

    let conn = connect_peer(&state.endpoint, &q.friend_id)
        .await
        .map_err(|e| {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            ApiErr(StatusCode::BAD_GATEWAY, e.to_string())
        })?;
    let res = upload_file_conn(
        &state,
        &conn,
        &q.friend_id,
        &q.folder_id,
        &tmp_file,
        &q.remote_dir,
    )
    .await;
    let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
    res.map_err(|e| ApiErr(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "file_name": clean_name })))
}

async fn cancel_transfer(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Json<serde_json::Value> {
    let ok = state.cancel_transfer(&id).await;
    Json(json!({ "cancelled": ok }))
}

#[derive(Serialize)]
struct PickerResult {
    path: Option<String>,
}

async fn pick_folder() -> Result<Json<PickerResult>, ApiErr> {
    let path = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .pick_folder()
            .map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .map_err(internal_err)?;
    Ok(Json(PickerResult { path }))
}

async fn pick_file() -> Result<Json<PickerResult>, ApiErr> {
    let path = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .pick_file()
            .map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .map_err(internal_err)?;
    Ok(Json(PickerResult { path }))
}
