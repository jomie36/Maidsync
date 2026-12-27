use crate::config::{new_id, Config};
use iroh::Endpoint;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{watch, RwLock};

#[derive(Debug, Clone, Serialize)]
pub struct TransferRecord {
    pub id: String,
    /// "upload" (we send bytes) or "download" (we receive bytes)
    pub direction: String,
    pub peer_id: String,
    pub peer_name: String,
    pub folder_id: String,
    pub file_name: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub speed_bps: u64,
    /// "active", "done", "failed", "cancelled"
    pub status: String,
    pub error: Option<String>,
    pub started_unix: u64,
}

pub struct AppState {
    pub endpoint: Endpoint,
    pub device_id: String,
    pub config_path: PathBuf,
    pub config: RwLock<Config>,
    transfers: RwLock<Vec<TransferRecord>>,
    cancels: RwLock<HashMap<String, watch::Sender<bool>>>,
    seq: AtomicU64,
}

impl AppState {
    pub fn new(endpoint: Endpoint, config_path: PathBuf, config: Config) -> Self {
        let device_id = endpoint.id().to_string();
        Self {
            endpoint,
            device_id,
            config_path,
            config: RwLock::new(config),
            transfers: RwLock::new(Vec::new()),
            cancels: RwLock::new(HashMap::new()),
            seq: AtomicU64::new(1),
        }
    }

    pub async fn peer_display_name(&self, peer_id: &str) -> String {
        let cfg = self.config.read().await;
        cfg.friends
            .iter()
            .find(|f| f.device_id == peer_id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| short_id(peer_id))
    }

    pub async fn start_transfer(
        &self,
        direction: &str,
        peer_id: &str,
        folder_id: &str,
        file_name: &str,
        bytes_total: u64,
    ) -> (String, watch::Receiver<bool>) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let id = format!("{}-{seq}", new_id());
        let peer_name = self.peer_display_name(peer_id).await;
        let record = TransferRecord {
            id: id.clone(),
            direction: direction.to_string(),
            peer_id: peer_id.to_string(),
            peer_name,
            folder_id: folder_id.to_string(),
            file_name: file_name.to_string(),
            bytes_done: 0,
            bytes_total,
            speed_bps: 0,
            status: "active".to_string(),
            error: None,
            started_unix: now_unix(),
        };
        let (tx, rx) = watch::channel(false);
        {
            let mut list = self.transfers.write().await;
            list.insert(0, record);
            // Keep the UI history bounded.
            if list.len() > 200 {
                list.truncate(200);
            }
        }
        self.cancels.write().await.insert(id.clone(), tx);
        (id, rx)
    }

    pub async fn update_progress(&self, id: &str, bytes_done: u64, speed_bps: u64) {
        let mut list = self.transfers.write().await;
        if let Some(rec) = list.iter_mut().find(|r| r.id == id) {
            rec.bytes_done = bytes_done;
            rec.speed_bps = speed_bps;
        }
    }

    pub async fn finish_transfer(&self, id: &str, status: &str, error: Option<String>) {
        {
            let mut list = self.transfers.write().await;
            if let Some(rec) = list.iter_mut().find(|r| r.id == id) {
                rec.status = status.to_string();
                rec.speed_bps = 0;
                rec.error = error;
                if status == "done" {
                    rec.bytes_done = rec.bytes_total;
                }
            }
        }
        self.cancels.write().await.remove(id);
    }

    pub async fn cancel_transfer(&self, id: &str) -> bool {
        let tx = self.cancels.read().await.get(id).cloned();
        if let Some(tx) = tx {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }

    pub async fn list_transfers(&self) -> Vec<TransferRecord> {
        self.transfers.read().await.clone()
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn short_id(id: &str) -> String {
    if id.len() > 12 {
        format!("{}…", &id[..12])
    } else {
        id.to_string()
    }
}
