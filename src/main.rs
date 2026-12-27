use anyhow::{bail, Context, Result};
use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{load_config, load_or_create_secret_key};
use maidsync::p2p::accept_loop;
use maidsync::protocol::ALPN;
use maidsync::state::{now_unix, AppState};
use maidsync::web;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DEFAULT_PORT: u16 = 8394;

fn default_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Maidsync")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".maidsync")
    } else {
        PathBuf::from("maidsync-data")
    }
}

fn parse_args() -> Result<(Option<SocketAddr>, PathBuf, bool)> {
    let mut listen: Option<SocketAddr> = None;
    let mut data_dir = default_data_dir();
    let mut no_browser = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => {
                let val = args.next().context("missing value for --listen")?;
                listen = Some(val.parse().context("invalid --listen socket address")?);
            }
            "--data-dir" => {
                let val = args.next().context("missing value for --data-dir")?;
                data_dir = PathBuf::from(val);
            }
            "--no-browser" => no_browser = true,
            "--help" | "-h" => {
                println!(
                    "Usage: maidsync [--listen 127.0.0.1:{DEFAULT_PORT}] [--data-dir <path>] [--no-browser]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok((listen, data_dir, no_browser))
}

async fn is_maidsync_running(addr: SocketAddr) -> bool {
    let Ok(Ok(mut stream)) =
        tokio::time::timeout(Duration::from_secs(1), TcpStream::connect(addr)).await
    else {
        return false;
    };
    let req = b"GET /api/state HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    if stream.write_all(req).await.is_err() {
        return false;
    }
    let mut buf = [0u8; 1024];
    let n = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut buf))
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).contains("\"device_id\"")
}

async fn bind_first_free(start_port: u16) -> Result<(TcpListener, SocketAddr)> {
    let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    for port in start_port..=start_port.saturating_add(16) {
        if let Ok(listener) = TcpListener::bind(SocketAddr::new(ip, port)).await {
            let addr = listener.local_addr()?;
            return Ok((listener, addr));
        }
    }
    let listener = TcpListener::bind(SocketAddr::new(ip, 0))
        .await
        .context("failed to bind web UI on any local port")?;
    let addr = listener.local_addr()?;
    Ok((listener, addr))
}

async fn bind_web_listener(explicit: Option<SocketAddr>) -> Result<(TcpListener, SocketAddr)> {
    if let Some(addr) = explicit {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("failed to bind web UI on {addr}"))?;
        let actual = listener.local_addr()?;
        return Ok((listener, actual));
    }
    bind_first_free(DEFAULT_PORT).await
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

fn append_error_log(data_dir: &Path, msg: &str) -> PathBuf {
    let _ = std::fs::create_dir_all(data_dir);
    let log_path = data_dir.join("maidsync.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = writeln!(file, "[{}] {}", now_unix(), msg);
    }
    log_path
}

#[cfg(target_os = "windows")]
fn pause_before_exit() {
    eprint!("\nDrücke Enter zum Beenden...");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

#[cfg(not(target_os = "windows"))]
fn pause_before_exit() {}

async fn run(
    explicit_listen: Option<SocketAddr>,
    data_dir: PathBuf,
    no_browser: bool,
) -> Result<()> {
    let default_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT);
    if explicit_listen.is_none() && is_maidsync_running(default_addr).await {
        let url = format!("http://{default_addr}");
        println!("Maidsync läuft bereits unter {url}");
        if !no_browser {
            open_browser(&url);
        }
        return Ok(());
    }

    let (listener, listen_addr) = bind_web_listener(explicit_listen).await?;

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

#[tokio::main]
async fn main() {
    let fallback_dir = default_data_dir();
    let (explicit_listen, data_dir, no_browser) = match parse_args() {
        Ok(parsed) => parsed,
        Err(err) => {
            let log_path = append_error_log(&fallback_dir, &format!("{err:#}"));
            eprintln!("Fehler: {err:#}\nLog: {}", log_path.display());
            pause_before_exit();
            std::process::exit(1);
        }
    };

    let panic_dir = data_dir.clone();
    std::panic::set_hook(Box::new(move |info| {
        let log_path = append_error_log(&panic_dir, &format!("PANIC: {info}"));
        eprintln!("Schwerer Fehler: {info}\nLog: {}", log_path.display());
        if !no_browser {
            pause_before_exit();
        }
    }));

    if let Err(err) = run(explicit_listen, data_dir.clone(), no_browser).await {
        let log_path = append_error_log(&data_dir, &format!("{err:#}"));
        eprintln!("Fehler beim Starten von Maidsync:\n{err:#}\n\nLog: {}", log_path.display());
        if !no_browser {
            pause_before_exit();
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bind_first_free_skips_occupied_port() {
        let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        let (_fallback, fallback_addr) = bind_first_free(busy_port).await.unwrap();
        assert_ne!(fallback_addr.port(), busy_port);
    }

    #[test]
    fn append_error_log_writes_message() {
        let dir = std::env::temp_dir().join(format!(
            "maidsync_log_test_{}",
            maidsync::config::new_id()
        ));
        let log_path = append_error_log(&dir, "boom test error");
        let content = std::fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("boom test error"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
