#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use anyhow::{bail, Context, Result};
use iroh::endpoint::presets;
use iroh::Endpoint;
use maidsync::config::{load_config, load_or_create_secret_key, new_id, write_atomic};
use maidsync::p2p::{accept_loop, peer_monitor_loop};
use maidsync::protocol::ALPN;
use maidsync::state::{now_unix, AppState};
use maidsync::tray::{self, TrayCommand};
use maidsync::web;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, WindowBuilder};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use wry::{WebContext, WebViewBuilder};

const DEFAULT_PORT: u16 = 8394;

enum UserEvent {
    Show,
    ToggleOrShow,
    ThemeChanged(String),
    Quit,
}

fn default_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Maidsync")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".maidsync")
    } else {
        PathBuf::from("maidsync-data")
    }
}

fn parse_args() -> Result<(Option<SocketAddr>, PathBuf, bool, bool)> {
    let mut listen: Option<SocketAddr> = None;
    let mut data_dir = default_data_dir();
    let mut start_minimized = false;
    let mut no_tray = false;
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
            // --no-browser kept as backwards-compatible alias for existing autostart entries.
            "--minimized" | "--no-browser" => start_minimized = true,
            "--no-tray" => no_tray = true,
            "--help" | "-h" => {
                println!(
                    "Usage: maidsync [--listen 127.0.0.1:{DEFAULT_PORT}] [--data-dir <path>] [--minimized] [--no-tray]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok((listen, data_dir, start_minimized, no_tray))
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

async fn spawn_instance_ipc(
    data_dir: &Path,
    proxy: EventLoopProxy<UserEvent>,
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
                let _ = proxy.send_event(UserEvent::Show);
                let _ = w.write_all(b"OK\n").await;
            }
        }
    });
    Ok(handle)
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

/// Returns the Win32 `COLORREF` (`0x00BBGGRR`) matching the sidebar header color of each theme.
fn theme_caption_colorref(theme: &str) -> u32 {
    match theme {
        "arctic" => 0x001F_160E, // #0e161f
        "warm" => 0x0013_1416,   // #161413
        _ => 0x001D_1611,        // #11161d (obsidian)
    }
}

