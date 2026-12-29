#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleOrShow,
    Show,
    Quit,
}

#[cfg(target_os = "windows")]
pub fn spawn_tray<F>(on_command: F)
where
    F: Fn(TrayCommand) + Send + Sync + 'static,
{
    use std::sync::Arc;
    let on_command = Arc::new(on_command);

    std::thread::spawn(move || {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, PostQuitMessage, TranslateMessage, MSG,
        };

        let Ok(icon) = Icon::from_rgba(make_icon_rgba(), 32, 32) else {
            return;
        };
        let menu = Menu::new();
        let open_item = MenuItem::new("Maidsync öffnen", true, None);
        let sep = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new("Beenden", true, None);
        let _ = menu.append(&open_item);
        let _ = menu.append(&sep);
        let _ = menu.append(&quit_item);

        let Ok(_tray) = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Maidsync – P2P Ordnerfreigabe")
            .with_icon(icon)
            .build()
        else {
            return;
        };

        let open_id = open_item.id().clone();
        let quit_id = quit_item.id().clone();

        let cb_menu = on_command.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if event.id == open_id {
                cb_menu(TrayCommand::Show);
            } else if event.id == quit_id {
                cb_menu(TrayCommand::Quit);
                unsafe {
                    PostQuitMessage(0);
                }
            }
        })));

        let cb_tray = on_command;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                cb_tray(TrayCommand::ToggleOrShow);
            }
        }));

        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
pub fn spawn_tray<F>(_on_command: F)
where
    F: Fn(TrayCommand) + Send + Sync + 'static,
{
}

#[cfg(target_os = "windows")]
pub fn show_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    unsafe {
        let h = hwnd as HWND;
        ShowWindow(h, SW_SHOW);
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        BringWindowToTop(h);
        SetForegroundWindow(h);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn show_window(_hwnd: isize) {}

#[cfg(target_os = "windows")]
pub fn hide_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn hide_window(_hwnd: isize) {}

#[cfg(target_os = "windows")]
pub fn close_window_for_quit(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PostMessageW, ShowWindow, SW_SHOWNA, WM_CLOSE,
    };
    unsafe {
        let h = hwnd as HWND;
        ShowWindow(h, SW_SHOWNA);
        PostMessageW(h, WM_CLOSE, 0, 0);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn close_window_for_quit(_hwnd: isize) {}

/// Crisp 32x32 Maidsync rounded blue icon with white sync bars.
/// Shared by both the native window icon and the Windows system tray icon.
pub fn make_icon_rgba() -> Vec<u8> {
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
            let bar = ((9..=12).contains(&y) && (7..=24).contains(&x))
                || ((19..=22).contains(&y) && (7..=24).contains(&x))
                || ((20..=24).contains(&x) && (7..=14).contains(&y))
                || ((7..=11).contains(&x) && (17..=24).contains(&y));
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
