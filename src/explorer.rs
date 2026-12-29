use crate::actions::{
    fetch_friend_entries, fetch_friend_folders, fetch_friend_preview, start_downloads, start_upload,
};
use crate::protocol::{FileEntry, RemoteFolderInfo};
use crate::state::{AppState, PeerStatus};
use crate::theme::{self, Palette};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, TextureHandle};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

#[derive(Debug, Clone)]
pub struct ExplorerPeer {
    pub id: String,
    pub name: String,
    pub folders: Vec<RemoteFolderInfo>,
    pub error: Option<String>,
    pub loaded: bool,
}

#[derive(Debug, Clone)]
struct HistoryItem {
    peer_id: String,
    folder_id: String,
    folder_label: String,
    allow_upload: bool,
    rel_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Name,
    Modified,
    Type,
    Size,
}

pub enum ExplorerMsg {
    PeerFoldersLoaded {
        peer_id: String,
        folders: Result<Vec<RemoteFolderInfo>, String>,
    },
    EntriesLoaded {
        peer_id: String,
        folder_id: String,
        rel_path: String,
        result: Result<Vec<FileEntry>, String>,
    },
    PreviewLoaded {
        entry: FileEntry,
        result: Result<(Vec<u8>, u64, bool), String>,
    },
    PickedDownloadDir(Option<String>),
    PickedUploadFile(Option<PathBuf>),
}

#[derive(Default)]
pub struct PreviewState {
    pub open: bool,
    pub entry: Option<FileEntry>,
    pub loading: bool,
    pub error: Option<String>,
    pub truncated: bool,
    pub total_size: u64,
    pub text: Option<String>,
    pub texture: Option<TextureHandle>,
    pub unsupported: bool,
}

impl PreviewState {
    pub fn close(&mut self) {
        self.open = false;
        self.texture = None; // free GPU texture immediately
        self.text = None;
        self.error = None;
        self.loading = false;
        self.unsupported = false;
    }
}

pub struct ExplorerState {
    pub open: bool,
    pub title: String,
    pub peers: Vec<ExplorerPeer>,
    pub active_peer_id: String,
    pub active_folder_id: String,
    pub active_folder_label: String,
    pub allow_upload: bool,
    pub rel_path: String,
    history: Vec<HistoryItem>,
    hist_idx: isize,
    pub entries: Vec<FileEntry>,
    pub loading_entries: bool,
    pub error: Option<String>,
    pub selected: HashSet<String>,
    last_click_idx: Option<usize>,
    sort_by: SortCol,
    sort_asc: bool,
    pub tiles_view: bool,
    pub search: String,
    pub dl_dest: String,
    pub preview: PreviewState,
    tx: mpsc::Sender<ExplorerMsg>,
    rx: mpsc::Receiver<ExplorerMsg>,
}

