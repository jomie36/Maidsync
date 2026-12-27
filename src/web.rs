use crate::config::{new_id, resolve_safe_path, save_config, Friend, SharedFolder};
use crate::p2p::{
    connect_peer, download_file_conn, download_folder_conn, list_entries_conn, list_folders_conn,
    ping_conn, upload_file_conn,
};
use crate::state::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{delete, get, post, put};
use axum::Router;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

const UI_HTML: &str = include_str!("ui.html");

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/state", get(get_state))
        .route("/api/device", put(update_device))
        .route("/api/folders", post(add_folder))
        .route("/api/folders/{id}", put(update_folder))
        .route("/api/folders/{id}", delete(delete_folder))
        .route("/api/friends", post(add_friend))
        .route("/api/friends/{id}", delete(delete_friend))
        .route("/api/friends/{id}/status", get(friend_status))
        .route("/api/friends/{id}/folders", get(friend_folders))
        .route("/api/friends/{id}/entries", get(friend_entries))
        .route("/api/download", post(start_download))
        .route("/api/upload", post(start_upload))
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

async fn get_state(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let transfers = state.list_transfers().await;
    Json(json!({
        "device_id": state.device_id,
        "device_name": cfg.device_name,
        "folders": cfg.folders,
        "friends": cfg.friends,
        "transfers": transfers,
    }))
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
    Ok(Json(json!({ "device_name": name })))
}

#[derive(Deserialize)]
struct FolderBody {
    label: String,
    path: String,
    #[serde(default)]
    shared_with: Vec<String>,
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
    if !p.is_dir() {
        return Err(bad_req("Ordnerpfad existiert nicht oder ist kein Ordner."));
    }
    let folder = SharedFolder {
        id: format!("fld-{}", new_id()),
        label,
        path: path_str,
        shared_with: body.shared_with,
        allow_upload: body.allow_upload,
    };
    let mut cfg = state.config.write().await;
    cfg.folders.push(folder.clone());
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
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
    if !Path::new(&path_str).is_dir() {
        return Err(bad_req("Ordnerpfad existiert nicht oder ist kein Ordner."));
    }
    let mut cfg = state.config.write().await;
    let folder = cfg
        .folders
        .iter_mut()
        .find(|f| f.id == id)
        .ok_or_else(|| ApiErr(StatusCode::NOT_FOUND, "Ordner nicht gefunden.".into()))?;
    folder.label = label;
    folder.path = path_str;
    folder.shared_with = body.shared_with;
    folder.allow_upload = body.allow_upload;
    let updated = folder.clone();
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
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
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct FriendBody {
    device_id: String,
    name: String,
}

async fn add_friend(
    State(state): State<Arc<AppState>>,
    Json(body): Json<FriendBody>,
) -> Result<Json<Friend>, ApiErr> {
    let device_id = body.device_id.trim().to_string();
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(bad_req("Name darf nicht leer sein."));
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
    save_config(&state.config_path, &cfg).map_err(internal_err)?;
    Ok(Json(json!({ "ok": true })))
}

async fn friend_status(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Json<serde_json::Value> {
    let device_name = state.config.read().await.device_name.clone();
    match connect_peer(&state.endpoint, &id).await {
        Ok(conn) => match ping_conn(&conn, device_name).await {
            Ok(remote_name) => Json(json!({ "online": true, "device_name": remote_name })),
            Err(err) => Json(json!({ "online": false, "error": err.to_string() })),
        },
        Err(err) => Json(json!({ "online": false, "error": err.to_string() })),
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
                    .start_transfer("download", &body.friend_id, &body.folder_id, "Verbindung", 0)
                    .await;
                state
                    .finish_transfer(&id, "failed", Some(err.to_string()))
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
                        )
                        .await;
                    state
                        .finish_transfer(&id, "failed", Some(err.to_string()))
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
                    .start_transfer("upload", &body.friend_id, &body.folder_id, "Verbindung", 0)
                    .await;
                state
                    .finish_transfer(&id, "failed", Some(err.to_string()))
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
