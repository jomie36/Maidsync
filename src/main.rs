use anyhow::{bail, Context, Result};
use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{load_config, load_or_create_secret_key};
use maidsync::p2p::accept_loop;
use maidsync::protocol::ALPN;
use maidsync::state::AppState;
use maidsync::web;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

fn default_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Maidsync")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".maidsync")
    } else {
        PathBuf::from("maidsync-data")
    }
}

fn parse_args() -> Result<(SocketAddr, PathBuf, bool)> {
    let mut listen: SocketAddr = "127.0.0.1:8384".parse().unwrap();
    let mut data_dir = default_data_dir();
    let mut no_browser = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => {
                let val = args.next().context("missing value for --listen")?;
                listen = val.parse().context("invalid --listen socket address")?;
            }
            "--data-dir" => {
                let val = args.next().context("missing value for --data-dir")?;
                data_dir = PathBuf::from(val);
            }
            "--no-browser" => no_browser = true,
            "--help" | "-h" => {
                println!(
                    "Usage: maidsync [--listen 127.0.0.1:8384] [--data-dir <path>] [--no-browser]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok((listen, data_dir, no_browser))
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[tokio::main]
async fn main() -> Result<()> {
    let (listen_addr, data_dir, no_browser) = parse_args()?;
    let secret_key = load_or_create_secret_key(&data_dir)?;
    let config_path = data_dir.join("config.json");
    let config = load_config(&config_path)?;

    let endpoint = Endpoint::builder(presets::N0)
        .secret_key(secret_key)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .context("failed to bind iroh P2P endpoint")?;

    let state = Arc::new(AppState::new(endpoint, config_path, config));
    let p2p_task = tokio::spawn(accept_loop(state.clone()));

    let listener = tokio::net::TcpListener::bind(listen_addr)
        .await
        .with_context(|| format!("failed to bind web UI on {listen_addr}"))?;

    let url = format!("http://{listen_addr}");
    println!("Maidsync gestartet");
    println!("  Web-UI:    {url}");
    println!("  Geräte-ID: {}", state.device_id);
    println!("  Daten:     {}", data_dir.display());
    if !no_browser {
        open_browser(&url);
    }

    axum::serve(listener, web::router(state.clone()))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;

    p2p_task.abort();
    state.endpoint.close().await;
    Ok(())
}