impl ExplorerState {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            open: false,
            title: String::new(),
            peers: Vec::new(),
            active_peer_id: String::new(),
            active_folder_id: String::new(),
            active_folder_label: String::new(),
            allow_upload: false,
            rel_path: String::new(),
            history: Vec::new(),
            hist_idx: -1,
            entries: Vec::new(),
            loading_entries: false,
            error: None,
            selected: HashSet::new(),
            last_click_idx: None,
            sort_by: SortCol::Name,
            sort_asc: true,
            tiles_view: false,
            search: String::new(),
            dl_dest: String::new(),
            preview: PreviewState::default(),
            tx,
            rx,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_for_peers(
        &mut self,
        state: &Arc<AppState>,
        rt: &tokio::runtime::Handle,
        egui_ctx: &egui::Context,
        title: String,
        peer_list: Vec<(String, String)>,
        default_view: &str,
        default_dl_dir: &str,
    ) {
        self.open = true;
        self.title = title;
        self.peers = peer_list
            .iter()
            .map(|(id, name)| ExplorerPeer {
                id: id.clone(),
                name: name.clone(),
                folders: Vec::new(),
                error: None,
                loaded: false,
            })
            .collect();
        self.active_peer_id.clear();
        self.active_folder_id.clear();
        self.active_folder_label.clear();
        self.allow_upload = false;
        self.rel_path.clear();
        self.history.clear();
        self.hist_idx = -1;
        self.entries.clear();
        self.loading_entries = false;
        self.error = None;
        self.selected.clear();
        self.last_click_idx = None;
        self.sort_by = SortCol::Name;
        self.sort_asc = true;
        self.tiles_view = default_view == "tiles";
        self.search.clear();
        self.dl_dest = default_dl_dir.to_string();
        self.preview.close();

        for (peer_id, _) in peer_list {
            let st = state.clone();
            let tx = self.tx.clone();
            let ctx = egui_ctx.clone();
            rt.spawn(async move {
                let res = fetch_friend_folders(&st, &peer_id)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(ExplorerMsg::PeerFoldersLoaded {
                    peer_id,
                    folders: res,
                });
                ctx.request_repaint();
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn navigate_to(
        &mut self,
        state: &Arc<AppState>,
        rt: &tokio::runtime::Handle,
        egui_ctx: &egui::Context,
        peer_id: String,
        folder_id: String,
        folder_label: String,
        allow_upload: bool,
        rel_path: String,
        push_hist: bool,
    ) {
        self.error = None;
        self.active_peer_id = peer_id.clone();
        self.active_folder_id = folder_id.clone();
        self.active_folder_label = folder_label.clone();
        self.allow_upload = allow_upload;
        self.rel_path = rel_path.clone();
        self.selected.clear();
        self.last_click_idx = None;
        self.loading_entries = true;

        if push_hist {
            let cut = (self.hist_idx + 1).max(0) as usize;
            if cut < self.history.len() {
                self.history.truncate(cut);
            }
            self.history.push(HistoryItem {
                peer_id: peer_id.clone(),
                folder_id: folder_id.clone(),
                folder_label,
                allow_upload,
                rel_path: rel_path.clone(),
            });
            self.hist_idx = self.history.len() as isize - 1;
        }

        let st = state.clone();
        let tx = self.tx.clone();
        let ctx = egui_ctx.clone();
        rt.spawn(async move {
            let res = fetch_friend_entries(&st, &peer_id, &folder_id, &rel_path)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(ExplorerMsg::EntriesLoaded {
                peer_id,
                folder_id,
                rel_path,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn open_preview(
        &mut self,
        state: &Arc<AppState>,
        rt: &tokio::runtime::Handle,
        egui_ctx: &egui::Context,
        entry: FileEntry,
    ) {
        self.preview.close();
        self.preview.open = true;
        self.preview.loading = true;
        self.preview.total_size = entry.size;
        self.preview.entry = Some(entry.clone());

        let st = state.clone();
        let tx = self.tx.clone();
        let ctx = egui_ctx.clone();
        let peer_id = self.active_peer_id.clone();
        let folder_id = self.active_folder_id.clone();
        let rel_path = entry.rel_path.clone();
        rt.spawn(async move {
            let res = fetch_friend_preview(&st, &peer_id, &folder_id, &rel_path)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(ExplorerMsg::PreviewLoaded { entry, result: res });
            ctx.request_repaint();
        });
    }

    pub fn poll(
        &mut self,
        state: &Arc<AppState>,
        rt: &tokio::runtime::Handle,
        egui_ctx: &egui::Context,
        notify: &mut impl FnMut(String, bool),
    ) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                ExplorerMsg::PeerFoldersLoaded { peer_id, folders } => {
                    if let Some(p) = self.peers.iter_mut().find(|p| p.id == peer_id) {
                        p.loaded = true;
                        match folders {
                            Ok(f) => {
                                p.folders = f;
                                p.error = None;
                            }
                            Err(e) => {
                                p.folders.clear();
                                p.error = Some(e);
                            }
                        }
                    }
                    if self.active_peer_id.is_empty() {
                        if let Some((pid, fid, label, up)) = self.peers.iter().find_map(|p| {
                            p.folders.first().map(|f| {
                                (p.id.clone(), f.id.clone(), f.label.clone(), f.allow_upload)
                            })
                        }) {
                            self.navigate_to(state, rt, egui_ctx, pid, fid, label, up, String::new(), true);
                        }
                    }
                }
                ExplorerMsg::EntriesLoaded {
                    peer_id,
                    folder_id,
                    rel_path,
                    result,
                } => {
                    if peer_id == self.active_peer_id
                        && folder_id == self.active_folder_id
                        && rel_path == self.rel_path
                    {
                        self.loading_entries = false;
                        match result {
                            Ok(list) => {
                                self.entries = list;
                                self.error = None;
                            }
                            Err(e) => {
                                self.entries.clear();
                                self.error = Some(e);
                            }
                        }
                    }
                }
                ExplorerMsg::PreviewLoaded { entry, result } => {
                    self.preview.loading = false;
                    match result {
                        Ok((bytes, total_size, truncated)) => {
                            self.preview.total_size = total_size;
                            self.preview.truncated = truncated;
                            let ext = entry_ext(&entry.name);
                            if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") {
                                match image::load_from_memory(&bytes) {
                                    Ok(img) => {
                                        let rgba = img.to_rgba8();
                                        let size = [rgba.width() as usize, rgba.height() as usize];
                                        let color_img = egui::ColorImage::from_rgba_unmultiplied(
                                            size,
                                            rgba.as_raw(),
                                        );
                                        self.preview.texture = Some(egui_ctx.load_texture(
                                            format!("preview-{}", entry.rel_path),
                                            color_img,
                                            egui::TextureOptions::LINEAR,
                                        ));
                                    }
                                    Err(err) => {
                                        self.preview.error =
                                            Some(format!("Bild konnte nicht geladen werden: {err}"));
                                    }
                                }
                            } else if is_text_ext(&ext) {
                                self.preview.text = Some(String::from_utf8_lossy(&bytes).into_owned());
                            } else {
                                self.preview.unsupported = true;
                            }
                        }
                        Err(e) => {
                            self.preview.error = Some(e);
                        }
                    }
                }
                ExplorerMsg::PickedDownloadDir(opt) => {
                    if let Some(dir) = opt {
                        self.dl_dest = dir;
                    }
                }
                ExplorerMsg::PickedUploadFile(opt) => {
                    if let Some(file_path) = opt {
                        if let Err(err) = start_upload(
                            state.clone(),
                            self.active_peer_id.clone(),
                            self.active_folder_id.clone(),
                            file_path,
                            self.rel_path.clone(),
                        ) {
                            self.error = Some(err.to_string());
                        } else {
                            notify("Upload gestartet.".into(), false);
                            self.navigate_to(
                                state,
                                rt,
                                egui_ctx,
                                self.active_peer_id.clone(),
                                self.active_folder_id.clone(),
                                self.active_folder_label.clone(),
                                self.allow_upload,
                                self.rel_path.clone(),
                                false,
                            );
                        }
                    }
                }
            }
        }
    }

    pub fn filtered_sorted_entries(&self) -> Vec<FileEntry> {
        let q = self.search.trim().to_lowercase();
        let mut list: Vec<FileEntry> = self
            .entries
            .iter()
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .cloned()
            .collect();
        let asc = self.sort_asc;
        list.sort_by(|a, b| {
            let dir_cmp = b.is_dir.cmp(&a.is_dir);
            if dir_cmp != std::cmp::Ordering::Equal {
                return dir_cmp;
            }
            let ord = match self.sort_by {
                SortCol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortCol::Modified => a.modified_unix.cmp(&b.modified_unix),
                SortCol::Type => file_type_label(a).cmp(&file_type_label(b)),
                SortCol::Size => a.size.cmp(&b.size),
            };
            if asc { ord } else { ord.reverse() }
        });
        list
    }

    fn selected_entries(&self) -> Vec<FileEntry> {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.rel_path))
            .cloned()
            .collect()
    }

    fn trigger_download(
        &mut self,
        state: &Arc<AppState>,
        items: Vec<FileEntry>,
        notify: &mut impl FnMut(String, bool),
    ) {
        if items.is_empty() {
            notify("Bitte wähle mindestens eine Datei oder einen Ordner aus.".into(), true);
            return;
        }
        let mut dest = self.dl_dest.trim().to_string();
        if dest.is_empty() {
            if let Some(picked) = rfd::FileDialog::new().pick_folder() {
                dest = picked.to_string_lossy().into_owned();
                self.dl_dest = dest.clone();
            } else {
                return;
            }
        }
        let req_items: Vec<(String, bool)> =
            items.into_iter().map(|e| (e.rel_path, e.is_dir)).collect();
        match start_downloads(
            state.clone(),
            self.active_peer_id.clone(),
            self.active_folder_id.clone(),
            req_items,
            dest,
        ) {
            Ok(_) => notify("Download gestartet (mit Resume & SHA-256-Prüfung).".into(), false),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: Palette,
        state: &Arc<AppState>,
        rt: &tokio::runtime::Handle,
        peer_statuses: &HashMap<String, PeerStatus>,
        notify: &mut impl FnMut(String, bool),
    ) {
        if !self.open {
            return;
        }

        // Native OS drag-and-drop upload (uses file paths directly, zero RAM buffering!)
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() && !self.active_folder_id.is_empty() {
            if !self.allow_upload {
                notify("Dieser Ordner ist schreibgeschützt (kein Upload erlaubt).".into(), true);
            } else {
                let mut started = 0usize;
                for path in dropped {
                    if path.is_file() {
                        match start_upload(
                            state.clone(),
                            self.active_peer_id.clone(),
                            self.active_folder_id.clone(),
                            path,
                            self.rel_path.clone(),
                        ) {
                            Ok(()) => started += 1,
                            Err(e) => notify(format!("Upload fehlgeschlagen: {e}"), true),
                        }
                    }
                }
                if started > 0 {
                    notify(format!("{started} Upload(s) gestartet."), false);
                }
            }
        }

        let mut close_win = false;
        let win_size = ctx.screen_rect().size();
        let default_w = (win_size.x - 60.0).clamp(760.0, 1080.0);
        let default_h = (win_size.y - 60.0).clamp(480.0, 720.0);

        egui::Window::new(self.title.clone())
            .id(egui::Id::new("maidsync_explorer_window"))
            .collapsible(false)
            .resizable(true)
            .default_size([default_w, default_h])
            .min_size([640.0, 400.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&self.title).strong().size(15.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Schließen").clicked() {
                            close_win = true;
                        }
                    });
                });
                ui.separator();

                // Toolbar
                let mut nav_target: Option<(String, String, String, bool, String, bool)> = None;
                let mut hist_jump: Option<isize> = None;

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.hist_idx > 0, egui::Button::new("←"))
                        .on_hover_text("Zurück")
                        .clicked()
                    {
                        hist_jump = Some(self.hist_idx - 1);
                    }
                    if ui
                        .add_enabled(
                            self.hist_idx >= 0 && (self.hist_idx as usize + 1) < self.history.len(),
                            egui::Button::new("→"),
                        )
                        .on_hover_text("Vorwärts")
                        .clicked()
                    {
                        hist_jump = Some(self.hist_idx + 1);
                    }
                    if ui
                        .add_enabled(!self.rel_path.is_empty(), egui::Button::new("↑"))
                        .on_hover_text("Nach oben")
                        .clicked()
                    {
                        let parent = parent_rel_path(&self.rel_path);
                        nav_target = Some((
                            self.active_peer_id.clone(),
                            self.active_folder_id.clone(),
                            self.active_folder_label.clone(),
                            self.allow_upload,
                            parent,
                            true,
                        ));
                    }

                    // Breadcrumbs
                    egui::Frame::new()
                        .fill(p.bg)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if !self.active_folder_id.is_empty() {
                                    let peer_name = self
                                        .peers
                                        .iter()
                                        .find(|x| x.id == self.active_peer_id)
                                        .map(|x| x.name.as_str())
                                        .unwrap_or("");
                                    let root_label = format!("{peer_name} › {}", self.active_folder_label);
                                    if ui.link(root_label).clicked() {
                                        nav_target = Some((
                                            self.active_peer_id.clone(),
                                            self.active_folder_id.clone(),
                                            self.active_folder_label.clone(),
                                            self.allow_upload,
                                            String::new(),
                                            true,
                                        ));
                                    }
                                    let mut acc = String::new();
                                    for seg in self.rel_path.split('/').filter(|s| !s.is_empty()) {
                                        ui.label(RichText::new("›").color(p.muted));
                                        acc = if acc.is_empty() {
                                            seg.to_string()
                                        } else {
                                            format!("{acc}/{seg}")
                                        };
                                        let target_rel = acc.clone();
                                        if ui.link(seg).clicked() {
                                            nav_target = Some((
                                                self.active_peer_id.clone(),
                                                self.active_folder_id.clone(),
                                                self.active_folder_label.clone(),
                                                self.allow_upload,
                                                target_rel,
                                                true,
                                            ));
                                        }
                                    }
                                } else {
                                    ui.label(RichText::new("Verbinde…").color(p.muted));
                                }
                            });
                        });

                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Suchen…")
                            .desired_width(140.0),
                    );

                    if ui.selectable_label(!self.tiles_view, "Liste").clicked() {
                        self.tiles_view = false;
                    }
                    if ui.selectable_label(self.tiles_view, "Kacheln").clicked() {
                        self.tiles_view = true;
                    }

                    if self.allow_upload && ui.button("↑ Hochladen…").clicked() {
                        let tx = self.tx.clone();
                        let ctx_c = ctx.clone();
                        std::thread::spawn(move || {
                            let picked = rfd::FileDialog::new().pick_file();
                            let _ = tx.send(ExplorerMsg::PickedUploadFile(picked));
                            ctx_c.request_repaint();
                        });
                    }
                });

                ui.add_space(6.0);

                // Main split area
                let avail_h = (ui.available_height() - 56.0).max(200.0);
                let mut open_preview_entry: Option<FileEntry> = None;
                let mut copy_path: Option<String> = None;
                let mut do_download: Option<Vec<FileEntry>> = None;
                let mut do_upload_pick = false;

                ui.horizontal(|ui| {
                    // Left peer + folder tree
                    egui::Frame::new()
                        .fill(p.sidebar)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(205.0);
                            ui.set_height(avail_h);
                            egui::ScrollArea::vertical().id_salt("exp_tree").show(ui, |ui| {
                                for peer in &self.peers {
                                    let st = peer_statuses.get(&peer.id);
                                    let dot_color = if peer.error.is_some() {
                                        p.err
                                    } else if let Some(s) = st {
                                        if s.online { p.ok } else { p.err }
                                    } else {
                                        p.muted
                                    };
                                    ui.horizontal(|ui| {
                                        theme::status_dot(ui, dot_color, 7.0);
                                        ui.label(
                                            RichText::new(&peer.name)
                                                .small()
                                                .strong()
                                                .color(p.muted),
                                        );
                                    });
                                    if !peer.loaded {
                                        ui.label(
                                            RichText::new("  Verbinde…").small().color(p.muted),
                                        );
                                    } else if peer.error.is_some() {
                                        ui.label(
                                            RichText::new("  Offline").small().color(p.err),
                                        );
                                    } else if peer.folders.is_empty() {
                                        ui.label(
                                            RichText::new("  Keine Freigaben")
                                                .small()
                                                .color(p.muted),
                                        );
                                    } else {
                                        for f in &peer.folders {
                                            let active = peer.id == self.active_peer_id
                                                && f.id == self.active_folder_id;
                                            let label = if f.allow_upload {
                                                format!("📁 {} ↑", f.label)
                                            } else {
                                                format!("📁 {}", f.label)
                                            };
                                            if ui.selectable_label(active, label).clicked() {
                                                nav_target = Some((
                                                    peer.id.clone(),
                                                    f.id.clone(),
                                                    f.label.clone(),
                                                    f.allow_upload,
                                                    String::new(),
                                                    true,
                                                ));
                                            }
                                        }
                                    }
                                    ui.add_space(6.0);
                                }
                            });
                        });

                    // Right file list
                    egui::Frame::new()
                        .fill(p.bg)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.set_height(avail_h);

                            let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
                            if hovering_files && self.allow_upload {
                                let rect = ui.max_rect();
                                ui.painter().rect_stroke(
                                    rect.shrink(4.0),
                                    CornerRadius::same(8),
                                    Stroke::new(2.0_f32, p.accent),
                                    egui::StrokeKind::Inside,
                                );
                            }

                            let list = self.filtered_sorted_entries();

                            // Keyboard shortcuts when explorer has focus
                            let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
                            if !self.preview.open && ui.input(|i| i.key_pressed(egui::Key::Backspace)) && !self.rel_path.is_empty() {
                                nav_target = Some((
                                    self.active_peer_id.clone(),
                                    self.active_folder_id.clone(),
                                    self.active_folder_label.clone(),
                                    self.allow_upload,
                                    parent_rel_path(&self.rel_path),
                                    true,
                                ));
                            }
                            if !self.preview.open && ctrl && ui.input(|i| i.key_pressed(egui::Key::A)) {
                                for e in &list {
                                    self.selected.insert(e.rel_path.clone());
                                }
                            }

                            if self.loading_entries {
                                ui.centered_and_justified(|ui| {
                                    ui.label(RichText::new("Lade…").color(p.muted));
                                });
                            } else if self.active_folder_id.is_empty() {
                                let any_loading = self.peers.iter().any(|x| !x.loaded);
                                ui.centered_and_justified(|ui| {
                                    let msg = if any_loading {
                                        "Verbinde mit Gerät(en)…"
                                    } else {
                                        "Keine freigegebenen Ordner erreichbar (oder Mitglieder sind offline)."
                                    };
                                    ui.label(RichText::new(msg).color(p.muted));
                                });
                            } else if list.is_empty() {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new("Ordner ist leer (oder kein Suchtreffer).")
                                            .color(p.muted),
                                    );
                                });
                            } else if self.tiles_view {
                                egui::ScrollArea::vertical().id_salt("exp_tiles").show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        for (idx, entry) in list.iter().enumerate() {
                                            let selected = self.selected.contains(&entry.rel_path);
                                            let resp = ui
                                                .allocate_ui_with_layout(
                                                    egui::vec2(116.0, 82.0),
                                                    egui::Layout::top_down(egui::Align::Center),
                                                    |ui| {
                                                        let fill = if selected {
                                                            p.accent_soft
                                                        } else {
                                                            Color32::TRANSPARENT
                                                        };
                                                        let stroke = if selected {
                                                            Stroke::new(1.0_f32, p.accent)
                                                        } else {
                                                            Stroke::NONE
                                                        };
                                                        egui::Frame::new()
                                                            .fill(fill)
                                                            .stroke(stroke)
                                                            .corner_radius(CornerRadius::same(8))
                                                            .inner_margin(egui::Margin::same(6))
                                                            .show(ui, |ui| {
                                                                ui.label(
                                                                    RichText::new(entry_icon(entry))
                                                                        .size(26.0),
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(&entry.name)
                                                                            .small(),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            })
                                                            .response
                                                    },
                                                )
                                                .inner;
                                            let click_resp =
                                                ui.interact(resp.rect, ui.id().with(("tile", idx)), egui::Sense::click());
                                            if click_resp.clicked() {
                                                self.handle_select(&list, idx, ctrl, shift);
                                            }
                                            if click_resp.double_clicked() {
                                                if entry.is_dir {
                                                    nav_target = Some((
                                                        self.active_peer_id.clone(),
                                                        self.active_folder_id.clone(),
                                                        self.active_folder_label.clone(),
                                                        self.allow_upload,
                                                        entry.rel_path.clone(),
                                                        true,
                                                    ));
                                                } else {
                                                    open_preview_entry = Some(entry.clone());
                                                }
                                            }
                                            click_resp.context_menu(|ui| {
                                                if !self.selected.contains(&entry.rel_path) {
                                                    self.selected.clear();
                                                    self.selected.insert(entry.rel_path.clone());
                                                }
                                                if !entry.is_dir && ui.button("Vorschau öffnen").clicked() {
                                                    open_preview_entry = Some(entry.clone());
                                                    ui.close_menu();
                                                }
                                                if ui.button("Herunterladen").clicked() {
                                                    do_download = Some(self.selected_entries());
                                                    ui.close_menu();
                                                }
                                                if ui.button("Pfad kopieren").clicked() {
                                                    copy_path = Some(entry.rel_path.clone());
                                                    ui.close_menu();
                                                }
                                                if self.allow_upload && ui.button("Datei hier hochladen…").clicked() {
                                                    do_upload_pick = true;
                                                    ui.close_menu();
                                                }
                                            });
                                        }
                                    });
                                });
                            } else {
                                // Details table
                                egui::ScrollArea::vertical().id_salt("exp_details").show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let sort_btn = |ui: &mut egui::Ui, label: &str, col: SortCol, width: f32, sort_by: &mut SortCol, sort_asc: &mut bool| {
                                            let arrow = if *sort_by == col {
                                                if *sort_asc { " ▲" } else { " ▼" }
                                            } else {
                                                ""
                                            };
                                            if ui
                                                .add_sized(
                                                    [width, 22.0],
                                                    egui::Button::new(
                                                        RichText::new(format!("{label}{arrow}"))
                                                            .small()
                                                            .color(p.muted),
                                                    )
                                                    .frame(false),
                                                )
                                                .clicked()
                                            {
                                                if *sort_by == col {
                                                    *sort_asc = !*sort_asc;
                                                } else {
                                                    *sort_by = col;
                                                    *sort_asc = true;
                                                }
                                            }
                                        };
                                        let name_w = (ui.available_width() - 320.0).max(160.0);
                                        sort_btn(ui, "Name", SortCol::Name, name_w, &mut self.sort_by, &mut self.sort_asc);
                                        sort_btn(ui, "Geändert", SortCol::Modified, 120.0, &mut self.sort_by, &mut self.sort_asc);
                                        sort_btn(ui, "Typ", SortCol::Type, 95.0, &mut self.sort_by, &mut self.sort_asc);
                                        sort_btn(ui, "Größe", SortCol::Size, 85.0, &mut self.sort_by, &mut self.sort_asc);
                                    });
                                    ui.separator();

                                    for (idx, entry) in list.iter().enumerate() {
                                        let selected = self.selected.contains(&entry.rel_path);
                                        let name_w = (ui.available_width() - 320.0).max(160.0);
                                        let row_resp = egui::Frame::new()
                                            .fill(if selected {
                                                p.accent_soft
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .corner_radius(CornerRadius::same(4))
                                            .inner_margin(egui::Margin::symmetric(4, 4))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.add_sized(
                                                        [name_w, 18.0],
                                                        egui::Label::new(format!(
                                                            "{} {}",
                                                            entry_icon(entry),
                                                            entry.name
                                                        ))
                                                        .truncate(),
                                                    );
                                                    ui.add_sized(
                                                        [120.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(fmt_unix_time(
                                                                entry.modified_unix,
                                                            ))
                                                            .small()
                                                            .color(p.muted),
                                                        ),
                                                    );
                                                    ui.add_sized(
                                                        [95.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(file_type_label(entry))
                                                                .small()
                                                                .color(p.muted),
                                                        ),
                                                    );
                                                    ui.add_sized(
                                                        [85.0, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(if entry.is_dir {
                                                                String::new()
                                                            } else {
                                                                fmt_bytes(entry.size)
                                                            })
                                                            .small()
                                                            .color(p.muted),
                                                        ),
                                                    );
                                                });
                                            })
                                            .response;
                                        let click_resp = ui.interact(
                                            row_resp.rect,
                                            ui.id().with(("row", idx)),
                                            egui::Sense::click(),
                                        );
                                        if click_resp.clicked() {
                                            self.handle_select(&list, idx, ctrl, shift);
                                        }
                                        if click_resp.double_clicked() {
                                            if entry.is_dir {
                                                nav_target = Some((
                                                    self.active_peer_id.clone(),
                                                    self.active_folder_id.clone(),
                                                    self.active_folder_label.clone(),
                                                    self.allow_upload,
                                                    entry.rel_path.clone(),
                                                    true,
                                                ));
                                            } else {
                                                open_preview_entry = Some(entry.clone());
                                            }
                                        }
                                        click_resp.context_menu(|ui| {
                                            if !self.selected.contains(&entry.rel_path) {
                                                self.selected.clear();
                                                self.selected.insert(entry.rel_path.clone());
                                            }
                                            if !entry.is_dir && ui.button("Vorschau öffnen").clicked() {
                                                open_preview_entry = Some(entry.clone());
                                                ui.close_menu();
                                            }
                                            if ui.button("Herunterladen").clicked() {
                                                do_download = Some(self.selected_entries());
                                                ui.close_menu();
                                            }
                                            if ui.button("Pfad kopieren").clicked() {
                                                copy_path = Some(entry.rel_path.clone());
                                                ui.close_menu();
                                            }
                                            if self.allow_upload && ui.button("Datei hier hochladen…").clicked() {
                                                do_upload_pick = true;
                                                ui.close_menu();
                                            }
                                        });
                                    }
                                });
                            }
                        });
                });

                if let Some(err) = &self.error {
                    ui.label(RichText::new(err).color(p.err).small());
                }

                // Footer bar
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let status = if self.selected.is_empty() {
                        format!("{} Elemente", self.entries.len())
                    } else {
                        format!("{} Elemente · {} ausgewählt", self.entries.len(), self.selected.len())
                    };
                    ui.label(RichText::new(status).small().color(p.muted));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary_button(p, "↓ Herunterladen")).clicked() {
                            do_download = Some(self.selected_entries());
                        }
                        if ui.button("Ziel wählen…").clicked() {
                            let tx = self.tx.clone();
                            let ctx_c = ctx.clone();
                            std::thread::spawn(move || {
                                let picked = rfd::FileDialog::new()
                                    .pick_folder()
                                    .map(|p| p.to_string_lossy().into_owned());
                                let _ = tx.send(ExplorerMsg::PickedDownloadDir(picked));
                                ctx_c.request_repaint();
                            });
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut self.dl_dest)
                                .hint_text("Zielordner für Download")
                                .desired_width(240.0),
                        );
                    });
                });

                if let Some(idx) = hist_jump {
                    if idx >= 0 && (idx as usize) < self.history.len() {
                        self.hist_idx = idx;
                        let h = self.history[idx as usize].clone();
                        self.navigate_to(
                            state,
                            rt,
                            ctx,
                            h.peer_id,
                            h.folder_id,
                            h.folder_label,
                            h.allow_upload,
                            h.rel_path,
                            false,
                        );
                    }
                }
                if let Some((pid, fid, label, up, rel, push)) = nav_target {
                    self.navigate_to(state, rt, ctx, pid, fid, label, up, rel, push);
                }
                if let Some(entry) = open_preview_entry {
                    self.open_preview(state, rt, ctx, entry);
                }
                if let Some(path) = copy_path {
                    ctx.copy_text(path);
                    notify("Pfad kopiert.".into(), false);
                }
                if let Some(items) = do_download {
                    self.trigger_download(state, items, notify);
                }
                if do_upload_pick {
                    let tx = self.tx.clone();
                    let ctx_c = ctx.clone();
                    std::thread::spawn(move || {
                        let picked = rfd::FileDialog::new().pick_file();
                        let _ = tx.send(ExplorerMsg::PickedUploadFile(picked));
                        ctx_c.request_repaint();
                    });
                }
            });

        if close_win {
            self.open = false;
            self.preview.close();
        }

        // Preview modal
        if self.preview.open {
            let mut close_prev = false;
            let mut dl_prev: Option<FileEntry> = None;
            let title = self
                .preview
                .entry
                .as_ref()
                .map(|e| e.name.clone())
                .unwrap_or_else(|| "Vorschau".into());
            egui::Window::new(title)
                .id(egui::Id::new("maidsync_preview_window"))
                .collapsible(false)
                .resizable(true)
                .default_size([720.0, 520.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .frame(
                    egui::Frame::new()
                        .fill(p.panel)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::same(14)),
                )
                .show(ctx, |ui| {
                    let meta = if self.preview.loading {
                        format!("{} · Lade Vorschau…", fmt_bytes(self.preview.total_size))
                    } else if self.preview.truncated {
                        format!(
                            "{} · Gekürzte Vorschau (für ganze Datei herunterladen)",
                            fmt_bytes(self.preview.total_size)
                        )
                    } else {
                        fmt_bytes(self.preview.total_size)
                    };
                    ui.label(RichText::new(meta).small().color(p.muted));
                    ui.add_space(6.0);

                    let box_h = (ui.available_height() - 42.0).max(160.0);
                    egui::Frame::new()
                        .fill(p.bg)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.set_min_height(box_h);
                            if self.preview.loading {
                                ui.centered_and_justified(|ui| {
                                    ui.label(RichText::new("Lade…").color(p.muted));
                                });
                            } else if let Some(err) = &self.preview.error {
                                ui.centered_and_justified(|ui| {
                                    ui.label(RichText::new(err).color(p.err));
                                });
                            } else if let Some(tex) = &self.preview.texture {
                                let max_size = egui::vec2(ui.available_width(), box_h);
                                let tex_size = tex.size_vec2();
                                let scale = (max_size.x / tex_size.x)
                                    .min(max_size.y / tex_size.y)
                                    .min(1.0);
                                ui.centered_and_justified(|ui| {
                                    ui.add(egui::Image::new((tex.id(), tex_size * scale)));
                                });
                            } else if let Some(text) = &self.preview.text {
                                egui::ScrollArea::both()
                                    .max_height(box_h)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(text).monospace().small(),
                                            )
                                            .selectable(true),
                                        );
                                    });
                            } else {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new(
                                            "Keine Live-Vorschau für diesen Dateityp. Klicke unten auf „Jetzt herunterladen“.",
                                        )
                                        .color(p.muted),
                                    );
                                });
                            }
                        });

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(theme::primary_button(p, "↓ Jetzt herunterladen"))
                                .clicked()
                            {
                                dl_prev = self.preview.entry.clone();
                                close_prev = true;
                            }
                            if ui.button("Schließen").clicked() {
                                close_prev = true;
                            }
                        });
                    });
                });
            if close_prev {
                self.preview.close();
            }
            if let Some(entry) = dl_prev {
                self.trigger_download(state, vec![entry], notify);
            }
        }
    }

    fn handle_select(&mut self, list: &[FileEntry], idx: usize, ctrl: bool, shift: bool) {
        let Some(entry) = list.get(idx) else {
            return;
        };
        if shift {
            if let Some(last) = self.last_click_idx {
                let (s, e) = (last.min(idx), last.max(idx));
                if !ctrl {
                    self.selected.clear();
                }
                for item in &list[s..=e] {
                    self.selected.insert(item.rel_path.clone());
                }
                return;
            }
        }
        if ctrl {
            if !self.selected.remove(&entry.rel_path) {
                self.selected.insert(entry.rel_path.clone());
            }
            self.last_click_idx = Some(idx);
        } else {
            self.selected.clear();
            self.selected.insert(entry.rel_path.clone());
            self.last_click_idx = Some(idx);
        }
    }
}

