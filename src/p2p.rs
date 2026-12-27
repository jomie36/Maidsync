use crate::config::{resolve_safe_path, SharedFolder};
use crate::protocol::{
    read_frame, write_frame, FileEntry, RemoteFolderInfo, Request, Response, ALPN,
};
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

const CHUNK_SIZE: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

// shortcut: streaming transfer without resume, add chunked offset/hash resume if large interrupted transfers become common.

pub async fn accept_loop(state: Arc<AppState>) {
    while let Some(incoming) = state.endpoint.accept().await {
        let state = state.clone();
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(c) => c,
                Err(_) => return,
            };
            let remote_id = conn.remote_id().to_string();
            let is_friend = {
                let cfg = state.config.read().await;
                cfg.friends.iter().any(|f| f.device_id == remote_id)
            };
            if !is_friend {
                conn.close(403u32.into(), b"unauthorized peer");
                return;
            }
            handle_connection(state, conn, remote_id).await;
        });
    }
}

async fn handle_connection(state: Arc<AppState>, conn: Connection, remote_id: String) {
    loop {
        let (send, recv) = match conn.accept_bi().await {
            Ok(pair) => pair,
            Err(_) => break,
        };
        let state = state.clone();
        let remote_id = remote_id.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_stream(state, remote_id, send, recv).await {
                eprintln!("[p2p] stream error: {err:#}");
            }
        });
    }
}

