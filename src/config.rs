use anyhow::{bail, Context, Result};
use iroh::SecretKey;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Friend {
    pub device_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedFolder {
    pub id: String,
    pub label: String,
    pub path: String,
    #[serde(default)]
    pub shared_with: Vec<String>,
    #[serde(default)]
    pub shared_groups: Vec<String>,
    #[serde(default)]
    pub allow_upload: bool,
}

fn default_monitor_interval() -> u64 {
    15
}

fn default_explorer_view() -> String {
    "details".to_string()
}

fn default_theme() -> String {
    "obsidian".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub device_name: String,
    #[serde(default)]
    pub friends: Vec<Friend>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub folders: Vec<SharedFolder>,
    /// Upload speed limit in KiB/s (0 = unlimited).
    #[serde(default)]
    pub upload_limit_kbps: u64,
    #[serde(default)]
    pub default_download_dir: String,
    #[serde(default = "default_monitor_interval")]
    pub monitor_interval_secs: u64,
    #[serde(default = "default_explorer_view")]
    pub default_explorer_view: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_true")]
    pub notify_transfers: bool,
}

impl Default for Config {
    fn default() -> Self {
        let device_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Maidsync-PC".to_string());
        Self {
            device_name,
            friends: Vec::new(),
            groups: Vec::new(),
            folders: Vec::new(),
            upload_limit_kbps: 0,
            default_download_dir: String::new(),
            monitor_interval_secs: default_monitor_interval(),
            default_explorer_view: default_explorer_view(),
            theme: default_theme(),
            notify_transfers: true,
        }
    }
}

/// Returns true if `peer_id` has access to `folder` directly or through a shared group.
pub fn folder_allows_peer(cfg: &Config, folder: &SharedFolder, peer_id: &str) -> bool {
    if folder.shared_with.iter().any(|id| id == peer_id) {
        return true;
    }
    folder.shared_groups.iter().any(|gid| {
        cfg.groups
            .iter()
            .any(|g| g.id == *gid && g.members.iter().any(|m| m == peer_id))
    })
}

/// Encodes a 1-click friend invite code: `MS1:<device_id>:<hex-name>`.
pub fn encode_friend_invite(device_id: &str, name: &str) -> String {
    format!("MS1:{}:{}", device_id.trim(), hex::encode(name.trim().as_bytes()))
}

/// Decodes either an `MS1:<device_id>:<hex-name>` invite code or a raw device ID.
pub fn decode_friend_invite(input: &str, fallback_name: &str) -> Result<(String, String)> {
    let s = input.trim();
    if let Some(rest) = s.strip_prefix("MS1:") {
        let (id, name_hex) = rest
            .split_once(':')
            .context("ungültiger Einladungscode (Format MS1:<id>:<name>)")?;
        let id = id.trim();
        if id.is_empty() {
            bail!("Geräte-ID im Einladungscode fehlt");
        }
        let name_bytes = hex::decode(name_hex.trim()).context("ungültiger Name im Einladungscode")?;
        let name = String::from_utf8(name_bytes).context("Name im Einladungscode ist kein UTF-8")?;
        let final_name = if name.trim().is_empty() {
            fallback_name.trim().to_string()
        } else {
            name.trim().to_string()
        };
        return Ok((id.to_string(), final_name));
    }
    Ok((s.to_string(), fallback_name.trim().to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GroupInvitePayload {
    name: String,
    members: Vec<Friend>,
}

/// Encodes a group invite code: `MSG1:<hex-json>`.
pub fn encode_group_invite(name: &str, members: &[Friend]) -> Result<String> {
    let payload = GroupInvitePayload {
        name: name.trim().to_string(),
        members: members.to_vec(),
    };
    let json = serde_json::to_vec(&payload)?;
    Ok(format!("MSG1:{}", hex::encode(json)))
}

/// Decodes a `MSG1:<hex-json>` group invite code.
pub fn decode_group_invite(input: &str) -> Result<(String, Vec<Friend>)> {
    let s = input.trim();
    let hex_part = s
        .strip_prefix("MSG1:")
        .context("ungültiger Gruppencode (muss mit MSG1: beginnen)")?;
    let bytes = hex::decode(hex_part.trim()).context("ungültiger Gruppencode (Hex)")?;
    let payload: GroupInvitePayload =
        serde_json::from_slice(&bytes).context("ungültiger Gruppencode (JSON)")?;
    if payload.name.trim().is_empty() {
        bail!("Gruppenname im Einladungscode fehlt");
    }
    Ok((payload.name.trim().to_string(), payload.members))
}

pub fn load_or_create_secret_key(data_dir: &Path) -> Result<SecretKey> {
    fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create data dir {}", data_dir.display()))?;
    let key_path = data_dir.join("secret.key");
    if key_path.exists() {
        let raw = fs::read_to_string(&key_path)
            .with_context(|| format!("failed to read {}", key_path.display()))?;
        let bytes = hex::decode(raw.trim()).context("invalid hex in secret.key")?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("secret.key must be 32 bytes"))?;
        return Ok(SecretKey::from_bytes(&arr));
    }
    let key = SecretKey::generate();
    let encoded = hex::encode(key.to_bytes());
    write_atomic(&key_path, encoded.as_bytes())?;
    Ok(key)
}

pub fn load_config(path: &Path) -> Result<Config> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read config {}", path.display()))?;
    let cfg: Config = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse config {}", path.display()))?;
    Ok(cfg)
}

pub fn save_config(path: &Path, cfg: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(cfg)?;
    write_atomic(path, &data)
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("maidsync")
    ));
    fs::write(&tmp, data).with_context(|| format!("failed to write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("failed to rename to {}", path.display()))?;
    Ok(())
}

/// Resolves `rel_path` strictly inside `root`, rejecting traversal and symlink escapes.
pub fn resolve_safe_path(root: &Path, rel_path: &str, must_exist: bool) -> Result<PathBuf> {
    if rel_path.contains('\0') {
        bail!("path contains null byte");
    }
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    if normalized.starts_with('/') || normalized.starts_with("//") {
        bail!("absolute paths are not allowed");
    }
    // Reject Windows drive prefixes like "C:" or "C:/foo"
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        bail!("drive prefixes are not allowed");
    }

    let canon_root = root
        .canonicalize()
        .with_context(|| format!("shared folder root not accessible: {}", root.display()))?;

    let mut candidate = canon_root.clone();
    if !trimmed.is_empty() {
        for part in Path::new(trimmed).components() {
            match part {
                Component::Normal(seg) => candidate.push(seg),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    bail!("path traversal is not allowed");
                }
            }
        }
    }

    if must_exist {
        let canon_target = candidate
            .canonicalize()
            .with_context(|| format!("path not found: {trimmed}"))?;
        if !canon_target.starts_with(&canon_root) {
            bail!("path escapes shared folder root");
        }
        return Ok(canon_target);
    }

    // For new files (upload target), walk up to the deepest existing ancestor to verify no symlink escape.
    let mut existing = candidate.clone();
    let mut suffix = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                suffix.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => bail!("invalid target path"),
        }
    }
    let mut resolved = existing
        .canonicalize()
        .with_context(|| "failed to canonicalize target parent")?;
    if !resolved.starts_with(&canon_root) {
        bail!("target path escapes shared folder root");
    }
    for seg in suffix.into_iter().rev() {
        resolved.push(seg);
    }
    if !resolved.starts_with(&canon_root) {
        bail!("target path escapes shared folder root");
    }
    Ok(resolved)
}

