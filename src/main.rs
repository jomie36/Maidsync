#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use anyhow::{bail, Context, Result};
use eframe::egui;
use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{load_config, load_or_create_secret_key, new_id, write_atomic};
use maidsync::gui::{MaidsyncApp, UiSnapshot};
use maidsync::p2p::{accept_loop, peer_monitor_loop};
use maidsync::protocol::ALPN;
use maidsync::state::{now_unix, AppState};
use maidsync::tray::{self, TrayCommand};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

fn default_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Maidsync")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".maidsync")
    } else {
        PathBuf::from("maidsync-data")
    }
}

fn parse_args() -> Result<(PathBuf, bool, bool)> {
    let mut data_dir = default_data_dir();
    let mut start_minimized = false;
    let mut no_tray = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                let val = args.next().context("missing value for --data-dir")?;
                data_dir = PathBuf::from(val);
            }
            // --no-browser kept as backwards-compatible alias for existing autostart entries.
            "--minimized" | "--no-browser" => start_minimized = true,
            "--no-tray" => no_tray = true,
            "--help" | "-h" => {
                println!("Usage: maidsync [--data-dir <path>] [--minimized] [--no-tray]");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok((data_dir, start_minimized, no_tray))
}

fn instance_lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join("instance.lock")
}

async fn try_wake_existing(data_dir: &Path) -> bool {
    let lock_path = instance_lock_path(data_dir);
    let Ok(raw) = std::fs::read_to_string(&lock_path) else {
        return false;
    };
    let Some((port_str, token)) = raw.trim().split_once(':') else {
        return false;
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let Ok(Ok(mut stream)) =
        tokio::time::timeout(Duration::from_millis(500), TcpStream::connect(addr)).await
    else {
        return false;
    };
    let msg = format!("SHOW {token}\n");
    if stream.write_all(msg.as_bytes()).await.is_err() {
        return false;
    }
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    matches!(
        tokio::time::timeout(Duration::from_millis(500), reader.read_line(&mut resp)).await,
        Ok(Ok(_)) if resp.trim() == "OK"
    )
}

async fn start_instance_ipc(
    data_dir: &Path,
    tray_tx: mpsc::Sender<TrayCommand>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    hwnd_slot: Arc<AtomicIsize>,
) -> Result<tokio::task::JoinHandle<()>> {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .context("failed to bind single-instance IPC listener")?;
    let port = listener.local_addr()?.port();
    let token = new_id();
    std::fs::create_dir_all(data_dir)?;
    let content = format!("{port}:{token}");
    write_atomic(&instance_lock_path(data_dir), content.as_bytes())?;

    let handle = tokio::spawn(async move {
        let expected = format!("SHOW {token}");
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let (r, mut w) = stream.into_split();
            let mut reader = BufReader::new(r);
            let mut line = String::new();
            if tokio::time::timeout(Duration::from_millis(500), reader.read_line(&mut line))
                .await
                .is_ok()
                && line.trim() == expected
            {
                let _ = tray_tx.send(TrayCommand::Show);
                tray::show_window(hwnd_slot.load(Ordering::SeqCst));
                if let Some(ctx) = ctx_slot.lock().ok().and_then(|g| g.clone()) {
                    ctx.request_repaint();
                }
                let _ = w.write_all(b"OK\n").await;
            }
        }
    });
    Ok(handle)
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

#[cfg(all(target_os = "windows", not(debug_assertions)))]
fn show_fatal_error(msg: &str, log_path: &Path) {
    let _ = rfd::MessageDialog::new()
        .set_title("Maidsync – Startfehler")
        .set_description(format!("{msg}\n\nLog: {}", log_path.display()))
        .set_level(rfd::MessageLevel::Error)
        .show();
}

#[cfg(all(target_os = "windows", debug_assertions))]
fn show_fatal_error(_msg: &str, _log_path: &Path) {
    eprint!("\nDrücke Enter zum Beenden...");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

#[cfg(not(target_os = "windows"))]
fn show_fatal_error(_msg: &str, _log_path: &Path) {}

fn run_app(data_dir: PathBuf, start_minimized: bool, no_tray: bool) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to initialize tokio runtime")?;
    let rt_handle = rt.handle().clone();

    if rt.block_on(try_wake_existing(&data_dir)) {
        return Ok(());
    }

    let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
    let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let hwnd_slot = Arc::new(AtomicIsize::new(0));
    let really_quit = Arc::new(AtomicBool::new(false));

    let (state, initial_snapshot, p2p_task, monitor_task, ipc_task) = rt.block_on(async {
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
        let monitor_task = tokio::spawn(peer_monitor_loop(state.clone()));
        let ipc_task = start_instance_ipc(
            &data_dir,
            tray_tx.clone(),
            ctx_slot.clone(),
            hwnd_slot.clone(),
        )
        .await?;
        let snapshot = UiSnapshot::from_state(&state).await;
        Ok::<_, anyhow::Error>((state, snapshot, p2p_task, monitor_task, ipc_task))
    })?;

    if !no_tray {
        let tray_tx_cb = tray_tx.clone();
        let ctx_slot_cb = ctx_slot.clone();
        let hwnd_cb = hwnd_slot.clone();
        let quit_cb = really_quit.clone();
        tray::spawn_tray(move |cmd| {
            let _ = tray_tx_cb.send(cmd);
            let hwnd = hwnd_cb.load(Ordering::SeqCst);
            match cmd {
                TrayCommand::Show | TrayCommand::ToggleOrShow => {
                    tray::show_window(hwnd);
                }
                TrayCommand::Quit => {
                    quit_cb.store(true, Ordering::SeqCst);
                    tray::close_window_for_quit(hwnd);
                }
            }
            if let Some(ctx) = ctx_slot_cb.lock().ok().and_then(|g| g.clone()) {
                ctx.request_repaint();
            }
        });
    }

    let icon = Arc::new(egui::IconData {
        rgba: tray::make_icon_rgba(),
        width: 32,
        height: 32,
    });

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Maidsync")
            .with_decorations(false)
            .with_resizable(true)
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([820.0, 520.0])
            .with_icon(icon)
            .with_visible(!start_minimized),
        ..Default::default()
    };

    let state_ui = state.clone();
    let gui_res = eframe::run_native(
        "Maidsync",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(MaidsyncApp::new(
                cc,
                state_ui,
                rt_handle,
                initial_snapshot,
                tray_rx,
                ctx_slot,
                hwnd_slot,
                really_quit,
            )))
        }),
    );

    ipc_task.abort();
    monitor_task.abort();
    p2p_task.abort();
    rt.block_on(state.endpoint.close());
    let _ = std::fs::remove_file(instance_lock_path(&data_dir));

    gui_res.map_err(|e| anyhow::anyhow!("GUI error: {e}"))
}

