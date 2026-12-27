use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{new_id, Config, Friend, SharedFolder};
use maidsync::p2p::{
    accept_loop, connect_addr, download_file_conn, list_entries_conn, list_folders_conn,
    ping_conn, upload_file_conn,
};
use maidsync::protocol::ALPN;
use maidsync::state::AppState;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("maidsync_e2e_{}_{}", label, new_id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

async fn make_endpoint() -> Endpoint {
    Endpoint::builder(presets::N0)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .expect("bind endpoint")
}

#[tokio::test]
async fn p2p_auth_browse_ondemand_download_and_upload() {
    let root = temp_dir("root");
    let ro_dir = root.join("readonly");
    let rw_dir = root.join("upload_ok");
    let dl_dir = root.join("downloads");
    let src_dir = root.join("friend_src");
    for d in [&ro_dir, &rw_dir, &dl_dir, &src_dir] {
        fs::create_dir_all(d).unwrap();
    }

    let payload: Vec<u8> = (0..(200 * 1024)).map(|i| (i % 251) as u8).collect();
    fs::write(ro_dir.join("clip.bin"), &payload).unwrap();
    let up_payload = b"hello from friend upload!".to_vec();
    let up_file = src_dir.join("note.txt");
    fs::write(&up_file, &up_payload).unwrap();

    let ep_host = make_endpoint().await;
    let ep_friend = make_endpoint().await;
    let ep_stranger = make_endpoint().await;

    let host_id = ep_host.id().to_string();
    let friend_id = ep_friend.id().to_string();

    let host_cfg = Config {
        device_name: "Host-A".into(),
        friends: vec![Friend {
            device_id: friend_id.clone(),
            name: "Friend-B".into(),
        }],
        folders: vec![
            SharedFolder {
                id: "ro".into(),
                label: "ReadOnly".into(),
                path: ro_dir.to_string_lossy().into_owned(),
                shared_with: vec![friend_id.clone()],
                allow_upload: false,
            },
            SharedFolder {
                id: "rw".into(),
                label: "Writable".into(),
                path: rw_dir.to_string_lossy().into_owned(),
                shared_with: vec![friend_id.clone()],
                allow_upload: true,
            },
        ],
    };
    let friend_cfg = Config {
        device_name: "Friend-B".into(),
        friends: vec![Friend {
            device_id: host_id.clone(),
            name: "Host-A".into(),
        }],
        folders: Vec::new(),
    };

    let host_state = Arc::new(AppState::new(ep_host.clone(), root.join("host.json"), host_cfg));
    let friend_state = Arc::new(AppState::new(
        ep_friend.clone(),
        root.join("friend.json"),
        friend_cfg,
    ));

    let accept_task = tokio::spawn(accept_loop(host_state.clone()));
    let host_addr = ep_host.addr();

    // 1. Unauthorized stranger must be rejected.
    if let Ok(conn) = connect_addr(&ep_stranger, host_addr.clone()).await {
        let res = ping_conn(&conn, "Stranger".into()).await;
        assert!(res.is_err(), "stranger must not be allowed to ping");
    }

    // 2. Authorized friend browses folders and entries.
    let conn = connect_addr(&ep_friend, host_addr).await.expect("friend connect");
    assert_eq!(ping_conn(&conn, "Friend-B".into()).await.unwrap(), "Host-A");

    let folders = list_folders_conn(&conn).await.unwrap();
    assert_eq!(folders.len(), 2);

    let entries = list_entries_conn(&conn, "ro", "").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "clip.bin");

    // 3. On-demand download triggers host upload and matches byte-for-byte.
    let dest_file = dl_dir.join("clip.bin");
    download_file_conn(&friend_state, &conn, &host_id, "ro", "clip.bin", &dest_file)
        .await
        .expect("download clip.bin");
    assert_eq!(fs::read(&dest_file).unwrap(), payload);

    // Give host task a moment to record completion.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let host_transfers = host_state.list_transfers().await;
    assert!(
        host_transfers
            .iter()
            .any(|t| t.direction == "upload" && t.status == "done" && t.file_name == "clip.bin"),
        "expected completed upload record on host, got {host_transfers:?}"
    );

    // 4. Upload to read-only folder must fail.
    let ro_up = upload_file_conn(&friend_state, &conn, &host_id, "ro", &up_file, "").await;
    assert!(ro_up.is_err(), "upload to read-only folder must fail");

    // 5. Upload to writable folder succeeds; overwrite must fail.
    upload_file_conn(&friend_state, &conn, &host_id, "rw", &up_file, "")
        .await
        .expect("upload to writable folder");
    assert_eq!(fs::read(rw_dir.join("note.txt")).unwrap(), up_payload);

    let overwrite = upload_file_conn(&friend_state, &conn, &host_id, "rw", &up_file, "").await;
    assert!(overwrite.is_err(), "overwrite must be rejected");

    accept_task.abort();
    ep_stranger.close().await;
    ep_friend.close().await;
    ep_host.close().await;
    let _ = fs::remove_dir_all(root);
}
