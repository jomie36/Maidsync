use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::actions::{
    add_folder, add_friend, add_group, create_group_invite, delete_folder, delete_friend,
    delete_group, join_group, start_downloads, start_upload, update_device_name, update_folder,
    update_settings, FolderInput, SettingsPatch,
};
use maidsync::config::{encode_friend_invite, new_id, Config};
use maidsync::protocol::ALPN;
use maidsync::state::AppState;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("maidsync_actions_{}_{}", label, new_id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn actions_crud_and_validation() {
    let root = temp_dir("crud");
    let share_dir = root.join("share");
    fs::create_dir_all(&share_dir).unwrap();

    let ep = Endpoint::builder(presets::N0)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap();
    let other_ep = Endpoint::builder(presets::N0).bind().await.unwrap();
    let other_id = other_ep.id().to_string();

    let state = Arc::new(AppState::new(ep.clone(), root.join("config.json"), Config::default()));
    let own_id = state.device_id.clone();

    // Device name validation
    assert!(update_device_name(&state, "   ").await.is_err());
    assert_eq!(update_device_name(&state, "Jamie-Test").await.unwrap(), "Jamie-Test");

    // Friend validation & add
    assert!(add_friend(&state, "not-an-id", "Bad").await.is_err());
    assert!(add_friend(&state, &own_id, "Self").await.is_err());
    let fr = add_friend(&state, &other_id, "Alex").await.unwrap();
    assert_eq!(fr.name, "Alex");
    assert!(add_friend(&state, &other_id, "Alex").await.is_err());

    // Folder validation & add
    assert!(add_folder(
        &state,
        FolderInput {
            label: "".into(),
            path: share_dir.to_string_lossy().into_owned(),
            shared_with: vec![],
            shared_groups: vec![],
            allow_upload: false,
        }
    )
    .await
    .is_err());

    let missing_dir = root.join("does-not-exist").to_string_lossy().into_owned();
    assert!(add_folder(
        &state,
        FolderInput {
            label: "Missing".into(),
            path: missing_dir.clone(),
            shared_with: vec![],
            shared_groups: vec![],
            allow_upload: false,
        }
    )
    .await
    .is_err());

    let folder = add_folder(
        &state,
        FolderInput {
            label: "Clips".into(),
            path: share_dir.to_string_lossy().into_owned(),
            shared_with: vec![other_id.clone()],
            shared_groups: vec![],
            allow_upload: false,
        },
    )
    .await
    .unwrap();

    // Update folder allow_upload
    let updated = update_folder(
        &state,
        &folder.id,
        FolderInput {
            label: "Clips".into(),
            path: share_dir.to_string_lossy().into_owned(),
            shared_with: vec![other_id.clone()],
            shared_groups: vec![],
            allow_upload: true,
        },
    )
    .await
    .unwrap();
    assert!(updated.allow_upload);

    // Delete friend strips friend from folder shared_with
    delete_friend(&state, &other_id).await.unwrap();
    let cfg = state.config.read().await.clone();
    assert!(cfg.friends.is_empty());
    assert!(cfg.folders[0].shared_with.is_empty());

    // Delete folder and error on second delete
    delete_folder(&state, &folder.id).await.unwrap();
    assert!(delete_folder(&state, &folder.id).await.is_err());

    // Download & upload validation
    assert!(start_downloads(
        state.clone(),
        other_id.clone(),
        "f1".into(),
        vec![],
        share_dir.to_string_lossy().into_owned(),
    )
    .is_err());
    assert!(start_downloads(
        state.clone(),
        other_id.clone(),
        "f1".into(),
        vec![("a.txt".into(), false)],
        missing_dir.clone(),
    )
    .is_err());
    assert!(start_upload(
        state.clone(),
        other_id.clone(),
        "f1".into(),
        root.join("missing.bin"),
        "".into(),
    )
    .is_err());

    // Settings validation & persistence
    let set = update_settings(
        &state,
        SettingsPatch {
            upload_limit_kbps: Some(5120),
            default_download_dir: Some(share_dir.to_string_lossy().into_owned()),
            monitor_interval_secs: Some(30),
            default_explorer_view: Some("tiles".into()),
            theme: Some("arctic".into()),
            notify_transfers: Some(false),
        },
    )
    .await
    .unwrap();
    assert_eq!(set.upload_limit_kbps, 5120);
    assert_eq!(set.monitor_interval_secs, 30);
    assert_eq!(set.default_explorer_view, "tiles");
    assert_eq!(set.theme, "arctic");
    assert!(!set.notify_transfers);

    assert!(update_settings(
        &state,
        SettingsPatch {
            theme: Some("neon".into()),
            ..Default::default()
        }
    )
    .await
    .is_err());
    assert!(update_settings(
        &state,
        SettingsPatch {
            default_explorer_view: Some("grid".into()),
            ..Default::default()
        }
    )
    .await
    .is_err());
    assert!(update_settings(
        &state,
        SettingsPatch {
            monitor_interval_secs: Some(1),
            ..Default::default()
        }
    )
    .await
    .is_err());

    // Friend invite MS1:
    let invite = encode_friend_invite(&other_id, "Max's PC");
    let added = add_friend(&state, &invite, "").await.unwrap();
    assert_eq!(added.name, "Max's PC");

    // Groups CRUD + invite + join
    let grp = add_group(&state, "Squad", vec![other_id.clone()]).await.unwrap();
    let gcode = create_group_invite(&state, &grp.id).await.unwrap();
    assert!(gcode.starts_with("MSG1:"));
    join_group(&state, &gcode).await.unwrap();
    delete_group(&state, &grp.id).await.unwrap();

    other_ep.close().await;
    ep.close().await;
    let _ = fs::remove_dir_all(root);
}