impl Default for ExplorerState {
    fn default() -> Self {
        Self::new()
    }
}

fn parent_rel_path(rel: &str) -> String {
    let mut parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    parts.pop();
    parts.join("/")
}

fn entry_ext(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_text_ext(ext: &str) -> bool {
    matches!(
        ext,
        "txt" | "md" | "log" | "csv" | "json" | "toml" | "yaml" | "yml" | "rs" | "js" | "ts"
            | "css" | "html" | "ini" | "cfg"
    )
}

fn entry_icon(entry: &FileEntry) -> &'static str {
    if entry.is_dir {
        return "📁";
    }
    match entry_ext(&entry.name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => "🖼",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" => "🎬",
        "mp3" | "wav" | "ogg" | "flac" | "m4a" => "🎵",
        "zip" | "7z" | "rar" | "tar" | "gz" => "📦",
        _ => "📄",
    }
}

fn file_type_label(entry: &FileEntry) -> String {
    if entry.is_dir {
        return "Ordner".into();
    }
    let ext = entry_ext(&entry.name);
    if ext.is_empty() {
        "Datei".into()
    } else {
        format!("{}-Datei", ext.to_uppercase())
    }
}

pub fn fmt_bytes(b: u64) -> String {
    if b == 0 {
        return "0 B".into();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = b as f64;
    let mut i = 0;
    while val >= 1024.0 && i < UNITS.len() - 1 {
        val /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{val:.1} {}", UNITS[i])
    }
}

fn fmt_unix_time(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    // Simple UTC-free compact relative/date display without adding chrono.
    let days = secs / 86_400;
    let time_of_day = secs % 86_400;
    let h = time_of_day / 3600;
    let m = (time_of_day % 3600) / 60;
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{d:02}.{mo:02}.{y} {h:02}:{m:02}")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil_from_days algorithm.
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}