#[cfg(target_os = "windows")]
fn apply_titlebar_theme(hwnd: isize, theme: &str) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    };
    if hwnd == 0 {
        return;
    }
    let dark: i32 = 1;
    let color = theme_caption_colorref(theme);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_CAPTION_COLOR as u32,
            (&color as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_titlebar_theme(_hwnd: isize, _theme: &str) {}

#[cfg(target_os = "windows")]
fn window_hwnd(window: &tao::window::Window) -> isize {
    use tao::platform::windows::WindowExtWindows;
    window.hwnd() as isize
}

#[cfg(not(target_os = "windows"))]
fn window_hwnd(_window: &tao::window::Window) -> isize {
    0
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

fn run_app(
    explicit_listen: Option<SocketAddr>,
    data_dir: PathBuf,
    start_minimized: bool,
    no_tray: bool,
) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to initialize tokio runtime")?;

    let (listener, listen_addr, state, initial_theme) = rt.block_on(async {
        if explicit_listen.is_none() && try_wake_existing(&data_dir).await {
            println!("Maidsync läuft bereits – Fenster wurde in den Vordergrund geholt.");
            return Ok(None);
        }

        let (listener, listen_addr) = bind_web_listener(explicit_listen).await?;

        let secret_key = load_or_create_secret_key(&data_dir)?;
        let config_path = data_dir.join("config.json");
        let config = load_config(&config_path)?;
        let initial_theme = config.theme.clone();

        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(secret_key)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .context("failed to bind iroh P2P endpoint")?;

        let state = Arc::new(AppState::new(endpoint, config_path, config));
        Ok::<_, anyhow::Error>(Some((listener, listen_addr, state, initial_theme)))
    })?.unwrap_or_else(|| std::process::exit(0));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    let p2p_task = rt.spawn(accept_loop(state.clone()));
    let monitor_task = rt.spawn(peer_monitor_loop(state.clone()));
    let ipc_task = rt.block_on(spawn_instance_ipc(&data_dir, proxy.clone()))?;

    let server_state = state.clone();
    let server_task = rt.spawn(async move {
        let _ = axum::serve(listener, web::router(server_state))
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.changed().await;
            })
            .await;
    });

    let theme_state = state.clone();
    let theme_proxy = proxy.clone();
    let mut last_theme = initial_theme.clone();
    let theme_task = rt.spawn(async move {
        let mut rx = theme_state.subscribe();
        loop {
            if rx.recv().await.is_err() {
                break;
            }
            let current = theme_state.config.read().await.theme.clone();
            if current != last_theme {
                last_theme = current.clone();
                let _ = theme_proxy.send_event(UserEvent::ThemeChanged(current));
            }
        }
    });

    let url = format!("http://{listen_addr}");
    println!("Maidsync gestartet");
    println!("  UI:        {url}");
    println!("  Geräte-ID: {}", state.device_id);
    println!("  Daten:     {}", data_dir.display());

    let icon = Icon::from_rgba(tray::make_icon_rgba(), 32, 32).ok();
    let window = WindowBuilder::new()
        .with_title("Maidsync")
        .with_inner_size(LogicalSize::new(1200.0, 780.0))
        .with_min_inner_size(LogicalSize::new(860.0, 560.0))
        .with_visible(!start_minimized)
        .with_window_icon(icon)
        .build(&event_loop)
        .context("failed to create native application window")?;

    let hwnd = window_hwnd(&window);
    apply_titlebar_theme(hwnd, &initial_theme);

    let mut web_context = WebContext::new(Some(data_dir.join("webview2")));
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&url)
        .with_background_color((12, 16, 21, 255))
        .with_devtools(cfg!(debug_assertions))
        .build(&window)
        .context("failed to initialize WebView2")?;

    if !no_tray {
        let tray_proxy = proxy;
        tray::spawn_tray(move |cmd| {
            let ev = match cmd {
                TrayCommand::Show => UserEvent::Show,
                TrayCommand::ToggleOrShow => UserEvent::ToggleOrShow,
                TrayCommand::Quit => UserEvent::Quit,
            };
            let _ = tray_proxy.send_event(ev);
        });
    }

    let lock_path = instance_lock_path(&data_dir);
    let mut quit_requested = false;
    let mut rt = Some(rt);
    let mut _webview = Some(webview);
    let mut _web_context = Some(web_context);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !no_tray && !quit_requested {
                    window.set_visible(false);
                } else {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(UserEvent::Show | UserEvent::ToggleOrShow) => {
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
                tray::show_window(hwnd);
            }
            Event::UserEvent(UserEvent::ThemeChanged(theme)) => {
                apply_titlebar_theme(hwnd, &theme);
            }
            Event::UserEvent(UserEvent::Quit) => {
                quit_requested = true;
                *control_flow = ControlFlow::Exit;
            }
            Event::LoopDestroyed => {
                // Drop WebView before its WebContext and shut down backend services.
                let _ = _webview.take();
                let _ = _web_context.take();
                let _ = std::fs::remove_file(&lock_path);
                let _ = shutdown_tx.send(true);
                ipc_task.abort();
                theme_task.abort();
                monitor_task.abort();
                p2p_task.abort();
                server_task.abort();
                if let Some(rt) = rt.take() {
                    rt.block_on(async {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2),
                            state.endpoint.close(),
                        )
                        .await;
                    });
                }
            }
            _ => {}
        }
    });
}

fn main() {
    let fallback_dir = default_data_dir();
    let (explicit_listen, data_dir, start_minimized, no_tray) = match parse_args() {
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
        if !start_minimized {
            show_fatal_error(&msg, &log_path);
        }
    }));

    if let Err(err) = run_app(explicit_listen, data_dir.clone(), start_minimized, no_tray) {
        let msg = format!("{err:#}");
        let log_path = append_error_log(&data_dir, &msg);
        eprintln!(
            "Fehler beim Starten von Maidsync:\n{msg}\n\nLog: {}",
            log_path.display()
        );
        if !start_minimized {
            show_fatal_error(&msg, &log_path);
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::theme_caption_colorref;

    #[test]
    fn theme_caption_colors_use_bgr_colorref() {
        assert_eq!(theme_caption_colorref("obsidian"), 0x001D_1611);
        assert_eq!(theme_caption_colorref("arctic"), 0x001F_160E);
        assert_eq!(theme_caption_colorref("warm"), 0x0013_1416);
        assert_eq!(theme_caption_colorref("unknown"), 0x001D_1611);
    }
}