pub fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{seq}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maidsync_cfg_test_{}_{}", name, new_id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_safe_path_blocks_traversal_and_allows_nested() {
        let root = temp_dir("safe");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("note.txt");
        fs::write(&file, b"hello").unwrap();

        assert!(resolve_safe_path(&root, "../secret", false).is_err());
        assert!(resolve_safe_path(&root, "sub/../../etc/passwd", false).is_err());
        assert!(resolve_safe_path(&root, "/abs/path", false).is_err());
        assert!(resolve_safe_path(&root, r"\\server\share", false).is_err());
        assert!(resolve_safe_path(&root, "C:/Windows", false).is_err());
        assert!(resolve_safe_path(&root, "sub\0evil", false).is_err());
        assert!(resolve_safe_path(&root, r"\Windows", false).is_err());
        assert!(resolve_safe_path(&root, "a/b/c/../../../../escape", false).is_err());
        assert!(resolve_safe_path(&root, "sub/does-not-exist.txt", true).is_err());

        let ok_root = resolve_safe_path(&root, "", true).unwrap();
        assert_eq!(ok_root, root.canonicalize().unwrap());

        let ok_file = resolve_safe_path(&root, "sub/note.txt", true).unwrap();
        assert_eq!(ok_file, file.canonicalize().unwrap());

        let ok_new = resolve_safe_path(&root, "sub/newdir/upload.bin", false).unwrap();
        assert!(ok_new.starts_with(root.canonicalize().unwrap()));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn config_and_secret_key_roundtrip() {
        let dir = temp_dir("roundtrip");
        let key1 = load_or_create_secret_key(&dir).unwrap();
        let key2 = load_or_create_secret_key(&dir).unwrap();
        assert_eq!(key1.public(), key2.public());

        let cfg_path = dir.join("config.json");
        let cfg = Config {
            device_name: "Jamie-PC".into(),
            friends: vec![Friend {
                device_id: "abc123".into(),
                name: "Alex".into(),
            }],
            groups: vec![Group {
                id: "g1".into(),
                name: "Squad".into(),
                members: vec!["abc123".into()],
            }],
            folders: vec![SharedFolder {
                id: "f1".into(),
                label: "Clips".into(),
                path: dir.to_string_lossy().into_owned(),
                shared_with: Vec::new(),
                shared_groups: vec!["g1".into()],
                allow_upload: true,
            }],
            upload_limit_kbps: 5120,
            ..Config::default()
        };
        assert!(folder_allows_peer(&cfg, &cfg.folders[0], "abc123"));
        assert!(!folder_allows_peer(&cfg, &cfg.folders[0], "stranger"));

        save_config(&cfg_path, &cfg).unwrap();
        let loaded = load_config(&cfg_path).unwrap();
        assert_eq!(cfg, loaded);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn invite_codes_roundtrip() {
        let code = encode_friend_invite("deadbeef", "Max's PC");
        assert!(code.starts_with("MS1:"));
        let (id, name) = decode_friend_invite(&code, "Fallback").unwrap();
        assert_eq!(id, "deadbeef");
        assert_eq!(name, "Max's PC");

        let (raw_id, raw_name) = decode_friend_invite("deadbeef", "Alex").unwrap();
        assert_eq!(raw_id, "deadbeef");
        assert_eq!(raw_name, "Alex");

        let members = vec![Friend {
            device_id: "id1".into(),
            name: "Jamie".into(),
        }];
        let gcode = encode_group_invite("LAN Party", &members).unwrap();
        assert!(gcode.starts_with("MSG1:"));
        let (gname, gmembers) = decode_group_invite(&gcode).unwrap();
        assert_eq!(gname, "LAN Party");
        assert_eq!(gmembers, members);
        assert!(decode_group_invite("BAD:123").is_err());
    }

    #[test]
    fn corrupted_config_and_secret_key_return_errors() {
        let dir = temp_dir("corrupt");

        let cfg_path = dir.join("config.json");
        fs::write(&cfg_path, b"{not valid json").unwrap();
        assert!(load_config(&cfg_path).is_err());

        let bad_hex_dir = dir.join("bad_hex");
        fs::create_dir_all(&bad_hex_dir).unwrap();
        fs::write(bad_hex_dir.join("secret.key"), b"zzzz").unwrap();
        assert!(load_or_create_secret_key(&bad_hex_dir).is_err());

        let short_key_dir = dir.join("short_key");
        fs::create_dir_all(&short_key_dir).unwrap();
        fs::write(short_key_dir.join("secret.key"), b"00112233").unwrap();
        assert!(load_or_create_secret_key(&short_key_dir).is_err());

        let _ = fs::remove_dir_all(dir);
    }
}
