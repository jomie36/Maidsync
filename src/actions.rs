use crate::config::{
    decode_friend_invite, decode_group_invite, encode_group_invite, new_id, resolve_safe_path,
    save_config, Config, Friend, Group, SharedFolder,
};
use crate::p2p::{
    connect_peer, download_file_conn, download_folder_conn, list_entries_conn, list_folders_conn,
    ping_conn, preview_file_conn, upload_file_conn,
};
use crate::protocol::{FileEntry, RemoteFolderInfo, MAX_PREVIEW_BYTES};
use crate::state::{now_unix, AppState, PeerStatus};
use anyhow::{bail, Context, Result};
use iroh::EndpointId;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct SettingsPatch {
    pub upload_limit_kbps: Option<u64>,
    pub default_download_dir: Option<String>,
    pub monitor_interval_secs: Option<u64>,
    pub default_explorer_view: Option<String>,
    pub theme: Option<String>,
    pub notify_transfers: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct FolderInput {
    pub label: String,
    pub path: String,
    pub shared_with: Vec<String>,
    pub shared_groups: Vec<String>,
    pub allow_upload: bool,
}

pub async fn update_device_name(state: &Arc<AppState>, raw_name: &str) -> Result<String> {
    let name = raw_name.trim().to_string();
    if name.is_empty() {
        bail!("Gerätename darf nicht leer sein.");
    }
    let mut cfg = state.config.write().await;
    cfg.device_name = name.clone();
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(name)
}

pub async fn update_settings(state: &Arc<AppState>, patch: SettingsPatch) -> Result<Config> {
    let mut cfg = state.config.write().await;
    if let Some(limit) = patch.upload_limit_kbps {
        cfg.upload_limit_kbps = limit;
    }
    if let Some(dir) = patch.default_download_dir {
        let trimmed = dir.trim().to_string();
        if !trimmed.is_empty() && !Path::new(&trimmed).is_dir() {
            bail!("Standard-Download-Ordner existiert nicht oder ist kein Ordner.");
        }
        cfg.default_download_dir = trimmed;
    }
    if let Some(secs) = patch.monitor_interval_secs {
        if !(5..=300).contains(&secs) {
            bail!("Prüfintervall muss zwischen 5 und 300 Sekunden liegen.");
        }
        cfg.monitor_interval_secs = secs;
    }
    if let Some(view) = patch.default_explorer_view {
        if view != "details" && view != "tiles" {
            bail!("Ungültige Explorer-Standardansicht.");
        }
        cfg.default_explorer_view = view;
    }
    if let Some(theme) = patch.theme {
        if !matches!(theme.as_str(), "obsidian" | "arctic" | "warm") {
            bail!("Unbekanntes Theme.");
        }
        cfg.theme = theme;
    }
    if let Some(notify) = patch.notify_transfers {
        cfg.notify_transfers = notify;
    }
    save_config(&state.config_path, &cfg)?;
    let updated = cfg.clone();
    drop(cfg);
    state.notify_change();
    Ok(updated)
}

pub async fn add_folder(state: &Arc<AppState>, input: FolderInput) -> Result<SharedFolder> {
    let label = input.label.trim().to_string();
    let path_str = input.path.trim().to_string();
    if label.is_empty() {
        bail!("Ordnername darf nicht leer sein.");
    }
    if !Path::new(&path_str).is_dir() {
        bail!("Ordnerpfad existiert nicht oder ist kein Ordner.");
    }
    let folder = SharedFolder {
        id: format!("fld-{}", new_id()),
        label,
        path: path_str,
        shared_with: input.shared_with,
        shared_groups: input.shared_groups,
        allow_upload: input.allow_upload,
    };
    let mut cfg = state.config.write().await;
    cfg.folders.push(folder.clone());
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(folder)
}

pub async fn update_folder(
    state: &Arc<AppState>,
    id: &str,
    input: FolderInput,
) -> Result<SharedFolder> {
    let label = input.label.trim().to_string();
    let path_str = input.path.trim().to_string();
    if label.is_empty() {
        bail!("Ordnername darf nicht leer sein.");
    }
    if !Path::new(&path_str).is_dir() {
        bail!("Ordnerpfad existiert nicht oder ist kein Ordner.");
    }
    let mut cfg = state.config.write().await;
    let folder = cfg
        .folders
        .iter_mut()
        .find(|f| f.id == id)
        .context("Ordner nicht gefunden.")?;
    folder.label = label;
    folder.path = path_str;
    folder.shared_with = input.shared_with;
    folder.shared_groups = input.shared_groups;
    folder.allow_upload = input.allow_upload;
    let updated = folder.clone();
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(updated)
}

pub async fn delete_folder(state: &Arc<AppState>, id: &str) -> Result<()> {
    let mut cfg = state.config.write().await;
    let before = cfg.folders.len();
    cfg.folders.retain(|f| f.id != id);
    if cfg.folders.len() == before {
        bail!("Ordner nicht gefunden.");
    }
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(())
}

pub async fn add_friend(
    state: &Arc<AppState>,
    id_or_invite: &str,
    fallback_name: &str,
) -> Result<Friend> {
    let (device_id, name) = decode_friend_invite(id_or_invite, fallback_name)?;
    if name.is_empty() {
        bail!("Name darf nicht leer sein (oder füge einen MS1:-Einladungscode ein).");
    }
    if device_id == state.device_id {
        bail!("Du kannst deine eigene Geräte-ID nicht als Freund hinzufügen.");
    }
    EndpointId::from_str(&device_id).map_err(|_| anyhow::anyhow!("Ungültige Geräte-ID."))?;

    let mut cfg = state.config.write().await;
    if cfg.friends.iter().any(|f| f.device_id == device_id) {
        bail!("Dieser Freund ist bereits hinzugefügt.");
    }
    let friend = Friend { device_id, name };
    cfg.friends.push(friend.clone());
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(friend)
}

pub async fn delete_friend(state: &Arc<AppState>, id: &str) -> Result<()> {
    let mut cfg = state.config.write().await;
    let before = cfg.friends.len();
    cfg.friends.retain(|f| f.device_id != id);
    if cfg.friends.len() == before {
        bail!("Freund nicht gefunden.");
    }
    for folder in &mut cfg.folders {
        folder.shared_with.retain(|fid| fid != id);
    }
    for group in &mut cfg.groups {
        group.members.retain(|mid| mid != id);
    }
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.remove_peer_status(id).await;
    Ok(())
}

pub async fn add_group(state: &Arc<AppState>, raw_name: &str, members: Vec<String>) -> Result<Group> {
    let name = raw_name.trim().to_string();
    if name.is_empty() {
        bail!("Gruppenname darf nicht leer sein.");
    }
    let mut clean_members: Vec<String> = Vec::new();
    for m in members {
        let id = m.trim().to_string();
        if !id.is_empty() && id != state.device_id && !clean_members.contains(&id) {
            clean_members.push(id);
        }
    }
    let group = Group {
        id: format!("grp-{}", new_id()),
        name,
        members: clean_members,
    };
    let mut cfg = state.config.write().await;
    cfg.groups.push(group.clone());
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(group)
}

pub async fn update_group(
    state: &Arc<AppState>,
    id: &str,
    raw_name: &str,
    members: Vec<String>,
) -> Result<Group> {
    let name = raw_name.trim().to_string();
    if name.is_empty() {
        bail!("Gruppenname darf nicht leer sein.");
    }
    let mut clean_members: Vec<String> = Vec::new();
    for m in members {
        let mid = m.trim().to_string();
        if !mid.is_empty() && mid != state.device_id && !clean_members.contains(&mid) {
            clean_members.push(mid);
        }
    }
    let mut cfg = state.config.write().await;
    let group = cfg
        .groups
        .iter_mut()
        .find(|g| g.id == id)
        .context("Gruppe nicht gefunden.")?;
    group.name = name;
    group.members = clean_members;
    let updated = group.clone();
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(updated)
}

pub async fn delete_group(state: &Arc<AppState>, id: &str) -> Result<()> {
    let mut cfg = state.config.write().await;
    let before = cfg.groups.len();
    cfg.groups.retain(|g| g.id != id);
    if cfg.groups.len() == before {
        bail!("Gruppe nicht gefunden.");
    }
    for folder in &mut cfg.folders {
        folder.shared_groups.retain(|gid| gid != id);
    }
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(())
}

pub async fn create_group_invite(state: &Arc<AppState>, id: &str) -> Result<String> {
    let cfg = state.config.read().await;
    let group = cfg
        .groups
        .iter()
        .find(|g| g.id == id)
        .context("Gruppe nicht gefunden.")?;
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
    encode_group_invite(&group.name, &members)
}

pub async fn join_group(state: &Arc<AppState>, code: &str) -> Result<Group> {
    let (name, invite_members) = decode_group_invite(code)?;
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
    save_config(&state.config_path, &cfg)?;
    drop(cfg);
    state.notify_change();
    Ok(group)
}

pub async fn check_friend_status(state: &Arc<AppState>, friend_id: &str) -> PeerStatus {
    let device_name = state.config.read().await.device_name.clone();
    match connect_peer(&state.endpoint, friend_id).await {
        Ok(conn) => match ping_conn(&conn, device_name).await {
            Ok(remote_name) => {
                state
                    .set_peer_status(friend_id, true, Some(remote_name.clone()), None)
                    .await;
                PeerStatus {
                    online: true,
                    device_name: Some(remote_name),
                    error: None,
                    last_checked_unix: now_unix(),
                }
            }
            Err(err) => {
                let msg = err.to_string();
                state
                    .set_peer_status(friend_id, false, None, Some(msg.clone()))
                    .await;
                PeerStatus {
                    online: false,
                    device_name: None,
                    error: Some(msg),
                    last_checked_unix: now_unix(),
                }
            }
        },
        Err(err) => {
            let msg = err.to_string();
            state
                .set_peer_status(friend_id, false, None, Some(msg.clone()))
                .await;
            PeerStatus {
                online: false,
                device_name: None,
                error: Some(msg),
                last_checked_unix: now_unix(),
            }
        }
    }
}

pub async fn fetch_friend_folders(
    state: &Arc<AppState>,
    friend_id: &str,
) -> Result<Vec<RemoteFolderInfo>> {
    let conn = connect_peer(&state.endpoint, friend_id).await?;
    list_folders_conn(&conn).await
}

pub async fn fetch_friend_entries(
    state: &Arc<AppState>,
    friend_id: &str,
    folder_id: &str,
    rel_path: &str,
) -> Result<Vec<FileEntry>> {
    let conn = connect_peer(&state.endpoint, friend_id).await?;
    list_entries_conn(&conn, folder_id, rel_path).await
}

pub async fn fetch_friend_preview(
    state: &Arc<AppState>,
    friend_id: &str,
    folder_id: &str,
    rel_path: &str,
) -> Result<(Vec<u8>, u64, bool)> {
    let conn = connect_peer(&state.endpoint, friend_id).await?;
    preview_file_conn(&conn, folder_id, rel_path, MAX_PREVIEW_BYTES).await
}

pub fn start_downloads(
    state: Arc<AppState>,
    friend_id: String,
    folder_id: String,
    items: Vec<(String, bool)>,
    dest_dir: String,
) -> Result<usize> {
    if items.is_empty() {
        bail!("Keine Dateien oder Ordner ausgewählt.");
    }
    let dest = PathBuf::from(dest_dir.trim());
    if !dest.is_dir() {
        bail!("Zielordner existiert nicht.");
    }
    let count = items.len();
    tokio::spawn(async move {
        let conn = match connect_peer(&state.endpoint, &friend_id).await {
            Ok(c) => c,
            Err(err) => {
                let (id, _) = state
                    .start_transfer("download", &friend_id, &folder_id, "Verbindung", 0, 0)
                    .await;
                state
                    .finish_transfer(&id, "failed", Some(err.to_string()), None)
                    .await;
                return;
            }
        };
        for (rel_path, is_dir) in items {
            let name = Path::new(&rel_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".into());
            let target = match resolve_safe_path(&dest, &name, false) {
                Ok(p) => p,
                Err(err) => {
                    let (id, _) = state
                        .start_transfer("download", &friend_id, &folder_id, &rel_path, 0, 0)
                        .await;
                    state
                        .finish_transfer(&id, "failed", Some(err.to_string()), None)
                        .await;
                    continue;
                }
            };
            let res = if is_dir {
                download_folder_conn(&state, &conn, &friend_id, &folder_id, &rel_path, &target)
                    .await
            } else {
                download_file_conn(&state, &conn, &friend_id, &folder_id, &rel_path, &target).await
            };
            if let Err(err) = res {
                eprintln!("[download] failed {rel_path}: {err:#}");
            }
        }
    });
    Ok(count)
}

pub fn start_upload(
    state: Arc<AppState>,
    friend_id: String,
    folder_id: String,
    local_file: PathBuf,
    remote_dir: String,
) -> Result<()> {
    if !local_file.is_file() {
        bail!("Ausgewählte Datei existiert nicht.");
    }
    tokio::spawn(async move {
        let conn = match connect_peer(&state.endpoint, &friend_id).await {
            Ok(c) => c,
            Err(err) => {
                let (id, _) = state
                    .start_transfer("upload", &friend_id, &folder_id, "Verbindung", 0, 0)
                    .await;
                state
                    .finish_transfer(&id, "failed", Some(err.to_string()), None)
                    .await;
                return;
            }
        };
        if let Err(err) =
            upload_file_conn(&state, &conn, &friend_id, &folder_id, &local_file, &remote_dir).await
        {
            eprintln!("[upload] failed: {err:#}");
        }
    });
    Ok(())
}
