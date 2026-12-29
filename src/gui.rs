use crate::actions::{
    add_folder, add_friend, add_group, check_friend_status, create_group_invite, delete_folder,
    delete_friend, delete_group, join_group, update_device_name, update_folder, update_group,
    update_settings, FolderInput, SettingsPatch,
};
use crate::config::{encode_friend_invite, Config};
use crate::explorer::{fmt_bytes, ExplorerState};
use crate::state::{AppState, PeerStatus, TransferRecord};
use crate::theme::{self, Palette};
use crate::tray::{self, TrayCommand};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, ViewportCommand};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    Overview,
    Folders,
    Friends,
    Groups,
    Transfers,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TxFilter {
    All,
    Active,
    Done,
    Failed,
}

#[derive(Clone)]
pub struct UiSnapshot {
    pub config: Config,
    pub device_id: String,
    pub data_dir: String,
    pub invite_code: String,
    pub peer_statuses: HashMap<String, PeerStatus>,
    pub transfers: Vec<TransferRecord>,
}

impl UiSnapshot {
    pub async fn from_state(state: &AppState) -> Self {
        let config = state.config.read().await.clone();
        let peer_statuses = state.get_peer_statuses().await;
        let transfers = state.list_transfers().await;
        let invite_code = encode_friend_invite(&state.device_id, &config.device_name);
        let data_dir = state
            .config_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            config,
            device_id: state.device_id.clone(),
            data_dir,
            invite_code,
            peer_statuses,
            transfers,
        }
    }
}

enum AppMsg {
    Toast { msg: String, is_err: bool },
    CopyCode { code: String, ok_msg: String },
    FolderSaved,
    FolderErr(String),
    FriendSaved,
    FriendErr(String),
    GroupSaved,
    GroupErr(String),
    JoinGroupOk,
    JoinGroupErr(String),
    PickedFolder { target: PickTarget, path: Option<String> },
}

#[derive(Debug, Clone, Copy)]
enum PickTarget {
    FolderModal,
    DefaultDownloadDir,
}

#[derive(Default)]
struct FolderModal {
    open: bool,
    editing_id: Option<String>,
    label: String,
    path: String,
    shared_with: HashSet<String>,
    shared_groups: HashSet<String>,
    allow_upload: bool,
    error: Option<String>,
}

#[derive(Default)]
struct FriendModal {
    open: bool,
    id_or_invite: String,
    name: String,
    error: Option<String>,
}

#[derive(Default)]
struct GroupModal {
    open: bool,
    editing_id: Option<String>,
    name: String,
    members: HashSet<String>,
    error: Option<String>,
}

#[derive(Default)]
struct JoinGroupModal {
    open: bool,
    code: String,
    error: Option<String>,
}

pub struct MaidsyncApp {
    state: Arc<AppState>,
    rt: tokio::runtime::Handle,
    snapshot: Arc<RwLock<UiSnapshot>>,
    tray_rx: mpsc::Receiver<TrayCommand>,
    hwnd: isize,
    really_quit: Arc<AtomicBool>,

    nav: Nav,
    tx_filter: TxFilter,
    known_done_tx_ids: HashSet<String>,
    first_load_done: bool,

    toast: Option<(String, bool, Instant)>,
    msg_tx: mpsc::Sender<AppMsg>,
    msg_rx: mpsc::Receiver<AppMsg>,

    // Settings form buffers
    set_device_name: String,
    set_upload_mb: String,
    set_monitor_interval: u64,
    set_default_dl: String,
    set_default_view: String,
    settings_synced: bool,

    folder_modal: FolderModal,
    friend_modal: FriendModal,
    group_modal: GroupModal,
    join_modal: JoinGroupModal,
    explorer: ExplorerState,
}

