#[cfg(target_os = "windows")]
pub fn spawn_tray(url: String, shutdown_tx: tokio::sync::watch::Sender<bool>) {
    std::thread::spawn(move || {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
        };

        let Ok(icon) = Icon::from_rgba(make_icon_rgba(), 32, 32) else {
            return;
        };
        let menu = Menu::new();
        let open_item = MenuItem::new("Web-UI öffnen", true, None);
        let sep = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new("Beenden", true, None);
        let _ = menu.append(&open_item);
        let _ = menu.append(&sep);
        let _ = menu.append(&quit_item);

        let Ok(_tray) = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Maidsync – P2P Ordnerfreigabe")
            .with_icon(icon)
            .build()
        else {
            return;
        };

        let open_id = open_item.id().clone();
        let quit_id = quit_item.id().clone();

        loop {
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            if let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == open_id {
                    open_url(&url);
                } else if event.id == quit_id {
                    let _ = shutdown_tx.send(true);
                    break;
                }
            }

            if let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    open_url(&url);
                }
            }

            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
}

#[cfg(not(target_os = "windows"))]
pub fn spawn_tray(_url: String, _shutdown_tx: tokio::sync::watch::Sender<bool>) {}

#[cfg(target_os = "windows")]
fn open_url(url: &str) {
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
}

#[cfg(target_os = "windows")]
fn make_icon_rgba() -> Vec<u8> {
    // Minimal crisp 32x32 Maidsync rounded blue icon with white sync bars.
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32i32 {
        for x in 0..32i32 {
            let dx = (x - 15).abs().max(0);
            let dy = (y - 15).abs().max(0);
            let in_box = dx <= 14 && dy <= 14 && !(dx >= 12 && dy >= 12);
            if !in_box {
                continue;
            }
            let idx = ((y * 32 + x) * 4) as usize;
            let bar = (y >= 9 && y <= 12 && x >= 7 && x <= 24)
                || (y >= 19 && y <= 22 && x >= 7 && x <= 24)
                || (x >= 20 && x <= 24 && y >= 7 && y <= 14)
                || (x >= 7 && x <= 11 && y >= 17 && y <= 24);
            if bar {
                rgba[idx] = 240;
                rgba[idx + 1] = 248;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 59;
                rgba[idx + 1] = 158;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = 255;
            }
        }
    }
    rgba
}
