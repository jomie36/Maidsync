use anyhow::{bail, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const ALPN: &[u8] = b"maidsync/1";
pub const MAX_FRAME_LEN: usize = 1024 * 1024; // 1 MiB
pub const MAX_PREVIEW_BYTES: u64 = 20 * 1024 * 1024; // 20 MiB

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteFolderInfo {
    pub id: String,
    pub label: String,
    pub allow_upload: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Ping {
        device_name: String,
    },
    ListFolders,
    ListEntries {
        folder_id: String,
        rel_path: String,
    },
    Download {
        folder_id: String,
        rel_path: String,
        #[serde(default)]
        offset: u64,
    },
    Preview {
        folder_id: String,
        rel_path: String,
        max_bytes: u64,
    },
    Upload {
        folder_id: String,
        rel_path: String,
        size: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Pong {
        device_name: String,
    },
    Folders {
        folders: Vec<RemoteFolderInfo>,
    },
    Entries {
        entries: Vec<FileEntry>,
    },
    FileStream {
        size: u64,
        #[serde(default)]
        offset: u64,
    },
    TransferDone {
        sha256: String,
    },
    PreviewData {
        total_size: u64,
        truncated: bool,
        bytes_len: u64,
    },
    Ready,
    Ok,
    Error {
        message: String,
    },
}

pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_FRAME_LEN {
        bail!("frame too large: {} bytes", payload.len());
    }
    let len = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R, T>(reader: &mut R) -> Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_LEN {
        bail!("incoming frame exceeds limit: {len} bytes");
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip_and_size_limit() {
        let req = Request::ListEntries {
            folder_id: "f1".into(),
            rel_path: "sub/dir".into(),
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).await.unwrap();

        let mut cursor = std::io::Cursor::new(buf);
        let decoded: Request = read_frame(&mut cursor).await.unwrap();
        match decoded {
            Request::ListEntries {
                folder_id,
                rel_path,
            } => {
                assert_eq!(folder_id, "f1");
                assert_eq!(rel_path, "sub/dir");
            }
            _ => panic!("unexpected variant"),
        }

        // Oversized header must be rejected before allocating.
        let bad_len = ((MAX_FRAME_LEN as u32) + 1).to_be_bytes();
        let mut bad_cursor = std::io::Cursor::new(bad_len.to_vec());
        let err = read_frame::<_, Request>(&mut bad_cursor).await;
        assert!(err.is_err());
    }
}
