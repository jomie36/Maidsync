use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{new_id, Config};
use maidsync::protocol::ALPN;
use maidsync::state::AppState;
use maidsync::web;
use serde_json::{json, Value};
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("maidsync_web_{}_{}", label, new_id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

async fn http_req(addr: SocketAddr, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect test server");
    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.unwrap();
    let (head, body_part) = resp.split_once("\r\n\r\n").expect("valid http response");
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, body_part.to_string())
}

#[tokio::test]
async fn web_api_crud_and_validation() {
    let root = temp_dir("api");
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, web::router(state)).await;
    });

    // GET /
    let (st, html) = http_req(addr, "GET", "/", None).await;
    assert_eq!(st, 200);
    assert!(html.contains("Maidsync"));

    // GET /api/state
    let (st, body) = http_req(addr, "GET", "/api/state", None).await;
    assert_eq!(st, 200);
    let initial: Value = serde_json::from_str(&body).unwrap();
    let own_id = initial["device_id"].as_str().unwrap().to_string();
    assert_eq!(initial["folders"].as_array().unwrap().len(), 0);
    assert_eq!(initial["friends"].as_array().unwrap().len(), 0);

    // PUT /api/device validation
    let (st, _) = http_req(addr, "PUT", "/api/device", Some(r#"{"device_name":"   "}"#)).await;
    assert_eq!(st, 400);
    let (st, body) = http_req(
        addr,
        "PUT",
        "/api/device",
        Some(r#"{"device_name":"Jamie-Test"}"#),
    )
    .await;
    assert_eq!(st, 200);
    assert!(body.contains("Jamie-Test"));

    // POST /api/friends validation & add
    let (st, _) = http_req(
        addr,
        "POST",
        "/api/friends",
        Some(r#"{"name":"Bad","device_id":"not-an-id"}"#),
    )
    .await;
    assert_eq!(st, 400);
    let own_body = json!({ "name": "Self", "device_id": own_id }).to_string();
    let (st, _) = http_req(addr, "POST", "/api/friends", Some(&own_body)).await;
    assert_eq!(st, 400);

    let fr_body = json!({ "name": "Alex", "device_id": other_id }).to_string();
    let (st, _) = http_req(addr, "POST", "/api/friends", Some(&fr_body)).await;
    assert_eq!(st, 200);
    let (st, _) = http_req(addr, "POST", "/api/friends", Some(&fr_body)).await;
    assert_eq!(st, 400);

    // POST /api/folders validation & add
    let (st, _) = http_req(
        addr,
        "POST",
        "/api/folders",
        Some(r#"{"label":"","path":"."}"#),
    )
    .await;
    assert_eq!(st, 400);
    let missing_dir = root.join("does-not-exist").to_string_lossy().into_owned();
    let bad_folder = json!({ "label": "Missing", "path": missing_dir }).to_string();
    let (st, _) = http_req(addr, "POST", "/api/folders", Some(&bad_folder)).await;
    assert_eq!(st, 400);

    let good_folder = json!({
        "label": "Clips",
        "path": share_dir.to_string_lossy(),
        "shared_with": [other_id],
        "allow_upload": false
    })
    .to_string();
    let (st, body) = http_req(addr, "POST", "/api/folders", Some(&good_folder)).await;
    assert_eq!(st, 200);
    let created: Value = serde_json::from_str(&body).unwrap();
    let folder_id = created["id"].as_str().unwrap().to_string();

    // PUT /api/folders/{id} toggles allow_upload
    let upd_folder = json!({
        "label": "Clips",
        "path": share_dir.to_string_lossy(),
        "shared_with": [other_id],
        "allow_upload": true
    })
    .to_string();
    let (st, body) = http_req(
        addr,
        "PUT",
        &format!("/api/folders/{folder_id}"),
        Some(&upd_folder),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["allow_upload"], true);

    // DELETE /api/friends/{id} also strips friend from folder shared_with
    let (st, _) = http_req(addr, "DELETE", &format!("/api/friends/{other_id}"), None).await;
    assert_eq!(st, 200);
    let (st, body) = http_req(addr, "GET", "/api/state", None).await;
    assert_eq!(st, 200);
    let after: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after["friends"].as_array().unwrap().len(), 0);
    assert_eq!(
        after["folders"][0]["shared_with"].as_array().unwrap().len(),
        0
    );

    // DELETE /api/folders/{id} and 404 on second delete
    let (st, _) = http_req(addr, "DELETE", &format!("/api/folders/{folder_id}"), None).await;
    assert_eq!(st, 200);
    let (st, _) = http_req(addr, "DELETE", &format!("/api/folders/{folder_id}"), None).await;
    assert_eq!(st, 404);

    // POST /api/download & /api/upload validation
    let empty_dl = json!({
        "friend_id": other_id,
        "folder_id": "f1",
        "items": [],
        "dest_dir": share_dir.to_string_lossy()
    })
    .to_string();
    let (st, _) = http_req(addr, "POST", "/api/download", Some(&empty_dl)).await;
    assert_eq!(st, 400);

    let bad_dl = json!({
        "friend_id": other_id,
        "folder_id": "f1",
        "items": [{"rel_path": "a.txt", "is_dir": false}],
        "dest_dir": missing_dir
    })
    .to_string();
    let (st, _) = http_req(addr, "POST", "/api/download", Some(&bad_dl)).await;
    assert_eq!(st, 400);

    let bad_up = json!({
        "friend_id": other_id,
        "folder_id": "f1",
        "local_file": root.join("missing.bin").to_string_lossy(),
        "remote_dir": ""
    })
    .to_string();
    let (st, _) = http_req(addr, "POST", "/api/upload", Some(&bad_up)).await;
    assert_eq!(st, 400);

    // PUT /api/settings upload limit (Gaming Mode) + extended settings & validation
    let valid_settings = json!({
        "upload_limit_kbps": 5120,
        "default_download_dir": share_dir.to_string_lossy(),
        "monitor_interval_secs": 30,
        "default_explorer_view": "tiles",
        "theme": "arctic",
        "notify_transfers": false
    })
    .to_string();
    let (st, body) = http_req(addr, "PUT", "/api/settings", Some(&valid_settings)).await;
    assert_eq!(st, 200);
    let parsed_set: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed_set["upload_limit_kbps"], 5120);
    assert_eq!(parsed_set["monitor_interval_secs"], 30);
    assert_eq!(parsed_set["default_explorer_view"], "tiles");
    assert_eq!(parsed_set["theme"], "arctic");
    assert_eq!(parsed_set["notify_transfers"], false);

    let (st, _) = http_req(addr, "PUT", "/api/settings", Some(r#"{"theme":"neon"}"#)).await;
    assert_eq!(st, 400);
    let (st, _) = http_req(
        addr,
        "PUT",
        "/api/settings",
        Some(r#"{"default_explorer_view":"grid"}"#),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = http_req(
        addr,
        "PUT",
        "/api/settings",
        Some(r#"{"monitor_interval_secs":1}"#),
    )
    .await;
    assert_eq!(st, 400);
    let bad_dl_dir = json!({ "default_download_dir": missing_dir }).to_string();
    let (st, _) = http_req(addr, "PUT", "/api/settings", Some(&bad_dl_dir)).await;
    assert_eq!(st, 400);

    // Add friend via MS1: invite code
    let invite_code = maidsync::config::encode_friend_invite(&other_id, "Max's PC");
    let inv_body = json!({ "device_id": invite_code }).to_string();
    let (st, body) = http_req(addr, "POST", "/api/friends", Some(&inv_body)).await;
    assert_eq!(st, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["name"],
        "Max's PC"
    );

    // Groups CRUD + invite + join
    let grp_body = json!({ "name": "Squad", "members": [other_id] }).to_string();
    let (st, body) = http_req(addr, "POST", "/api/groups", Some(&grp_body)).await;
    assert_eq!(st, 200);
    let grp_id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, body) = http_req(addr, "GET", &format!("/api/groups/{grp_id}/invite"), None).await;
    assert_eq!(st, 200);
    let gcode = serde_json::from_str::<Value>(&body).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(gcode.starts_with("MSG1:"));

    let join_body = json!({ "code": gcode }).to_string();
    let (st, _) = http_req(addr, "POST", "/api/groups/join", Some(&join_body)).await;
    assert_eq!(st, 200);

    let (st, _) = http_req(addr, "DELETE", &format!("/api/groups/{grp_id}"), None).await;
    assert_eq!(st, 200);

    // SSE endpoint returns text/event-stream with initial state event
    let mut sse_stream = TcpStream::connect(addr).await.unwrap();
    sse_stream
        .write_all(b"GET /api/events HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 2048];
    let n = tokio::time::timeout(std::time::Duration::from_secs(2), sse_stream.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let sse_text = String::from_utf8_lossy(&buf[..n]);
    assert!(sse_text.contains("text/event-stream"));
    assert!(sse_text.contains("event: state"));

    server.abort();
    other_ep.close().await;
    ep.close().await;
    let _ = fs::remove_dir_all(root);
}