fn main() {
    let fallback_dir = default_data_dir();
    let (data_dir, start_minimized, no_tray) = match parse_args() {
        Ok(parsed) => parsed,
        Err(err) => {
            let msg = format!("{err:#}");
            let log_path = append_error_log(&fallback_dir, &msg);
            eprintln!("Fehler: {msg}\nLog: {}", log_path.display());
            show_fatal_error(&msg, &log_path);
            std::process::exit(1);
        }
    };

    let panic_dir = data_dir.clone();
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("PANIC: {info}");
        let log_path = append_error_log(&panic_dir, &msg);
        eprintln!("Schwerer Fehler: {info}\nLog: {}", log_path.display());
        show_fatal_error(&msg, &log_path);
    }));

    if let Err(err) = run_app(data_dir.clone(), start_minimized, no_tray) {
        let msg = format!("{err:#}");
        let log_path = append_error_log(&data_dir, &msg);
        eprintln!(
            "Fehler beim Starten von Maidsync:\n{msg}\n\nLog: {}",
            log_path.display()
        );
        show_fatal_error(&msg, &log_path);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_error_log_writes_message() {
        let dir = std::env::temp_dir().join(format!("maidsync_log_test_{}", new_id()));
        let log_path = append_error_log(&dir, "boom test error");
        let content = std::fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("boom test error"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