impl MaidsyncApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        state: Arc<AppState>,
        rt: tokio::runtime::Handle,
        initial: UiSnapshot,
        tray_rx: mpsc::Receiver<TrayCommand>,
        ctx_slot: Arc<std::sync::Mutex<Option<egui::Context>>>,
        hwnd_slot: Arc<AtomicIsize>,
        really_quit: Arc<AtomicBool>,
    ) -> Self {
        *ctx_slot.lock().unwrap() = Some(cc.egui_ctx.clone());
        let hwnd = extract_hwnd(cc);
        hwnd_slot.store(hwnd, Ordering::SeqCst);
        theme::apply_theme(&cc.egui_ctx, &initial.config.theme);

        let snapshot = Arc::new(RwLock::new(initial.clone()));
        let mut sub = state.subscribe();
        let st_bg = state.clone();
        let snap_bg = snapshot.clone();
        let egui_bg = cc.egui_ctx.clone();
        rt.spawn(async move {
            while let Ok(()) = sub.recv().await {
                let next = UiSnapshot::from_state(&st_bg).await;
                if let Ok(mut guard) = snap_bg.write() {
                    *guard = next;
                }
                egui_bg.request_repaint();
            }
        });

        let (msg_tx, msg_rx) = mpsc::channel();
        let mut app = Self {
            state,
            rt,
            snapshot,
            tray_rx,
            hwnd,
            really_quit,
            nav: Nav::Overview,
            tx_filter: TxFilter::All,
            known_done_tx_ids: HashSet::new(),
            first_load_done: false,
            toast: None,
            msg_tx,
            msg_rx,
            set_device_name: initial.config.device_name.clone(),
            set_upload_mb: (initial.config.upload_limit_kbps / 1024).to_string(),
            set_monitor_interval: initial.config.monitor_interval_secs,
            set_default_dl: initial.config.default_download_dir.clone(),
            set_default_view: initial.config.default_explorer_view.clone(),
            settings_synced: true,
            folder_modal: FolderModal::default(),
            friend_modal: FriendModal::default(),
            group_modal: GroupModal::default(),
            join_modal: JoinGroupModal::default(),
            explorer: ExplorerState::new(),
        };
        for t in &initial.transfers {
            if t.status == "done" {
                app.known_done_tx_ids.insert(t.id.clone());
            }
        }
        app.first_load_done = true;
        app
    }

    fn show_toast(&mut self, msg: String, is_err: bool) {
        self.toast = Some((msg, is_err, Instant::now() + Duration::from_secs(4)));
    }

    fn handle_tray_commands(&mut self, ctx: &egui::Context) {
        while let Ok(cmd) = self.tray_rx.try_recv() {
            match cmd {
                TrayCommand::Show | TrayCommand::ToggleOrShow => {
                    tray::show_window(self.hwnd);
                    ctx.request_repaint();
                }
                TrayCommand::Quit => {
                    self.really_quit.store(true, Ordering::SeqCst);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn poll_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                AppMsg::Toast { msg, is_err } => self.show_toast(msg, is_err),
                AppMsg::CopyCode { code, ok_msg } => {
                    ctx.copy_text(code);
                    self.show_toast(ok_msg, false);
                }
                AppMsg::FolderSaved => {
                    self.folder_modal.open = false;
                    self.show_toast("Ordner gespeichert.".into(), false);
                }
                AppMsg::FolderErr(e) => self.folder_modal.error = Some(e),
                AppMsg::FriendSaved => {
                    self.friend_modal.open = false;
                    self.show_toast("Freund hinzugefügt.".into(), false);
                }
                AppMsg::FriendErr(e) => self.friend_modal.error = Some(e),
                AppMsg::GroupSaved => {
                    self.group_modal.open = false;
                    self.show_toast("Gruppe gespeichert.".into(), false);
                }
                AppMsg::GroupErr(e) => self.group_modal.error = Some(e),
                AppMsg::JoinGroupOk => {
                    self.join_modal.open = false;
                    self.show_toast(
                        "Gruppe beigetreten — Mitglieder wurden als Freunde ergänzt.".into(),
                        false,
                    );
                }
                AppMsg::JoinGroupErr(e) => self.join_modal.error = Some(e),
                AppMsg::PickedFolder { target, path } => {
                    if let Some(p) = path {
                        match target {
                            PickTarget::FolderModal => self.folder_modal.path = p,
                            PickTarget::DefaultDownloadDir => self.set_default_dl = p,
                        }
                    }
                }
            }
        }
    }

    fn open_folder_modal(&mut self, snap: &UiSnapshot, editing_id: Option<String>) {
        self.folder_modal = FolderModal::default();
        self.folder_modal.open = true;
        if let Some(id) = editing_id {
            if let Some(f) = snap.config.folders.iter().find(|f| f.id == id) {
                self.folder_modal.editing_id = Some(f.id.clone());
                self.folder_modal.label = f.label.clone();
                self.folder_modal.path = f.path.clone();
                self.folder_modal.shared_with = f.shared_with.iter().cloned().collect();
                self.folder_modal.shared_groups = f.shared_groups.iter().cloned().collect();
                self.folder_modal.allow_upload = f.allow_upload;
            }
        }
    }

    fn open_group_modal(&mut self, snap: &UiSnapshot, editing_id: Option<String>) {
        self.group_modal = GroupModal::default();
        self.group_modal.open = true;
        if let Some(id) = editing_id {
            if let Some(g) = snap.config.groups.iter().find(|g| g.id == id) {
                self.group_modal.editing_id = Some(g.id.clone());
                self.group_modal.name = g.name.clone();
                self.group_modal.members = g.members.iter().cloned().collect();
            }
        }
    }

    fn save_settings_patch(&self, ctx: &egui::Context, patch: SettingsPatch, ok_msg: &str) {
        let st = self.state.clone();
        let tx = self.msg_tx.clone();
        let ctx = ctx.clone();
        let ok = ok_msg.to_string();
        self.rt.spawn(async move {
            match update_settings(&st, patch).await {
                Ok(_) => {
                    let _ = tx.send(AppMsg::Toast {
                        msg: ok,
                        is_err: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::Toast {
                        msg: e.to_string(),
                        is_err: true,
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    fn pick_folder_async(&self, ctx: &egui::Context, target: PickTarget) {
        let tx = self.msg_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let path = rfd::FileDialog::new()
                .pick_folder()
                .map(|p| p.to_string_lossy().into_owned());
            let _ = tx.send(AppMsg::PickedFolder { target, path });
            ctx.request_repaint();
        });
    }
}

impl eframe::App for MaidsyncApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray_commands(ctx);
        self.poll_messages(ctx);

        // Close button / Alt+F4 hides window to tray instead of quitting.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.really_quit.load(Ordering::SeqCst)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            tray::hide_window(self.hwnd);
            return;
        }

        let snap = self.snapshot.read().unwrap().clone();
        let p = theme::apply_theme(ctx, &snap.config.theme);
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        // Optional beep when a transfer newly completes
        if self.first_load_done {
            for t in &snap.transfers {
                if t.status == "done" && self.known_done_tx_ids.insert(t.id.clone())
                    && snap.config.notify_transfers
                {
                    play_done_beep();
                }
            }
        }

        // Poll explorer background messages
        let mut pending_toast: Option<(String, bool)> = None;
        self.explorer.poll(&self.state, &self.rt, ctx, &mut |msg, is_err| {
            pending_toast = Some((msg, is_err));
        });
        if let Some((m, e)) = pending_toast {
            self.show_toast(m, e);
        }

        if !self.settings_synced {
            self.set_device_name = snap.config.device_name.clone();
            self.set_upload_mb = (snap.config.upload_limit_kbps / 1024).to_string();
            self.set_monitor_interval = snap.config.monitor_interval_secs;
            self.set_default_dl = snap.config.default_download_dir.clone();
            self.set_default_view = snap.config.default_explorer_view.clone();
            self.settings_synced = true;
        }

        let active_tx_count = snap
            .transfers
            .iter()
            .filter(|t| t.status == "active")
            .count();
        let online_count = snap
            .config
            .friends
            .iter()
            .filter(|f| snap.peer_statuses.get(&f.device_id).is_some_and(|s| s.online))
            .count();

        // Custom native-style Windows title bar (replaces OS title bar)
        self.render_custom_titlebar(ctx, p, is_maximized, online_count, snap.config.friends.len());

        // Sidebar
        egui::SidePanel::left("maidsync_sidebar")
            .resizable(false)
            .exact_width(220.0)
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(egui::Margin::symmetric(12, 12)),
            )
            .show(ctx, |ui| {
                let nav_items: [(Nav, &str, Option<usize>); 6] = [
                    (Nav::Overview, "Übersicht", None),
                    (Nav::Folders, "Meine Ordner", Some(snap.config.folders.len())),
                    (Nav::Friends, "Freunde", Some(snap.config.friends.len())),
                    (Nav::Groups, "Gruppen", Some(snap.config.groups.len())),
                    (
                        Nav::Transfers,
                        "Übertragungen",
                        Some(if active_tx_count > 0 {
                            active_tx_count
                        } else {
                            snap.transfers.len()
                        }),
                    ),
                    (Nav::Settings, "Einstellungen", None),
                ];

                for (target, label, count) in nav_items {
                    let active = self.nav == target;
                    let fill = if active {
                        p.accent_soft
                    } else {
                        Color32::TRANSPARENT
                    };
                    let text_col = if active { p.text } else { p.muted };
                    let resp = egui::Frame::new()
                        .fill(fill)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(label).color(text_col).size(13.5));
                                if let Some(n) = count {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let badge_fg = if active { p.accent } else { p.muted };
                                            let badge_bg = if active { p.bg } else { p.panel2 };
                                            theme::chip(
                                                ui,
                                                &n.to_string(),
                                                badge_fg,
                                                badge_bg,
                                                Color32::TRANSPARENT,
                                            );
                                        },
                                    );
                                }
                            });
                        })
                        .response;
                    let btn = ui.interact(
                        resp.rect,
                        ui.id().with(("nav", label)),
                        egui::Sense::click(),
                    );
                    if btn.clicked() {
                        self.nav = target;
                    }
                    ui.add_space(2.0);
                }

                // Footer pinned at bottom
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if ui
                        .add_sized(
                            [ui.available_width(), 34.0],
                            theme::primary_button(p, "Einladungs-Code kopieren"),
                        )
                        .clicked()
                    {
                        ctx.copy_text(snap.invite_code.clone());
                        self.show_toast("Einladungs-Code kopiert.".into(), false);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        theme::status_dot(ui, p.ok, 8.0);
                        ui.label(RichText::new("P2P aktiv").small().color(p.muted));
                    });
                    ui.label(RichText::new(&snap.config.device_name).strong().small());
                    ui.separator();
                });
            });

        // Topbar
        egui::TopBottomPanel::top("maidsync_topbar")
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(egui::Margin::symmetric(20, 12)),
            )
            .show(ctx, |ui| {
                let (title, sub) = match self.nav {
                    Nav::Overview => ("Übersicht", "P2P-Ordnerfreigabe auf Abruf"),
                    Nav::Folders => ("Meine Ordner", "Freigaben & Upload-Rechte verwalten"),
                    Nav::Friends => ("Freunde", "Verbundene Geräte & Live-Status"),
                    Nav::Groups => ("Gruppen", "Ordner für mehrere Freunde gleichzeitig teilen"),
                    Nav::Transfers => (
                        "Übertragungen",
                        "Uploads & Downloads mit Resume & SHA-256",
                    ),
                    Nav::Settings => (
                        "Einstellungen",
                        "Design, Gaming-Modus, Downloads & System",
                    ),
                };

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(title).strong().size(17.0));
                        ui.label(RichText::new(sub).small().color(p.muted));
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary_button(p, "+ Freund")).clicked() {
                            self.friend_modal = FriendModal {
                                open: true,
                                ..Default::default()
                            };
                        }
                        if ui.button("+ Ordner").clicked() {
                            self.open_folder_modal(&snap, None);
                        }

                        let current_limit = snap.config.upload_limit_kbps;
                        let opts: [(u64, &str); 6] = [
                            (0, "Unbegrenzt"),
                            (1024, "1 MB/s"),
                            (2048, "2 MB/s"),
                            (5120, "5 MB/s"),
                            (10240, "10 MB/s"),
                            (25600, "25 MB/s"),
                        ];
                        let selected_text = opts
                            .iter()
                            .find(|(k, _)| *k == current_limit)
                            .map(|(_, l)| (*l).to_string())
                            .unwrap_or_else(|| format!("{} MB/s", current_limit / 1024));
                        egui::ComboBox::from_id_salt("topbar_upload_limit")
                            .selected_text(selected_text)
                            .show_ui(ui, |ui| {
                                for (kbps, label) in opts {
                                    if ui.selectable_label(current_limit == kbps, label).clicked() {
                                        let msg = if kbps == 0 {
                                            "Upload-Limit deaktiviert.".to_string()
                                        } else {
                                            format!("Upload-Limit aktiv: {label}")
                                        };
                                        self.save_settings_patch(
                                            ctx,
                                            SettingsPatch {
                                                upload_limit_kbps: Some(kbps),
                                                ..Default::default()
                                            },
                                            &msg,
                                        );
                                    }
                                }
                            });
                        ui.label(RichText::new("Upload-Limit").small().color(p.muted));
                    });
                });
            });

        // Main Workspace
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(22, 18)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("main_workspace")
                    .show(ui, |ui| match self.nav {
                        Nav::Overview => self.view_overview(ui, ctx, p, &snap, active_tx_count),
                        Nav::Folders => self.view_folders(ui, ctx, p, &snap),
                        Nav::Friends => self.view_friends(ui, ctx, p, &snap),
                        Nav::Groups => self.view_groups(ui, ctx, p, &snap),
                        Nav::Transfers => self.view_transfers(ui, ctx, p, &snap),
                        Nav::Settings => self.view_settings(ui, ctx, p, &snap),
                    });
            });

        // Modals
        self.show_folder_modal(ctx, p, &snap);
        self.show_friend_modal(ctx, p);
        self.show_group_modal(ctx, p, &snap);
        self.show_join_group_modal(ctx, p);

        // Explorer + Preview
        let mut exp_toast: Option<(String, bool)> = None;
        self.explorer
            .show(ctx, p, &self.state, &self.rt, &snap.peer_statuses, &mut |m, e| {
                exp_toast = Some((m, e));
            });
        if let Some((m, e)) = exp_toast {
            self.show_toast(m, e);
        }

        // Toast notification (bottom-right)
        if let Some((msg, is_err, until)) = &self.toast {
            let now = Instant::now();
            if now >= *until {
                self.toast = None;
            } else {
                let rem = *until - now;
                ctx.request_repaint_after(rem);
                let border = if *is_err { p.err } else { p.accent };
                egui::Area::new(egui::Id::new("maidsync_toast"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        egui::Frame::new()
                            .fill(p.panel2)
                            .stroke(Stroke::new(1.0_f32, border))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(egui::Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.label(RichText::new(msg).color(p.text).size(13.0));
                            });
                    });
            }
        }

        // Borderless window resize handles + crisp 1px outer border when not maximized
        if !is_maximized {
            handle_borderless_resize(ctx);
            let screen = ctx.screen_rect();
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("maidsync_outer_border"),
            ))
            .rect_stroke(
                screen,
                CornerRadius::ZERO,
                Stroke::new(1.0_f32, p.border),
                egui::StrokeKind::Inside,
            );
        }
    }
}