async fn handle_stream(
    state: Arc<AppState>,
    remote_id: String,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    let req: Request = read_frame(&mut recv).await?;
    let resp = match req {
        Request::Ping { .. } => {
            let device_name = state.config.read().await.device_name.clone();
            Response::Pong { device_name }
        }
        Request::ListFolders => {
            let cfg = state.config.read().await;
            let folders = cfg
                .folders
                .iter()
                .filter(|f| f.shared_with.iter().any(|id| id == &remote_id))
                .map(|f| RemoteFolderInfo {
                    id: f.id.clone(),
                    label: f.label.clone(),
                    allow_upload: f.allow_upload,
                })
                .collect();
            Response::Folders { folders }
        }
        Request::ListEntries {
            folder_id,
            rel_path,
        } => match get_shared_folder(&state, &remote_id, &folder_id).await {
            Err(msg) => Response::Error { message: msg },
            Ok(folder) => match list_dir_entries(Path::new(&folder.path), &rel_path).await {
                Ok(entries) => Response::Entries { entries },
                Err(err) => Response::Error {
                    message: err.to_string(),
                },
            },
        },
        Request::Download {
            folder_id,
            rel_path,
        } => {
            return handle_serve_download(&state, &remote_id, &folder_id, &rel_path, &mut send)
                .await;
        }
        Request::Upload {
            folder_id,
            rel_path,
            size,
        } => {
            return handle_receive_upload(
                &state, &remote_id, &folder_id, &rel_path, size, &mut send, &mut recv,
            )
            .await;
        }
    };

    write_frame(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn get_shared_folder(
    state: &AppState,
    remote_id: &str,
    folder_id: &str,
) -> std::result::Result<SharedFolder, String> {
    let cfg = state.config.read().await;
    cfg.folders
        .iter()
        .find(|f| f.id == folder_id && f.shared_with.iter().any(|id| id == remote_id))
        .cloned()
        .ok_or_else(|| "folder not shared with you".to_string())
}

async fn list_dir_entries(root: &Path, rel_path: &str) -> Result<Vec<FileEntry>> {
    let target = resolve_safe_path(root, rel_path, true)?;
    let meta = tokio::fs::metadata(&target).await?;
    if !meta.is_dir() {
        bail!("path is not a directory");
    }
    let norm_prefix = rel_path.replace('\\', "/").trim_matches('/').to_string();
    let mut rd = tokio::fs::read_dir(&target).await?;
    let mut entries = Vec::new();
    while let Some(item) = rd.next_entry().await? {
        let name = item.file_name().to_string_lossy().into_owned();
        let meta = match item.metadata().await {
            Ok(m) => m,
            Err(_) => continue,
        };
        let child_rel = if norm_prefix.is_empty() {
            name.clone()
        } else {
            format!("{norm_prefix}/{name}")
        };
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        entries.push(FileEntry {
            name,
            rel_path: child_rel,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_unix,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

async fn handle_serve_download(
    state: &Arc<AppState>,
    remote_id: &str,
    folder_id: &str,
    rel_path: &str,
    send: &mut SendStream,
) -> Result<()> {
    let folder = match get_shared_folder(state, remote_id, folder_id).await {
        Ok(f) => f,
        Err(msg) => {
            write_frame(send, &Response::Error { message: msg }).await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let path = match resolve_safe_path(Path::new(&folder.path), rel_path, true) {
        Ok(p) => p,
        Err(err) => {
            write_frame(
                send,
                &Response::Error {
                    message: err.to_string(),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) if m.is_file() => m,
        _ => {
            write_frame(
                send,
                &Response::Error {
                    message: "file not found".into(),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let size = meta.len();
    let mut file = tokio::fs::File::open(&path).await?;
    write_frame(send, &Response::FileStream { size }).await?;

    let display_name = rel_path.replace('\\', "/");
    let (tx_id, mut cancel_rx) = state
        .start_transfer("upload", remote_id, folder_id, &display_name, size)
        .await;

    let res = stream_file_to_writer(state, &tx_id, &mut file, send, size, &mut cancel_rx).await;
    match res {
        Ok(()) => {
            let _ = send.finish();
            state.finish_transfer(&tx_id, "done", None).await;
        }
        Err(TransferErr::Cancelled) => {
            state.finish_transfer(&tx_id, "cancelled", None).await;
        }
        Err(TransferErr::Io(err)) => {
            state
                .finish_transfer(&tx_id, "failed", Some(err.to_string()))
                .await;
            return Err(err);
        }
    }
    Ok(())
}

async fn handle_receive_upload(
    state: &Arc<AppState>,
    remote_id: &str,
    folder_id: &str,
    rel_path: &str,
    size: u64,
    send: &mut SendStream,
    recv: &mut RecvStream,
) -> Result<()> {
    let folder = match get_shared_folder(state, remote_id, folder_id).await {
        Ok(f) => f,
        Err(msg) => {
            write_frame(send, &Response::Error { message: msg }).await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    if !folder.allow_upload {
        write_frame(
            send,
            &Response::Error {
                message: "uploads are disabled for this folder".into(),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let trimmed = rel_path.replace('\\', "/");
    if trimmed.trim_matches('/').is_empty() {
        write_frame(
            send,
            &Response::Error {
                message: "target file path is empty".into(),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let target = match resolve_safe_path(Path::new(&folder.path), &trimmed, false) {
        Ok(p) => p,
        Err(err) => {
            write_frame(
                send,
                &Response::Error {
                    message: err.to_string(),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    if target.exists() {
        write_frame(
            send,
            &Response::Error {
                message: "target file already exists (overwrite disabled)".into(),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let part_path = make_part_path(&target);
    let mut file = tokio::fs::File::create(&part_path).await?;
    write_frame(send, &Response::Ready).await?;

    let (tx_id, mut cancel_rx) = state
        .start_transfer("download", remote_id, folder_id, &trimmed, size)
        .await;

    let res = stream_reader_to_file(state, &tx_id, recv, &mut file, size, &mut cancel_rx).await;
    drop(file);
    match res {
        Ok(()) => {
            if let Err(err) = tokio::fs::rename(&part_path, &target).await {
                let _ = tokio::fs::remove_file(&part_path).await;
                state
                    .finish_transfer(&tx_id, "failed", Some(err.to_string()))
                    .await;
                let _ = write_frame(
                    send,
                    &Response::Error {
                        message: err.to_string(),
                    },
                )
                .await;
                let _ = send.finish();
                return Err(err.into());
            }
            state.finish_transfer(&tx_id, "done", None).await;
            write_frame(send, &Response::Ok).await?;
            let _ = send.finish();
            Ok(())
        }
        Err(TransferErr::Cancelled) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            state.finish_transfer(&tx_id, "cancelled", None).await;
            let _ = write_frame(
                send,
                &Response::Error {
                    message: "upload cancelled by receiver".into(),
                },
            )
            .await;
            let _ = send.finish();
            Ok(())
        }
        Err(TransferErr::Io(err)) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            state
                .finish_transfer(&tx_id, "failed", Some(err.to_string()))
                .await;
            let _ = write_frame(
                send,
                &Response::Error {
                    message: err.to_string(),
                },
            )
            .await;
            let _ = send.finish();
            Err(err)
        }
    }
}

enum TransferErr {
    Cancelled,
    Io(anyhow::Error),
}

async fn stream_file_to_writer(
    state: &AppState,
    tx_id: &str,
    file: &mut tokio::fs::File,
    writer: &mut SendStream,
    total: u64,
    cancel_rx: &mut watch::Receiver<bool>,
) -> std::result::Result<(), TransferErr> {
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut sent: u64 = 0;
    let started = Instant::now();
    let mut last_update = Instant::now();

    while sent < total {
        if *cancel_rx.borrow() {
            return Err(TransferErr::Cancelled);
        }
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| TransferErr::Io(e.into()))?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .await
            .map_err(|e| TransferErr::Io(e.into()))?;
        sent += n as u64;
        if last_update.elapsed() >= Duration::from_millis(200) {
            let secs = started.elapsed().as_secs_f64().max(0.001);
            state
                .update_progress(tx_id, sent, (sent as f64 / secs) as u64)
                .await;
            last_update = Instant::now();
        }
    }
    if sent != total {
        return Err(TransferErr::Io(anyhow::anyhow!(
            "unexpected EOF while reading file ({sent}/{total})"
        )));
    }
    writer.flush().await.map_err(|e| TransferErr::Io(e.into()))?;
    Ok(())
}

async fn stream_reader_to_file(
    state: &AppState,
    tx_id: &str,
    reader: &mut RecvStream,
    file: &mut tokio::fs::File,
    total: u64,
    cancel_rx: &mut watch::Receiver<bool>,
) -> std::result::Result<(), TransferErr> {
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut received: u64 = 0;
    let started = Instant::now();
    let mut last_update = Instant::now();

    while received < total {
        if *cancel_rx.borrow() {
            return Err(TransferErr::Cancelled);
        }
        let to_read = (total - received).min(CHUNK_SIZE as u64) as usize;
        let n = reader
            .read(&mut buf[..to_read])
            .await
            .map_err(|e| TransferErr::Io(e.into()))?
            .ok_or_else(|| {
                TransferErr::Io(anyhow::anyhow!(
                    "connection closed early ({received}/{total})"
                ))
            })?;
        file.write_all(&buf[..n])
            .await
            .map_err(|e| TransferErr::Io(e.into()))?;
        received += n as u64;
        if last_update.elapsed() >= Duration::from_millis(200) {
            let secs = started.elapsed().as_secs_f64().max(0.001);
            state
                .update_progress(tx_id, received, (received as f64 / secs) as u64)
                .await;
            last_update = Instant::now();
        }
    }
    file.flush().await.map_err(|e| TransferErr::Io(e.into()))?;
    Ok(())
}

fn make_part_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".maidsync.part");
    PathBuf::from(os)
}

// --- Client API ---

pub async fn connect_peer(endpoint: &Endpoint, peer_id: &str) -> Result<Connection> {
    let id = EndpointId::from_str(peer_id).context("invalid friend device ID")?;
    connect_addr(endpoint, EndpointAddr::new(id)).await
}

pub async fn connect_addr(endpoint: &Endpoint, addr: EndpointAddr) -> Result<Connection> {
    let conn = tokio::time::timeout(CONNECT_TIMEOUT, endpoint.connect(addr, ALPN))
        .await
        .context("connection timed out")??;
    Ok(conn)
}

pub async fn ping_conn(conn: &Connection, device_name: String) -> Result<String> {
    let (mut send, mut recv) = conn.open_bi().await?;
    write_frame(&mut send, &Request::Ping { device_name }).await?;
    let _ = send.finish();
    match read_frame::<_, Response>(&mut recv).await? {
        Response::Pong { device_name } => Ok(device_name),
        Response::Error { message } => bail!("{message}"),
        other => bail!("unexpected ping response: {other:?}"),
    }
}

pub async fn list_folders_conn(conn: &Connection) -> Result<Vec<RemoteFolderInfo>> {
    let (mut send, mut recv) = conn.open_bi().await?;
    write_frame(&mut send, &Request::ListFolders).await?;
    let _ = send.finish();
    match read_frame::<_, Response>(&mut recv).await? {
        Response::Folders { folders } => Ok(folders),
        Response::Error { message } => bail!("{message}"),
        other => bail!("unexpected folders response: {other:?}"),
    }
}

pub async fn list_entries_conn(
    conn: &Connection,
    folder_id: &str,
    rel_path: &str,
) -> Result<Vec<FileEntry>> {
    let (mut send, mut recv) = conn.open_bi().await?;
    write_frame(
        &mut send,
        &Request::ListEntries {
            folder_id: folder_id.to_string(),
            rel_path: rel_path.to_string(),
        },
    )
    .await?;
    let _ = send.finish();
    match read_frame::<_, Response>(&mut recv).await? {
        Response::Entries { entries } => Ok(entries),
        Response::Error { message } => bail!("{message}"),
        other => bail!("unexpected entries response: {other:?}"),
    }
}

pub async fn download_file_conn(
    state: &AppState,
    conn: &Connection,
    peer_id: &str,
    folder_id: &str,
    rel_path: &str,
    dest_file: &Path,
) -> Result<()> {
    if dest_file.exists() {
        bail!(
            "destination file already exists: {}",
            dest_file.display()
        );
    }
    if let Some(parent) = dest_file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let (mut send, mut recv) = conn.open_bi().await?;
    write_frame(
        &mut send,
        &Request::Download {
            folder_id: folder_id.to_string(),
            rel_path: rel_path.to_string(),
        },
    )
    .await?;
    let _ = send.finish();

    let size = match read_frame::<_, Response>(&mut recv).await? {
        Response::FileStream { size } => size,
        Response::Error { message } => bail!("{message}"),
        other => bail!("unexpected download response: {other:?}"),
    };

    let part_path = make_part_path(dest_file);
    let mut file = tokio::fs::File::create(&part_path).await?;
    let (tx_id, mut cancel_rx) = state
        .start_transfer("download", peer_id, folder_id, rel_path, size)
        .await;

    let res = stream_reader_to_file(state, &tx_id, &mut recv, &mut file, size, &mut cancel_rx).await;
    drop(file);
    match res {
        Ok(()) => {
            if let Err(err) = tokio::fs::rename(&part_path, dest_file).await {
                let _ = tokio::fs::remove_file(&part_path).await;
                state
                    .finish_transfer(&tx_id, "failed", Some(err.to_string()))
                    .await;
                return Err(err.into());
            }
            state.finish_transfer(&tx_id, "done", None).await;
            Ok(())
        }
        Err(TransferErr::Cancelled) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            state.finish_transfer(&tx_id, "cancelled", None).await;
            bail!("download cancelled")
        }
        Err(TransferErr::Io(err)) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            state
                .finish_transfer(&tx_id, "failed", Some(err.to_string()))
                .await;
            Err(err)
        }
    }
}

pub async fn download_folder_conn(
    state: &AppState,
    conn: &Connection,
    peer_id: &str,
    folder_id: &str,
    rel_dir: &str,
    dest_root: &Path,
) -> Result<()> {
    tokio::fs::create_dir_all(dest_root).await?;
    let mut stack = vec![rel_dir.replace('\\', "/").trim_matches('/').to_string()];
    let base_prefix = stack[0].clone();

    while let Some(current) = stack.pop() {
        let entries = list_entries_conn(conn, folder_id, &current).await?;
        for entry in entries {
            if entry.is_dir {
                stack.push(entry.rel_path);
            } else {
                let sub = if base_prefix.is_empty() {
                    entry.rel_path.clone()
                } else {
                    entry
                        .rel_path
                        .strip_prefix(&format!("{base_prefix}/"))
                        .unwrap_or(&entry.rel_path)
                        .to_string()
                };
                let target = resolve_safe_path(dest_root, &sub, false)?;
                download_file_conn(state, conn, peer_id, folder_id, &entry.rel_path, &target)
                    .await?;
            }
        }
    }
    Ok(())
}

pub async fn upload_file_conn(
    state: &AppState,
    conn: &Connection,
    peer_id: &str,
    folder_id: &str,
    local_file: &Path,
    remote_dir: &str,
) -> Result<()> {
    let meta = tokio::fs::metadata(local_file).await?;
    if !meta.is_file() {
        bail!("selected path is not a file");
    }
    let file_name = local_file
        .file_name()
        .context("invalid local file name")?
        .to_string_lossy()
        .into_owned();
    let dir_norm = remote_dir.replace('\\', "/").trim_matches('/').to_string();
    let remote_rel = if dir_norm.is_empty() {
        file_name.clone()
    } else {
        format!("{dir_norm}/{file_name}")
    };
    let size = meta.len();
    let mut file = tokio::fs::File::open(local_file).await?;

    let (mut send, mut recv) = conn.open_bi().await?;
    write_frame(
        &mut send,
        &Request::Upload {
            folder_id: folder_id.to_string(),
            rel_path: remote_rel.clone(),
            size,
        },
    )
    .await?;

    match read_frame::<_, Response>(&mut recv).await? {
        Response::Ready => {}
        Response::Error { message } => bail!("{message}"),
        other => bail!("unexpected upload response: {other:?}"),
    }

    let (tx_id, mut cancel_rx) = state
        .start_transfer("upload", peer_id, folder_id, &remote_rel, size)
        .await;

    let res =
        stream_file_to_writer(state, &tx_id, &mut file, &mut send, size, &mut cancel_rx).await;
    match res {
        Ok(()) => {
            let _ = send.finish();
            match read_frame::<_, Response>(&mut recv).await? {
                Response::Ok => {
                    state.finish_transfer(&tx_id, "done", None).await;
                    Ok(())
                }
                Response::Error { message } => {
                    state
                        .finish_transfer(&tx_id, "failed", Some(message.clone()))
                        .await;
                    bail!("{message}")
                }
                other => {
                    let msg = format!("unexpected upload ack: {other:?}");
                    state
                        .finish_transfer(&tx_id, "failed", Some(msg.clone()))
                        .await;
                    bail!("{msg}")
                }
            }
        }
        Err(TransferErr::Cancelled) => {
            state.finish_transfer(&tx_id, "cancelled", None).await;
            bail!("upload cancelled")
        }
        Err(TransferErr::Io(err)) => {
            state
                .finish_transfer(&tx_id, "failed", Some(err.to_string()))
                .await;
            Err(err)
        }
    }
}
