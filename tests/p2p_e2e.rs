use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{new_id, Config, Friend, Group, SharedFolder};
use maidsync::p2p::{
    accept_loop, connect_addr, download_file_conn, download_folder_conn, list_entries_conn,
    list_folders_conn, ping_conn, preview_file_conn, upload_file_conn,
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
        groups: Vec::new(),
        folders: vec![
            SharedFolder {
                id: "ro".into(),
                label: "ReadOnly".into(),
                path: ro_dir.to_string_lossy().into_owned(),
                shared_with: vec![friend_id.clone()],
                shared_groups: Vec::new(),
                allow_upload: false,
            },
            SharedFolder {
                id: "rw".into(),
                label: "Writable".into(),
                path: rw_dir.to_string_lossy().into_owned(),
                shared_with: vec![friend_id.clone()],
                shared_groups: Vec::new(),
                allow_upload: true,
            },
        ],
        upload_limit_kbps: 0,
        ..Config::default()
    };
    let friend_cfg = Config {
        device_name: "Friend-B".into(),
        friends: vec![Friend {
            device_id: host_id.clone(),
            name: "Host-A".into(),
        }],
        groups: Vec::new(),
        folders: Vec::new(),
        upload_limit_kbps: 0,
        ..Config::default()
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

#[tokio::test]
async fn p2p_isolation_traversal_recursive_folder_and_empty_file() {
    let root = temp_dir("security");
    let shared_dir = root.join("shared");
    let nested_dir = shared_dir.join("tree").join("deep");
    let private_dir = root.join("private");
    let dl_dir = root.join("downloads");
    let up_src_dir = root.join("up_src");
    for d in [&nested_dir, &private_dir, &dl_dir, &up_src_dir] {
        fs::create_dir_all(d).unwrap();
    }

    fs::write(shared_dir.join("tree").join("hello.txt"), b"nested hello").unwrap();
    fs::write(nested_dir.join("empty.bin"), b"").unwrap();
    fs::write(private_dir.join("secret.txt"), b"top secret").unwrap();
    let local_up = up_src_dir.join("nested_up.txt");
    fs::write(&local_up, b"uploaded into subdir").unwrap();

    let ep_host = make_endpoint().await;
    let ep_friend = make_endpoint().await;
    let host_id = ep_host.id().to_string();
    let friend_id = ep_friend.id().to_string();

    let host_cfg = Config {
        device_name: "Host-Sec".into(),
        friends: vec![Friend {
            device_id: friend_id.clone(),
            name: "Friend-Sec".into(),
        }],
        groups: Vec::new(),
        folders: vec![
            SharedFolder {
                id: "shared".into(),
                label: "Shared".into(),
                path: shared_dir.to_string_lossy().into_owned(),
                shared_with: vec![friend_id.clone()],
                shared_groups: Vec::new(),
                allow_upload: true,
            },
            SharedFolder {
                id: "private".into(),
                label: "Private".into(),
                path: private_dir.to_string_lossy().into_owned(),
                shared_with: Vec::new(),
                shared_groups: Vec::new(),
                allow_upload: true,
            },
        ],
        upload_limit_kbps: 0,
        ..Config::default()
    };
    let friend_cfg = Config {
        device_name: "Friend-Sec".into(),
        friends: vec![Friend {
            device_id: host_id.clone(),
            name: "Host-Sec".into(),
        }],
        groups: Vec::new(),
        folders: Vec::new(),
        upload_limit_kbps: 0,
        ..Config::default()
    };

    let host_state = Arc::new(AppState::new(ep_host.clone(), root.join("host.json"), host_cfg));
    let friend_state = Arc::new(AppState::new(
        ep_friend.clone(),
        root.join("friend.json"),
        friend_cfg,
    ));
    let accept_task = tokio::spawn(accept_loop(host_state.clone()));
    let conn = connect_addr(&ep_friend, ep_host.addr())
        .await
        .expect("friend connect");

    // 1. Unshared folder is hidden and rejected on list, download, and upload.
    let folders = list_folders_conn(&conn).await.unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].id, "shared");
    assert!(list_entries_conn(&conn, "private", "").await.is_err());
    assert!(download_file_conn(
        &friend_state,
        &conn,
        &host_id,
        "private",
        "secret.txt",
        &dl_dir.join("secret.txt"),
    )
    .await
    .is_err());
    assert!(upload_file_conn(&friend_state, &conn, &host_id, "private", &local_up, "")
        .await
        .is_err());

    // 2. Path traversal over P2P is rejected without crashing host.
    for bad in ["../private/secret.txt", "C:/Windows"] {
        assert!(list_entries_conn(&conn, "shared", bad).await.is_err());
        assert!(download_file_conn(
            &friend_state,
            &conn,
            &host_id,
            "shared",
            bad,
            &dl_dir.join("bad.out"),
        )
        .await
        .is_err());
    }
    assert!(upload_file_conn(
        &friend_state,
        &conn,
        &host_id,
        "shared",
        &local_up,
        "../private",
    )
    .await
    .is_err());

    // 3. Recursive folder download including a 0-byte file.
    let tree_dest = dl_dir.join("tree");
    download_folder_conn(&friend_state, &conn, &host_id, "shared", "tree", &tree_dest)
        .await
        .expect("recursive download");
    assert_eq!(
        fs::read(tree_dest.join("hello.txt")).unwrap(),
        b"nested hello"
    );
    assert_eq!(fs::read(tree_dest.join("deep").join("empty.bin")).unwrap(), b"");

    // 4. Download must never overwrite an existing local file.
    let existing = dl_dir.join("keep.txt");
    fs::write(&existing, b"original local content").unwrap();
    assert!(download_file_conn(
        &friend_state,
        &conn,
        &host_id,
        "shared",
        "tree/hello.txt",
        &existing,
    )
    .await
    .is_err());
    assert_eq!(fs::read(&existing).unwrap(), b"original local content");

    // 5. Upload into a new nested subdirectory creates it and writes exact bytes.
    upload_file_conn(
        &friend_state,
        &conn,
        &host_id,
        "shared",
        &local_up,
        "nested/sub",
    )
    .await
    .expect("nested upload");
    assert_eq!(
        fs::read(shared_dir.join("nested").join("sub").join("nested_up.txt")).unwrap(),
        b"uploaded into subdir"
    );

    accept_task.abort();
    ep_friend.close().await;
    ep_host.close().await;
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn p2p_group_share_resume_sha256_and_preview() {
    let root = temp_dir("features");
    let group_dir = root.join("group_share");
    let dl_dir = root.join("dl");
    fs::create_dir_all(&group_dir).unwrap();
    fs::create_dir_all(&dl_dir).unwrap();

    let payload: Vec<u8> = (0..(150 * 1024)).map(|i| ((i * 3) % 251) as u8).collect();
    fs::write(group_dir.join("big.bin"), &payload).unwrap();

    let ep_host = make_endpoint().await;
    let ep_friend = make_endpoint().await;
    let host_id = ep_host.id().to_string();
    let friend_id = ep_friend.id().to_string();

    let host_cfg = Config {
        device_name: "Host-Grp".into(),
        friends: vec![Friend {
            device_id: friend_id.clone(),
            name: "Friend-Grp".into(),
        }],
        groups: vec![Group {
            id: "g-lan".into(),
            name: "LAN".into(),
            members: vec![friend_id.clone()],
        }],
        folders: vec![SharedFolder {
            id: "gf".into(),
            label: "LAN Files".into(),
            path: group_dir.to_string_lossy().into_owned(),
            shared_with: Vec::new(),
            shared_groups: vec!["g-lan".into()],
            allow_upload: false,
        }],
        upload_limit_kbps: 0,
        ..Config::default()
    };
    let friend_cfg = Config {
        device_name: "Friend-Grp".into(),
        friends: vec![Friend {
            device_id: host_id.clone(),
            name: "Host-Grp".into(),
        }],
        groups: Vec::new(),
        folders: Vec::new(),
        upload_limit_kbps: 0,
        ..Config::default()
    };

    let host_state = Arc::new(AppState::new(ep_host.clone(), root.join("host.json"), host_cfg));
    let friend_state = Arc::new(AppState::new(
        ep_friend.clone(),
        root.join("friend.json"),
        friend_cfg,
    ));
    let accept_task = tokio::spawn(accept_loop(host_state.clone()));
    let conn = connect_addr(&ep_friend, ep_host.addr())
        .await
        .expect("connect");

    // 1. Folder shared only via group is visible to group member.
    let folders = list_folders_conn(&conn).await.unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].id, "gf");

    // 2. Preview returns capped bytes + truncated=true.
    let (preview_bytes, total_size, truncated) = preview_file_conn(&conn, "gf", "big.bin", 1024)
        .await
        .expect("preview");
    assert_eq!(preview_bytes.len(), 1024);
    assert_eq!(total_size, payload.len() as u64);
    assert!(truncated);
    assert_eq!(&preview_bytes[..], &payload[..1024]);

    // 3. Resume from pre-existing partial file and verify SHA-256 recorded.
    let dest = dl_dir.join("big.bin");
    let part = dl_dir.join("big.bin.maidsync.part");
    fs::write(&part, &payload[..70_000]).unwrap();
    download_file_conn(&friend_state, &conn, &host_id, "gf", "big.bin", &dest)
        .await
        .expect("resumed download");
    assert_eq!(fs::read(&dest).unwrap(), payload);
    assert!(!part.exists());

    let txs = friend_state.list_transfers().await;
    assert_eq!(txs[0].status, "done");
    assert!(txs[0].sha256.as_ref().is_some_and(|s| s.len() == 64));

    accept_task.abort();
    ep_friend.close().await;
    ep_host.close().await;
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn commit_part_no_overwrite_refuses_existing_target() {
    let root = temp_dir("no_overwrite");
    let part = root.join("file.part");
    let target = root.join("file.txt");
    fs::write(&part, b"new data").unwrap();
    fs::write(&target, b"existing data").unwrap();

    let res = maidsync::p2p::commit_part_no_overwrite(&part, &target).await;
    assert!(res.is_err(), "commit_part_no_overwrite must fail if target exists");
    assert_eq!(fs::read(&target).unwrap(), b"existing data");

    fs::remove_file(&target).unwrap();
    maidsync::p2p::commit_part_no_overwrite(&part, &target)
        .await
        .expect("commit should succeed when target does not exist");
    assert_eq!(fs::read(&target).unwrap(), b"new data");
    assert!(!part.exists());

    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn throttled_transfer_cancels_promptly() {
    let root = temp_dir("cancel_throttle");
    let shared_dir = root.join("shared");
    let dl_dir = root.join("dl");
    fs::create_dir_all(&shared_dir).unwrap();
    fs::create_dir_all(&dl_dir).unwrap();

    // 256 KiB at 1 KiB/s would take >250s if cancel didn't wake the throttle sleep.
    let payload = vec![42u8; 256 * 1024];
    fs::write(shared_dir.join("slow.bin"), &payload).unwrap();

    let ep_host = make_endpoint().await;
    let ep_friend = make_endpoint().await;
    let host_id = ep_host.id().to_string();
    let friend_id = ep_friend.id().to_string();

    let host_cfg = Config {
        device_name: "Host-Slow".into(),
        friends: vec![Friend {
            device_id: friend_id.clone(),
            name: "Friend-Slow".into(),
        }],
        folders: vec![SharedFolder {
            id: "slow".into(),
            label: "Slow".into(),
            path: shared_dir.to_string_lossy().into_owned(),
            shared_with: vec![friend_id.clone()],
            shared_groups: Vec::new(),
            allow_upload: false,
        }],
        upload_limit_kbps: 1,
        ..Config::default()
    };
    let friend_cfg = Config {
        device_name: "Friend-Slow".into(),
        friends: vec![Friend {
            device_id: host_id.clone(),
            name: "Host-Slow".into(),
        }],
        ..Config::default()
    };

    let host_state = Arc::new(AppState::new(ep_host.clone(), root.join("host.json"), host_cfg));
    let friend_state = Arc::new(AppState::new(
        ep_friend.clone(),
        root.join("friend.json"),
        friend_cfg,
    ));
    let accept_task = tokio::spawn(accept_loop(host_state.clone()));
    let conn = connect_addr(&ep_friend, ep_host.addr())
        .await
        .expect("connect");

    let dl_dest = dl_dir.join("slow.bin");
    let fs_clone = friend_state.clone();
    let dl_task = tokio::spawn(async move {
        download_file_conn(&fs_clone, &conn, &host_id, "slow", "slow.bin", &dl_dest).await
    });

    // Wait briefly until host transfer starts, then cancel on host.
    let mut cancelled = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let txs = host_state.list_transfers().await;
        if let Some(tx) = txs.iter().find(|t| t.status == "active") {
            cancelled = host_state.cancel_transfer(&tx.id).await;
            break;
        }
    }
    assert!(cancelled, "expected active upload transfer to cancel");

    let res = tokio::time::timeout(std::time::Duration::from_secs(5), dl_task)
        .await
        .expect("download should abort promptly when host cancels")
        .unwrap();
    assert!(res.is_err());

    accept_task.abort();
    ep_friend.close().await;
    ep_host.close().await;
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn p2p_single_file_share_browse_preview_download_and_security() {
    let root = temp_dir("single_file");
    let share_dir = root.join("screenshots");
    let dl_dir = root.join("downloads");
    let src_dir = root.join("friend_src");
    for d in [&share_dir, &dl_dir, &src_dir] {
        fs::create_dir_all(d).unwrap();
    }

    let photo_bytes = b"\x89PNG\r\n\x1a\nfake-image-content-for-test".to_vec();
    let photo_path = share_dir.join("photo.png");
    fs::write(&photo_path, &photo_bytes).unwrap();
    fs::write(share_dir.join("secret.txt"), b"must not be shared").unwrap();

    let up_file = src_dir.join("upload.txt");
    fs::write(&up_file, b"nope").unwrap();

    let ep_host = make_endpoint().await;
    let ep_friend = make_endpoint().await;
    let host_id = ep_host.id().to_string();
    let friend_id = ep_friend.id().to_string();

    let host_cfg = Config {
        device_name: "Host-File".into(),
        friends: vec![Friend {
            device_id: friend_id.clone(),
            name: "Friend-File".into(),
        }],
        folders: vec![SharedFolder {
            id: "pic".into(),
            label: "photo.png".into(),
            path: photo_path.to_string_lossy().into_owned(),
            shared_with: vec![friend_id.clone()],
            shared_groups: Vec::new(),
            allow_upload: true,
        }],
        ..Config::default()
    };
    let friend_cfg = Config {
        device_name: "Friend-File".into(),
        friends: vec![Friend {
            device_id: host_id.clone(),
            name: "Host-File".into(),
        }],
        ..Config::default()
    };

    let host_state = Arc::new(AppState::new(ep_host.clone(), root.join("host.json"), host_cfg));
    let friend_state = Arc::new(AppState::new(
        ep_friend.clone(),
        root.join("friend.json"),
        friend_cfg,
    ));
    let accept_task = tokio::spawn(accept_loop(host_state.clone()));
    let conn = connect_addr(&ep_friend, ep_host.addr())
        .await
        .expect("connect");

    // 1. Folder listing advertises allow_upload = false for a single-file share.
    let folders = list_folders_conn(&conn).await.unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].id, "pic");
    assert!(!folders[0].allow_upload);

    // 2. Entry listing returns only the shared file.
    let entries = list_entries_conn(&conn, "pic", "").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "photo.png");
    assert!(!entries[0].is_dir);
    assert_eq!(entries[0].size, photo_bytes.len() as u64);

    // 3. Listing a subdirectory inside a single-file share fails.
    assert!(list_entries_conn(&conn, "pic", "sub").await.is_err());

    // 4. Preview returns the exact bytes.
    let (preview, total, truncated) = preview_file_conn(&conn, "pic", "photo.png", 1024)
        .await
        .expect("preview single file");
    assert_eq!(preview, photo_bytes);
    assert_eq!(total, photo_bytes.len() as u64);
    assert!(!truncated);

    // 5. Download matches byte-for-byte.
    let dl_dest = dl_dir.join("photo.png");
    download_file_conn(&friend_state, &conn, &host_id, "pic", "photo.png", &dl_dest)
        .await
        .expect("download single file");
    assert_eq!(fs::read(&dl_dest).unwrap(), photo_bytes);

    // 6. Sibling file and traversal attempts must fail.
    assert!(download_file_conn(
        &friend_state,
        &conn,
        &host_id,
        "pic",
        "secret.txt",
        &dl_dir.join("secret.txt"),
    )
    .await
    .is_err());
    assert!(download_file_conn(
        &friend_state,
        &conn,
        &host_id,
        "pic",
        "../secret.txt",
        &dl_dir.join("secret_trav.txt"),
    )
    .await
    .is_err());

    // 7. Upload to a single-file share must fail.
    assert!(upload_file_conn(&friend_state, &conn, &host_id, "pic", &up_file, "")
        .await
        .is_err());

    accept_task.abort();
    ep_friend.close().await;
    ep_host.close().await;
    let _ = fs::remove_dir_all(root);
}