impl MaidsyncApp {
    fn render_custom_titlebar(
        &mut self,
        ctx: &egui::Context,
        p: Palette,
        is_maximized: bool,
        online_count: usize,
        total_friends: usize,
    ) {
        let bar_h = 36.0;
        let btn_w = 44.0;
        egui::TopBottomPanel::top("maidsync_titlebar")
            .exact_height(bar_h)
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| {
                let full_rect = ui.max_rect();
                // Subtle bottom divider
                ui.painter().line_segment(
                    [full_rect.left_bottom(), full_rect.right_bottom()],
                    Stroke::new(1.0_f32, p.border),
                );

                // Right-aligned window control rects
                let close_rect = egui::Rect::from_min_size(
                    egui::pos2(full_rect.right() - btn_w, full_rect.top()),
                    egui::vec2(btn_w, bar_h - 1.0),
                );
                let max_rect = egui::Rect::from_min_size(
                    egui::pos2(full_rect.right() - btn_w * 2.0, full_rect.top()),
                    egui::vec2(btn_w, bar_h - 1.0),
                );
                let min_rect = egui::Rect::from_min_size(
                    egui::pos2(full_rect.right() - btn_w * 3.0, full_rect.top()),
                    egui::vec2(btn_w, bar_h - 1.0),
                );

                // Draggable title region (leave 4px top/left border for resize when not maximized)
                let edge = if is_maximized { 0.0 } else { 4.0 };
                let drag_rect = egui::Rect::from_min_max(
                    egui::pos2(full_rect.left() + edge, full_rect.top() + edge),
                    egui::pos2(min_rect.left(), full_rect.bottom()),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    ui.id().with("titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if drag_resp.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                }

                // Left brand & live status painted cleanly inside drag_rect
                let mut left_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(drag_rect.shrink2(egui::vec2(12.0, 0.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                left_ui.horizontal(|ui| {
                    let (badge_rect, _) =
                        ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(5), p.accent);
                    ui.painter().text(
                        badge_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "M",
                        egui::FontId::proportional(12.0),
                        p.accent_ink,
                    );
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(RichText::new("Maid").strong().size(13.5).color(p.text));
                        ui.label(RichText::new("sync").strong().size(13.5).color(p.accent));
                    });
                    ui.label(
                        RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .size(11.0)
                            .color(p.muted),
                    );
                    ui.add_space(8.0);
                    theme::status_dot(ui, p.ok, 7.0);
                    let status_lbl = if total_friends > 0 {
                        format!("P2P aktiv · {online_count}/{total_friends} online")
                    } else {
                        "P2P aktiv".to_string()
                    };
                    ui.label(RichText::new(status_lbl).size(11.5).color(p.muted));
                });

                // Minimize button
                let min_resp = ui
                    .interact(min_rect, ui.id().with("tb_min"), egui::Sense::click())
                    .on_hover_text("Minimieren");
                if min_resp.hovered() {
                    ui.painter().rect_filled(min_rect, CornerRadius::ZERO, p.panel2);
                }
                let mc = min_rect.center();
                let min_col = if min_resp.hovered() { p.text } else { p.muted };
                ui.painter().line_segment(
                    [egui::pos2(mc.x - 5.0, mc.y), egui::pos2(mc.x + 5.0, mc.y)],
                    Stroke::new(1.3_f32, min_col),
                );
                if min_resp.clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }

                // Maximize / Restore button
                let max_resp = ui
                    .interact(max_rect, ui.id().with("tb_max"), egui::Sense::click())
                    .on_hover_text(if is_maximized {
                        "Verkleinern"
                    } else {
                        "Maximieren"
                    });
                if max_resp.hovered() {
                    ui.painter().rect_filled(max_rect, CornerRadius::ZERO, p.panel2);
                }
                let xc = max_rect.center();
                let max_col = if max_resp.hovered() { p.text } else { p.muted };
                if is_maximized {
                    let back = egui::Rect::from_center_size(
                        egui::pos2(xc.x + 1.5, xc.y - 1.5),
                        egui::vec2(7.5, 7.5),
                    );
                    let front = egui::Rect::from_center_size(
                        egui::pos2(xc.x - 1.5, xc.y + 1.5),
                        egui::vec2(7.5, 7.5),
                    );
                    ui.painter().rect_stroke(
                        back,
                        CornerRadius::ZERO,
                        Stroke::new(1.2_f32, max_col),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().rect_filled(
                        front,
                        CornerRadius::ZERO,
                        if max_resp.hovered() { p.panel2 } else { p.sidebar },
                    );
                    ui.painter().rect_stroke(
                        front,
                        CornerRadius::ZERO,
                        Stroke::new(1.2_f32, max_col),
                        egui::StrokeKind::Inside,
                    );
                } else {
                    let box_r = egui::Rect::from_center_size(xc, egui::vec2(9.0, 9.0));
                    ui.painter().rect_stroke(
                        box_r,
                        CornerRadius::ZERO,
                        Stroke::new(1.2_f32, max_col),
                        egui::StrokeKind::Inside,
                    );
                }
                if max_resp.clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                }

                // Close (hide to tray) button
                let close_resp = ui
                    .interact(close_rect, ui.id().with("tb_close"), egui::Sense::click())
                    .on_hover_text("In den Infobereich minimieren");
                if close_resp.hovered() {
                    ui.painter().rect_filled(
                        close_rect,
                        CornerRadius::ZERO,
                        Color32::from_rgb(0xd9, 0x3b, 0x3b),
                    );
                }
                let cc = close_rect.center();
                let close_col = if close_resp.hovered() {
                    Color32::WHITE
                } else {
                    p.muted
                };
                ui.painter().line_segment(
                    [egui::pos2(cc.x - 4.5, cc.y - 4.5), egui::pos2(cc.x + 4.5, cc.y + 4.5)],
                    Stroke::new(1.3_f32, close_col),
                );
                ui.painter().line_segment(
                    [egui::pos2(cc.x + 4.5, cc.y - 4.5), egui::pos2(cc.x - 4.5, cc.y + 4.5)],
                    Stroke::new(1.3_f32, close_col),
                );
                if close_resp.clicked() {
                    tray::hide_window(self.hwnd);
                }
            });
    }
    fn view_overview(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: Palette,
        snap: &UiSnapshot,
        active_tx_count: usize,
    ) {
        let online_count = snap
            .config
            .friends
            .iter()
            .filter(|f| snap.peer_statuses.get(&f.device_id).is_some_and(|s| s.online))
            .count();

        // 4 Stat cards
        ui.columns(4, |cols| {
            stat_card(&mut cols[0], p, "Freigegebene Ordner", &snap.config.folders.len().to_string(), p.text);
            stat_card(
                &mut cols[1],
                p,
                "Freunde online",
                &format!("{online_count} / {}", snap.config.friends.len()),
                if online_count > 0 { p.ok } else { p.text },
            );
            stat_card(&mut cols[2], p, "Gruppen", &snap.config.groups.len().to_string(), p.text);
            stat_card(
                &mut cols[3],
                p,
                "Aktive Transfers",
                &active_tx_count.to_string(),
                if active_tx_count > 0 { p.accent } else { p.text },
            );
        });

        ui.add_space(12.0);

        // Quick actions
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Schnellaktionen").strong().size(14.5));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::primary_button(p, "+ Ordner freigeben")).clicked() {
                    self.open_folder_modal(snap, None);
                }
                if ui.button("+ Freund hinzufügen").clicked() {
                    self.friend_modal = FriendModal {
                        open: true,
                        ..Default::default()
                    };
                }
                if ui.button("+ Gruppe erstellen").clicked() {
                    self.open_group_modal(snap, None);
                }
                if ui.button("Gruppe per Code beitreten").clicked() {
                    self.join_modal = JoinGroupModal {
                        open: true,
                        ..Default::default()
                    };
                }
                if ui.button("Einladungs-Code kopieren").clicked() {
                    ctx.copy_text(snap.invite_code.clone());
                    self.show_toast("Einladungs-Code kopiert.".into(), false);
                }
            });
        });

        ui.add_space(12.0);

        // 2-column dashboard
        ui.columns(2, |cols| {
            theme::card_frame(p).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Freunde").strong().size(14.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.link("Alle anzeigen →").clicked() {
                            self.nav = Nav::Friends;
                        }
                    });
                });
                ui.add_space(6.0);
                if snap.config.friends.is_empty() {
                    ui.label(RichText::new("Noch keine Freunde hinzugefügt.").small().color(p.muted));
                } else {
                    for fr in snap.config.friends.iter().take(5) {
                        let dot_col = match snap.peer_statuses.get(&fr.device_id) {
                            Some(s) if s.online => p.ok,
                            Some(_) => p.err,
                            None => p.muted,
                        };
                        theme::compact_card_frame(p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                theme::status_dot(ui, dot_col, 8.0);
                                ui.label(RichText::new(&fr.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.button("Explorer").clicked() {
                                        self.explorer.open_for_peers(
                                            &self.state,
                                            &self.rt,
                                            ctx,
                                            format!("Explorer – {}", fr.name),
                                            vec![(fr.device_id.clone(), fr.name.clone())],
                                            &snap.config.default_explorer_view,
                                            &snap.config.default_download_dir,
                                        );
                                    }
                                });
                            });
                        });
                        ui.add_space(6.0);
                    }
                }
            });

            theme::card_frame(p).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Letzte Übertragungen").strong().size(14.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.link("Alle anzeigen →").clicked() {
                            self.nav = Nav::Transfers;
                        }
                    });
                });
                ui.add_space(6.0);
                if snap.transfers.is_empty() {
                    ui.label(RichText::new("Noch keine Übertragungen.").small().color(p.muted));
                } else {
                    for t in snap.transfers.iter().take(4) {
                        self.render_transfer_card(ui, p, t, true);
                        ui.add_space(6.0);
                    }
                }
            });
        });
    }

    fn view_folders(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: Palette,
        snap: &UiSnapshot,
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Meine freigegebenen Ordner").strong().size(14.5));
                ui.label(
                    RichText::new("Dateien werden erst gesendet, wenn ein Freund sie aktiv herunterlädt.")
                        .small()
                        .color(p.muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(theme::primary_button(p, "+ Ordner freigeben")).clicked() {
                    self.open_folder_modal(snap, None);
                }
            });
        });
        ui.add_space(10.0);

        if snap.config.folders.is_empty() {
            empty_box(ui, p, "Noch keine Ordner freigegeben. Klicke auf „+ Ordner freigeben“.");
            return;
        }

        for f in &snap.config.folders {
            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&f.label).strong().size(14.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if f.allow_upload {
                            theme::chip(ui, "Download + Upload", p.accent, p.accent_soft, p.accent);
                        } else {
                            theme::chip(ui, "Nur-Lesen", p.muted, p.panel2, p.border);
                        }
                    });
                });
                ui.label(RichText::new(&f.path).monospace().small().color(p.muted));
                ui.horizontal_wrapped(|ui| {
                    let mut any = false;
                    for id in &f.shared_with {
                        any = true;
                        let name = snap
                            .config
                            .friends
                            .iter()
                            .find(|fr| &fr.device_id == id)
                            .map(|fr| fr.name.as_str())
                            .unwrap_or("Freund");
                        theme::chip(ui, name, p.text, p.panel2, p.border);
                    }
                    for gid in &f.shared_groups {
                        any = true;
                        let name = snap
                            .config
                            .groups
                            .iter()
                            .find(|g| &g.id == gid)
                            .map(|g| format!("Gruppe: {}", g.name))
                            .unwrap_or_else(|| "Gruppe".into());
                        theme::chip(ui, &name, p.accent, p.accent_soft, p.accent);
                    }
                    if !any {
                        ui.label(RichText::new("Für niemand freigegeben").small().color(p.muted));
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Bearbeiten").clicked() {
                        self.open_folder_modal(snap, Some(f.id.clone()));
                    }
                    if ui.add(theme::danger_button(p, "Entfernen")).clicked() {
                        let st = self.state.clone();
                        let id = f.id.clone();
                        let tx = self.msg_tx.clone();
                        let ctx = ctx.clone();
                        self.rt.spawn(async move {
                            if let Err(e) = delete_folder(&st, &id).await {
                                let _ = tx.send(AppMsg::Toast {
                                    msg: e.to_string(),
                                    is_err: true,
                                });
                            }
                            ctx.request_repaint();
                        });
                    }
                });
            });
            ui.add_space(8.0);
        }
    }

    fn view_friends(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: Palette,
        snap: &UiSnapshot,
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Freunde & Geräte").strong().size(14.5));
                ui.label(
                    RichText::new("Füge Freunde per Einladungs-Code (MS1:…) oder Geräte-ID hinzu.")
                        .small()
                        .color(p.muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(theme::primary_button(p, "+ Freund hinzufügen")).clicked() {
                    self.friend_modal = FriendModal {
                        open: true,
                        ..Default::default()
                    };
                }
            });
        });
        ui.add_space(10.0);

        if snap.config.friends.is_empty() {
            empty_box(
                ui,
                p,
                "Noch keine Freunde hinzugefügt. Tauscht eure Einladungs-Codes (MS1:…) aus.",
            );
            return;
        }

        for fr in &snap.config.friends {
            let st_info = snap.peer_statuses.get(&fr.device_id);
            let dot_col = match st_info {
                Some(s) if s.online => p.ok,
                Some(_) => p.err,
                None => p.muted,
            };
            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme::status_dot(ui, dot_col, 9.0);
                    ui.label(RichText::new(&fr.name).strong().size(14.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match st_info {
                            None => theme::chip(ui, "Prüfe…", p.muted, p.panel2, p.border),
                            Some(s) if s.online => theme::chip(ui, "Online", p.ok, p.ok_soft, p.ok),
                            Some(_) => theme::chip(ui, "Offline", p.err, p.err_soft, p.err),
                        }
                    });
                });
                ui.label(RichText::new(&fr.device_id).monospace().small().color(p.muted));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(theme::primary_button(p, "Explorer öffnen")).clicked() {
                        self.explorer.open_for_peers(
                            &self.state,
                            &self.rt,
                            ctx,
                            format!("Explorer – {}", fr.name),
                            vec![(fr.device_id.clone(), fr.name.clone())],
                            &snap.config.default_explorer_view,
                            &snap.config.default_download_dir,
                        );
                    }
                    if ui.button("Prüfen").clicked() {
                        let st = self.state.clone();
                        let id = fr.device_id.clone();
                        let tx = self.msg_tx.clone();
                        let ctx = ctx.clone();
                        self.show_toast("Prüfe Verbindung…".into(), false);
                        self.rt.spawn(async move {
                            let res = check_friend_status(&st, &id).await;
                            let msg = if res.online {
                                format!(
                                    "Online: {}",
                                    res.device_name.unwrap_or_else(|| "Erreichbar".into())
                                )
                            } else {
                                format!(
                                    "Offline: {}",
                                    res.error.unwrap_or_else(|| "nicht erreichbar".into())
                                )
                            };
                            let _ = tx.send(AppMsg::Toast {
                                msg,
                                is_err: !res.online,
                            });
                            ctx.request_repaint();
                        });
                    }
                    if ui.add(theme::danger_button(p, "Entfernen")).clicked() {
                        let st = self.state.clone();
                        let id = fr.device_id.clone();
                        let tx = self.msg_tx.clone();
                        let ctx = ctx.clone();
                        self.rt.spawn(async move {
                            if let Err(e) = delete_friend(&st, &id).await {
                                let _ = tx.send(AppMsg::Toast {
                                    msg: e.to_string(),
                                    is_err: true,
                                });
                            }
                            ctx.request_repaint();
                        });
                    }
                });
            });
            ui.add_space(8.0);
        }
    }

    fn view_groups(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: Palette,
        snap: &UiSnapshot,
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Gruppen").strong().size(14.5));
                ui.label(
                    RichText::new("Gib Ordner für mehrere Freunde gleichzeitig frei und durchsuche alle im Gruppen-Explorer.")
                        .small()
                        .color(p.muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(theme::primary_button(p, "+ Gruppe erstellen")).clicked() {
                    self.open_group_modal(snap, None);
                }
                if ui.button("Per Code beitreten").clicked() {
                    self.join_modal = JoinGroupModal {
                        open: true,
                        ..Default::default()
                    };
                }
            });
        });
        ui.add_space(10.0);

        if snap.config.groups.is_empty() {
            empty_box(
                ui,
                p,
                "Noch keine Gruppen. Erstelle eine Gruppe oder tritt über einen MSG1:-Code bei.",
            );
            return;
        }

        for g in &snap.config.groups {
            theme::card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&g.name).strong().size(14.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::chip(
                            ui,
                            &format!("{} Mitglieder", g.members.len()),
                            p.muted,
                            p.panel2,
                            p.border,
                        );
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    if g.members.is_empty() {
                        ui.label(
                            RichText::new("Noch keine weiteren Mitglieder")
                                .small()
                                .color(p.muted),
                        );
                    } else {
                        for id in &g.members {
                            let name = snap
                                .config
                                .friends
                                .iter()
                                .find(|f| &f.device_id == id)
                                .map(|f| f.name.clone())
                                .unwrap_or_else(|| id.chars().take(10).collect());
                            theme::chip(ui, &name, p.text, p.panel2, p.border);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(theme::primary_button(p, "Gruppen-Explorer")).clicked() {
                        let peers: Vec<(String, String)> = g
                            .members
                            .iter()
                            .map(|mid| {
                                let name = snap
                                    .config
                                    .friends
                                    .iter()
                                    .find(|f| &f.device_id == mid)
                                    .map(|f| f.name.clone())
                                    .unwrap_or_else(|| mid.chars().take(10).collect());
                                (mid.clone(), name)
                            })
                            .collect();
                        if peers.is_empty() {
                            self.show_toast(
                                "Diese Gruppe hat noch keine anderen Mitglieder.".into(),
                                true,
                            );
                        } else {
                            self.explorer.open_for_peers(
                                &self.state,
                                &self.rt,
                                ctx,
                                format!("Gruppen-Explorer – {}", g.name),
                                peers,
                                &snap.config.default_explorer_view,
                                &snap.config.default_download_dir,
                            );
                        }
                    }
                    if ui.button("Code kopieren").clicked() {
                        let st = self.state.clone();
                        let id = g.id.clone();
                        let tx = self.msg_tx.clone();
                        let ctx = ctx.clone();
                        self.rt.spawn(async move {
                            match create_group_invite(&st, &id).await {
                                Ok(code) => {
                                    let _ = tx.send(AppMsg::CopyCode {
                                        code,
                                        ok_msg: "Gruppen-Code kopiert.".into(),
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(AppMsg::Toast {
                                        msg: e.to_string(),
                                        is_err: true,
                                    });
                                }
                            }
                            ctx.request_repaint();
                        });
                    }
                    if ui.button("Bearbeiten").clicked() {
                        self.open_group_modal(snap, Some(g.id.clone()));
                    }
                    if ui.add(theme::danger_button(p, "Löschen")).clicked() {
                        let st = self.state.clone();
                        let id = g.id.clone();
                        let tx = self.msg_tx.clone();
                        let ctx = ctx.clone();
                        self.rt.spawn(async move {
                            if let Err(e) = delete_group(&st, &id).await {
                                let _ = tx.send(AppMsg::Toast {
                                    msg: e.to_string(),
                                    is_err: true,
                                });
                            }
                            ctx.request_repaint();
                        });
                    }
                });
            });
            ui.add_space(8.0);
        }
    }

    fn view_transfers(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        p: Palette,
        snap: &UiSnapshot,
    ) {
        ui.horizontal(|ui| {
            for (f, label) in [
                (TxFilter::All, "Alle"),
                (TxFilter::Active, "Aktiv"),
                (TxFilter::Done, "Fertig"),
                (TxFilter::Failed, "Fehler / Abgebrochen"),
            ] {
                if ui.selectable_label(self.tx_filter == f, label).clicked() {
                    self.tx_filter = f;
                }
            }
        });
        ui.add_space(10.0);

        let filtered: Vec<&TransferRecord> = snap
            .transfers
            .iter()
            .filter(|t| match self.tx_filter {
                TxFilter::All => true,
                TxFilter::Active => t.status == "active",
                TxFilter::Done => t.status == "done",
                TxFilter::Failed => t.status == "failed" || t.status == "cancelled",
            })
            .collect();

        if filtered.is_empty() {
            empty_box(ui, p, "Keine Übertragungen in dieser Ansicht.");
            return;
        }
        for t in filtered {
            self.render_transfer_card(ui, p, t, false);
            ui.add_space(8.0);
        }
    }

    fn render_transfer_card(
        &self,
        ui: &mut egui::Ui,
        p: Palette,
        t: &TransferRecord,
        compact: bool,
    ) {
        let frac = if t.bytes_total > 0 {
            (t.bytes_done as f32 / t.bytes_total as f32).clamp(0.0, 1.0)
        } else if t.status == "done" {
            1.0
        } else {
            0.0
        };
        let dir = if t.direction == "upload" {
            "↑ Upload an"
        } else {
            "↓ Download von"
        };
        let status = match t.status.as_str() {
            "active" => "Läuft",
            "done" => "Fertig",
            "failed" => "Fehler",
            "cancelled" => "Abgebrochen",
            other => other,
        };
        let fill_col = match t.status.as_str() {
            "done" => p.ok,
            "failed" | "cancelled" => p.err,
            _ => p.accent,
        };

        let frame = if compact {
            theme::compact_card_frame(p)
        } else {
            theme::card_frame(p)
        };
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{dir} {}: {}", t.peer_name, t.file_name))
                                .strong(),
                        );
                        if t.sha256.is_some() {
                            theme::chip(ui, "SHA-256 ✓", p.ok, p.ok_soft, p.ok);
                        }
                    });
                    let mut meta = format!(
                        "{status} · {} / {}",
                        fmt_bytes(t.bytes_done),
                        fmt_bytes(t.bytes_total)
                    );
                    if t.status == "active" && t.speed_bps > 0 {
                        meta.push_str(&format!(" · {}/s", fmt_bytes(t.speed_bps)));
                    }
                    if let Some(err) = &t.error {
                        meta.push_str(&format!(" · {err}"));
                    }
                    ui.label(RichText::new(meta).small().color(p.muted));
                });
                if t.status == "active" {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::danger_button(p, "Abbrechen")).clicked() {
                            let st = self.state.clone();
                            let id = t.id.clone();
                            self.rt.spawn(async move {
                                let _ = st.cancel_transfer(&id).await;
                            });
                        }
                    });
                }
            });
            ui.add_space(4.0);
            let bar = egui::ProgressBar::new(frac)
                .desired_height(7.0)
                .fill(fill_col)
                .corner_radius(CornerRadius::same(99));
            ui.add(bar);
        });
    }

    fn view_settings(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: Palette,
        snap: &UiSnapshot,
    ) {
        ui.columns(2, |cols| {
            // Identity
            theme::card_frame(p).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Gerät & Identität").strong().size(14.5));
                ui.label(RichText::new("So sehen dich deine Freunde in Maidsync.").small().color(p.muted));
                ui.add_space(8.0);
                ui.label(RichText::new("Gerätename").small().color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.set_device_name).desired_width(220.0));
                    if ui.add(theme::primary_button(p, "Speichern")).clicked() {
                        let st = self.state.clone();
                        let name = self.set_device_name.clone();
                        let tx = self.msg_tx.clone();
                        let ctx = ctx.clone();
                        self.rt.spawn(async move {
                            match update_device_name(&st, &name).await {
                                Ok(_) => {
                                    let _ = tx.send(AppMsg::Toast {
                                        msg: "Gerätename gespeichert.".into(),
                                        is_err: false,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(AppMsg::Toast {
                                        msg: e.to_string(),
                                        is_err: true,
                                    });
                                }
                            }
                            ctx.request_repaint();
                        });
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Einladungs-Code (Name + ID in einem Code)").small().color(p.muted));
                ui.horizontal(|ui| {
                    let mut inv = snap.invite_code.clone();
                    ui.add(egui::TextEdit::singleline(&mut inv).font(egui::TextStyle::Monospace).desired_width(220.0));
                    if ui.button("Kopieren").clicked() {
                        ctx.copy_text(snap.invite_code.clone());
                        self.show_toast("Einladungs-Code kopiert.".into(), false);
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Geräte-ID").small().color(p.muted));
                ui.horizontal(|ui| {
                    let mut id = snap.device_id.clone();
                    ui.add(egui::TextEdit::singleline(&mut id).font(egui::TextStyle::Monospace).desired_width(220.0));
                    if ui.button("Kopieren").clicked() {
                        ctx.copy_text(snap.device_id.clone());
                        self.show_toast("Geräte-ID kopiert.".into(), false);
                    }
                });
            });

            // Theme
            theme::card_frame(p).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Darstellung (Theme)").strong().size(14.5));
                ui.label(RichText::new("Sofortige Umschaltung, wird dauerhaft gespeichert.").small().color(p.muted));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    for (key, label, c1, c2, c3) in [
                        ("obsidian", "Obsidian Dark", Color32::from_rgb(0x0c, 0x10, 0x15), Color32::from_rgb(0x1c, 0x24, 0x30), Color32::from_rgb(0x3b, 0x9e, 0xff)),
                        ("arctic", "Arctic Frost", Color32::from_rgb(0x0b, 0x11, 0x17), Color32::from_rgb(0x18, 0x25, 0x34), Color32::from_rgb(0x56, 0xcc, 0xf2)),
                        ("warm", "Warm Dark", Color32::from_rgb(0x11, 0x10, 0x10), Color32::from_rgb(0x24, 0x20, 0x1e), Color32::from_rgb(0xf0, 0xa8, 0x54)),
                    ] {
                        let active = snap.config.theme == key;
                        let resp = egui::Frame::new()
                            .fill(p.panel2)
                            .stroke(Stroke::new(if active { 1.5_f32 } else { 1.0_f32 }, if active { p.accent } else { p.border }))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    for c in [c1, c2, c3] {
                                        let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 10.0), egui::Sense::hover());
                                        ui.painter().rect_filled(r, CornerRadius::same(3), c);
                                    }
                                });
                                ui.label(RichText::new(label).strong().small());
                            })
                            .response;
                        if ui.interact(resp.rect, ui.id().with(("theme", key)), egui::Sense::click()).clicked() {
                            self.save_settings_patch(
                                ctx,
                                SettingsPatch {
                                    theme: Some(key.into()),
                                    ..Default::default()
                                },
                                "Theme geändert.",
                            );
                        }
                    }
                });
                ui.add_space(10.0);
                let mut notify = snap.config.notify_transfers;
                if ui.checkbox(&mut notify, "Hinweiston bei fertigen Transfers").changed() {
                    self.save_settings_patch(
                        ctx,
                        SettingsPatch {
                            notify_transfers: Some(notify),
                            ..Default::default()
                        },
                        if notify { "Hinweiston aktiviert." } else { "Hinweiston deaktiviert." },
                    );
                }
            });
        });

        ui.add_space(12.0);

        ui.columns(2, |cols| {
            // Network
            theme::card_frame(p).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Netzwerk & Gaming-Modus").strong().size(14.5));
                ui.label(RichText::new("Schützt deinen Ping beim Zocken und regelt Online-Checks.").small().color(p.muted));
                ui.add_space(8.0);
                ui.label(RichText::new("Upload-Limit (in MB/s, 0 = unbegrenzt)").small().color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.set_upload_mb).desired_width(100.0));
                    if ui.add(theme::primary_button(p, "Übernehmen")).clicked() {
                        let mb: u64 = self.set_upload_mb.trim().parse().unwrap_or(0);
                        self.save_settings_patch(
                            ctx,
                            SettingsPatch {
                                upload_limit_kbps: Some(mb.saturating_mul(1024)),
                                monitor_interval_secs: Some(self.set_monitor_interval),
                                ..Default::default()
                            },
                            "Netzwerkeinstellungen gespeichert.",
                        );
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Online-Status Prüfintervall").small().color(p.muted));
                egui::ComboBox::from_id_salt("set_monitor_interval")
                    .selected_text(format!("Alle {} Sekunden", self.set_monitor_interval))
                    .show_ui(ui, |ui| {
                        for secs in [10u64, 15, 30, 60] {
                            let label = if secs == 15 {
                                "Alle 15 Sekunden (Standard)".to_string()
                            } else {
                                format!("Alle {secs} Sekunden")
                            };
                            if ui.selectable_label(self.set_monitor_interval == secs, label).clicked() {
                                self.set_monitor_interval = secs;
                                self.save_settings_patch(
                                    ctx,
                                    SettingsPatch {
                                        monitor_interval_secs: Some(secs),
                                        ..Default::default()
                                    },
                                    "Prüfintervall gespeichert.",
                                );
                            }
                        }
                    });
            });

            // Downloads & Explorer
            theme::card_frame(p).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Downloads & Explorer").strong().size(14.5));
                ui.label(RichText::new("Voreinstellungen für den Datei-Explorer.").small().color(p.muted));
                ui.add_space(8.0);
                ui.label(RichText::new("Standard-Download-Ordner (optional)").small().color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.set_default_dl)
                            .hint_text("Leer = jedes Mal fragen")
                            .desired_width(185.0),
                    );
                    if ui.button("…").clicked() {
                        self.pick_folder_async(ctx, PickTarget::DefaultDownloadDir);
                    }
                    if ui.button("×").clicked() {
                        self.set_default_dl.clear();
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Standard-Ansicht im Explorer").small().color(p.muted));
                egui::ComboBox::from_id_salt("set_default_view")
                    .selected_text(if self.set_default_view == "tiles" {
                        "Kachelansicht (Große Icons)"
                    } else {
                        "Detailansicht (Liste)"
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.set_default_view, "details".into(), "Detailansicht (Liste)");
                        ui.selectable_value(&mut self.set_default_view, "tiles".into(), "Kachelansicht (Große Icons)");
                    });
                ui.add_space(8.0);
                if ui.add(theme::primary_button(p, "Explorer-Einstellungen speichern")).clicked() {
                    self.save_settings_patch(
                        ctx,
                        SettingsPatch {
                            default_download_dir: Some(self.set_default_dl.trim().to_string()),
                            default_explorer_view: Some(self.set_default_view.clone()),
                            ..Default::default()
                        },
                        "Explorer-Einstellungen gespeichert.",
                    );
                }
            });
        });

        ui.add_space(12.0);

        // System & diagnostics
        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("System & Diagnose").strong().size(14.5));
            ui.add_space(6.0);
            ui.columns(3, |cols| {
                theme::compact_card_frame(p).show(&mut cols[0], |ui| {
                    ui.label(RichText::new("Version").small().color(p.muted));
                    ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).monospace().small());
                });
                theme::compact_card_frame(p).show(&mut cols[1], |ui| {
                    ui.label(RichText::new("Datenordner").small().color(p.muted));
                    ui.label(RichText::new(&snap.data_dir).monospace().small());
                });
                theme::compact_card_frame(p).show(&mut cols[2], |ui| {
                    ui.label(RichText::new("Fehler-Log").small().color(p.muted));
                    let log = if snap.data_dir.is_empty() {
                        "maidsync.log".into()
                    } else {
                        format!("{}\\maidsync.log", snap.data_dir)
                    };
                    ui.label(RichText::new(log).monospace().small());
                });
            });
        });
    }

    fn show_folder_modal(&mut self, ctx: &egui::Context, p: Palette, snap: &UiSnapshot) {
        if !self.folder_modal.open {
            return;
        }
        let title = if self.folder_modal.editing_id.is_some() {
            "Ordner bearbeiten"
        } else {
            "Ordner freigeben"
        };
        let mut close = false;
        let mut save = false;
        let mut pick = false;
        egui::Window::new(title)
            .id(egui::Id::new("modal_folder"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([480.0, 0.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(modal_frame(p))
            .show(ctx, |ui| {
                ui.label(RichText::new("Bezeichnung").small().color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut self.folder_modal.label).hint_text("z. B. Clips, Bilder, Projekt").desired_width(f32::INFINITY));
                ui.add_space(6.0);
                ui.label(RichText::new("Lokaler Ordnerpfad").small().color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.folder_modal.path).hint_text("C:\\Pfad\\zum\\Ordner").desired_width(340.0));
                    if ui.button("Durchsuchen…").clicked() {
                        pick = true;
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Freigegeben für einzelne Freunde").small().color(p.muted));
                if snap.config.friends.is_empty() {
                    ui.label(RichText::new("Noch keine Freunde hinzugefügt.").small().color(p.muted));
                } else {
                    for fr in &snap.config.friends {
                        let mut checked = self.folder_modal.shared_with.contains(&fr.device_id);
                        if ui.checkbox(&mut checked, &fr.name).changed() {
                            if checked {
                                self.folder_modal.shared_with.insert(fr.device_id.clone());
                            } else {
                                self.folder_modal.shared_with.remove(&fr.device_id);
                            }
                        }
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Freigegeben für Gruppen").small().color(p.muted));
                if snap.config.groups.is_empty() {
                    ui.label(RichText::new("Noch keine Gruppen erstellt.").small().color(p.muted));
                } else {
                    for g in &snap.config.groups {
                        let mut checked = self.folder_modal.shared_groups.contains(&g.id);
                        if ui.checkbox(&mut checked, &g.name).changed() {
                            if checked {
                                self.folder_modal.shared_groups.insert(g.id.clone());
                            } else {
                                self.folder_modal.shared_groups.remove(&g.id);
                            }
                        }
                    }
                }
                ui.add_space(6.0);
                ui.checkbox(
                    &mut self.folder_modal.allow_upload,
                    "Upload durch Freunde/Gruppe erlauben (sonst Nur-Lesen)",
                );
                if let Some(err) = &self.folder_modal.error {
                    ui.label(RichText::new(err).small().color(p.err));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary_button(p, "Speichern")).clicked() {
                            save = true;
                        }
                        if ui.button("Abbrechen").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if pick {
            self.pick_folder_async(ctx, PickTarget::FolderModal);
        }
        if save {
            let st = self.state.clone();
            let editing_id = self.folder_modal.editing_id.clone();
            let input = FolderInput {
                label: self.folder_modal.label.clone(),
                path: self.folder_modal.path.clone(),
                shared_with: self.folder_modal.shared_with.iter().cloned().collect(),
                shared_groups: self.folder_modal.shared_groups.iter().cloned().collect(),
                allow_upload: self.folder_modal.allow_upload,
            };
            let tx = self.msg_tx.clone();
            let ctx = ctx.clone();
            self.rt.spawn(async move {
                let res = match editing_id {
                    Some(id) => update_folder(&st, &id, input).await,
                    None => add_folder(&st, input).await,
                };
                match res {
                    Ok(_) => {
                        let _ = tx.send(AppMsg::FolderSaved);
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::FolderErr(e.to_string()));
                    }
                }
                ctx.request_repaint();
            });
        }
        if close {
            self.folder_modal.open = false;
        }
    }

    fn show_friend_modal(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.friend_modal.open {
            return;
        }
        let mut close = false;
        let mut save = false;
        egui::Window::new("Freund hinzufügen")
            .id(egui::Id::new("modal_friend"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([440.0, 0.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(modal_frame(p))
            .show(ctx, |ui| {
                ui.label(RichText::new("Einladungs-Code (MS1:…) oder Geräte-ID").small().color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut self.friend_modal.id_or_invite).hint_text("MS1:… oder Geräte-ID hier einfügen").desired_width(f32::INFINITY));
                ui.add_space(6.0);
                ui.label(RichText::new("Name (optional bei MS1:-Code)").small().color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut self.friend_modal.name).hint_text("z. B. Alex").desired_width(f32::INFINITY));
                if let Some(err) = &self.friend_modal.error {
                    ui.label(RichText::new(err).small().color(p.err));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary_button(p, "Hinzufügen")).clicked() {
                            save = true;
                        }
                        if ui.button("Abbrechen").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if save {
            let st = self.state.clone();
            let id_or_invite = self.friend_modal.id_or_invite.clone();
            let name = self.friend_modal.name.clone();
            let tx = self.msg_tx.clone();
            let ctx = ctx.clone();
            self.rt.spawn(async move {
                match add_friend(&st, &id_or_invite, &name).await {
                    Ok(_) => {
                        let _ = tx.send(AppMsg::FriendSaved);
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::FriendErr(e.to_string()));
                    }
                }
                ctx.request_repaint();
            });
        }
        if close {
            self.friend_modal.open = false;
        }
    }

    fn show_group_modal(&mut self, ctx: &egui::Context, p: Palette, snap: &UiSnapshot) {
        if !self.group_modal.open {
            return;
        }
        let title = if self.group_modal.editing_id.is_some() {
            "Gruppe bearbeiten"
        } else {
            "Gruppe erstellen"
        };
        let mut close = false;
        let mut save = false;
        egui::Window::new(title)
            .id(egui::Id::new("modal_group"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([440.0, 0.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(modal_frame(p))
            .show(ctx, |ui| {
                ui.label(RichText::new("Gruppenname").small().color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut self.group_modal.name).hint_text("z. B. Zockergruppe, LAN-Party").desired_width(f32::INFINITY));
                ui.add_space(6.0);
                ui.label(RichText::new("Mitglieder (Freunde)").small().color(p.muted));
                if snap.config.friends.is_empty() {
                    ui.label(RichText::new("Füge zuerst Freunde hinzu.").small().color(p.muted));
                } else {
                    for fr in &snap.config.friends {
                        let mut checked = self.group_modal.members.contains(&fr.device_id);
                        if ui.checkbox(&mut checked, &fr.name).changed() {
                            if checked {
                                self.group_modal.members.insert(fr.device_id.clone());
                            } else {
                                self.group_modal.members.remove(&fr.device_id);
                            }
                        }
                    }
                }
                if let Some(err) = &self.group_modal.error {
                    ui.label(RichText::new(err).small().color(p.err));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary_button(p, "Speichern")).clicked() {
                            save = true;
                        }
                        if ui.button("Abbrechen").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if save {
            let st = self.state.clone();
            let editing_id = self.group_modal.editing_id.clone();
            let name = self.group_modal.name.clone();
            let members: Vec<String> = self.group_modal.members.iter().cloned().collect();
            let tx = self.msg_tx.clone();
            let ctx = ctx.clone();
            self.rt.spawn(async move {
                let res = match editing_id {
                    Some(id) => update_group(&st, &id, &name, members).await,
                    None => add_group(&st, &name, members).await,
                };
                match res {
                    Ok(_) => {
                        let _ = tx.send(AppMsg::GroupSaved);
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::GroupErr(e.to_string()));
                    }
                }
                ctx.request_repaint();
            });
        }
        if close {
            self.group_modal.open = false;
        }
    }

    fn show_join_group_modal(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.join_modal.open {
            return;
        }
        let mut close = false;
        let mut join = false;
        egui::Window::new("Gruppe per Code beitreten")
            .id(egui::Id::new("modal_join_group"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([440.0, 0.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(modal_frame(p))
            .show(ctx, |ui| {
                ui.label(RichText::new("Gruppen-Einladungscode (MSG1:…)").small().color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut self.join_modal.code).hint_text("MSG1:… hier einfügen").desired_width(f32::INFINITY));
                if let Some(err) = &self.join_modal.error {
                    ui.label(RichText::new(err).small().color(p.err));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary_button(p, "Beitreten")).clicked() {
                            join = true;
                        }
                        if ui.button("Abbrechen").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if join {
            let st = self.state.clone();
            let code = self.join_modal.code.clone();
            let tx = self.msg_tx.clone();
            let ctx = ctx.clone();
            self.rt.spawn(async move {
                match join_group(&st, &code).await {
                    Ok(_) => {
                        let _ = tx.send(AppMsg::JoinGroupOk);
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::JoinGroupErr(e.to_string()));
                    }
                }
                ctx.request_repaint();
            });
        }
        if close {
            self.join_modal.open = false;
        }
    }
}

fn stat_card(ui: &mut egui::Ui, p: Palette, label: &str, value: &str, val_color: Color32) {
    theme::card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(label).small().color(p.muted));
        ui.label(RichText::new(value).strong().size(24.0).color(val_color));
    });
}

fn empty_box(ui: &mut egui::Ui, p: Palette, text: &str) {
    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(24))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(text).color(p.muted));
            });
        });
}

fn modal_frame(p: Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(18))
}

#[cfg(target_os = "windows")]
fn play_done_beep() {
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::MessageBeep(0);
    }
}

#[cfg(not(target_os = "windows"))]
fn play_done_beep() {}

fn extract_hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    if let Ok(handle) = cc.window_handle() {
        if let RawWindowHandle::Win32(h) = handle.as_raw() {
            return h.hwnd.get();
        }
    }
    0
}

fn handle_borderless_resize(ctx: &egui::Context) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let rect = ctx.screen_rect();
    // Don't hijack clicks on the top-right window control buttons (Min / Max / Close).
    if pos.y < rect.top() + 36.0 && pos.x > rect.right() - 134.0 {
        return;
    }
    let m = 5.0;
    let left = pos.x <= rect.left() + m;
    let right = pos.x >= rect.right() - m;
    let top = pos.y <= rect.top() + m;
    let bottom = pos.y >= rect.bottom() - m;

    let (dir, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe),
        (_, true, true, _) => (egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw),
        (true, _, _, true) => (egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw),
        (_, true, _, true) => (egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe),
        (true, _, _, _) => (egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal),
        (_, true, _, _) => (egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (egui::ResizeDirection::North, egui::CursorIcon::ResizeVertical),
        (_, _, _, true) => (egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical),
        _ => return,
    };

    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}
