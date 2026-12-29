use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub sidebar: Color32,
    pub panel: Color32,
    pub panel2: Color32,
    pub panel3: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub accent_ink: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub err: Color32,
    pub err_soft: Color32,
}

pub fn palette_for(theme: &str) -> Palette {
    match theme {
        "arctic" => Palette {
            bg: Color32::from_rgb(0x0b, 0x11, 0x17),
            sidebar: Color32::from_rgb(0x0e, 0x16, 0x1f),
            panel: Color32::from_rgb(0x12, 0x1c, 0x27),
            panel2: Color32::from_rgb(0x18, 0x25, 0x34),
            panel3: Color32::from_rgb(0x20, 0x31, 0x44),
            border: Color32::from_rgb(0x26, 0x39, 0x4e),
            text: Color32::from_rgb(0xe8, 0xf4, 0xfc),
            muted: Color32::from_rgb(0x82, 0xa0, 0xba),
            accent: Color32::from_rgb(0x56, 0xcc, 0xf2),
            accent_hover: Color32::from_rgb(0x7a, 0xd8, 0xf7),
            accent_soft: Color32::from_rgba_unmultiplied(0x56, 0xcc, 0xf2, 38),
            accent_ink: Color32::from_rgb(0x04, 0x15, 0x1e),
            ok: Color32::from_rgb(0x34, 0xd3, 0x99),
            ok_soft: Color32::from_rgba_unmultiplied(0x34, 0xd3, 0x99, 28),
            err: Color32::from_rgb(0xf8, 0x71, 0x71),
            err_soft: Color32::from_rgba_unmultiplied(0xf8, 0x71, 0x71, 28),
        },
        "warm" => Palette {
            bg: Color32::from_rgb(0x11, 0x10, 0x10),
            sidebar: Color32::from_rgb(0x16, 0x14, 0x13),
            panel: Color32::from_rgb(0x1b, 0x18, 0x17),
            panel2: Color32::from_rgb(0x24, 0x20, 0x1e),
            panel3: Color32::from_rgb(0x2e, 0x29, 0x26),
            border: Color32::from_rgb(0x35, 0x2f, 0x2b),
            text: Color32::from_rgb(0xf1, 0xec, 0xe8),
            muted: Color32::from_rgb(0xa1, 0x96, 0x8e),
            accent: Color32::from_rgb(0xf0, 0xa8, 0x54),
            accent_hover: Color32::from_rgb(0xf5, 0xbc, 0x78),
            accent_soft: Color32::from_rgba_unmultiplied(0xf0, 0xa8, 0x54, 40),
            accent_ink: Color32::from_rgb(0x1e, 0x12, 0x04),
            ok: Color32::from_rgb(0x4a, 0xde, 0x80),
            ok_soft: Color32::from_rgba_unmultiplied(0x4a, 0xde, 0x80, 28),
            err: Color32::from_rgb(0xf8, 0x71, 0x71),
            err_soft: Color32::from_rgba_unmultiplied(0xf8, 0x71, 0x71, 28),
        },
        _ => Palette {
            // obsidian (default)
            bg: Color32::from_rgb(0x0c, 0x10, 0x15),
            sidebar: Color32::from_rgb(0x11, 0x16, 0x1d),
            panel: Color32::from_rgb(0x15, 0x1b, 0x23),
            panel2: Color32::from_rgb(0x1c, 0x24, 0x30),
            panel3: Color32::from_rgb(0x24, 0x2f, 0x3e),
            border: Color32::from_rgb(0x28, 0x33, 0x44),
            text: Color32::from_rgb(0xe7, 0xed, 0xf5),
            muted: Color32::from_rgb(0x8b, 0x9b, 0xb0),
            accent: Color32::from_rgb(0x3b, 0x9e, 0xff),
            accent_hover: Color32::from_rgb(0x5e, 0xb0, 0xff),
            accent_soft: Color32::from_rgba_unmultiplied(0x3b, 0x9e, 0xff, 38),
            accent_ink: Color32::from_rgb(0x06, 0x12, 0x20),
            ok: Color32::from_rgb(0x2e, 0xcc, 0x71),
            ok_soft: Color32::from_rgba_unmultiplied(0x2e, 0xcc, 0x71, 26),
            err: Color32::from_rgb(0xef, 0x5b, 0x50),
            err_soft: Color32::from_rgba_unmultiplied(0xef, 0x5b, 0x50, 26),
        },
    }
}

pub fn apply_theme(ctx: &egui::Context, theme: &str) -> Palette {
    let p = palette_for(theme);
    let mut visuals = Visuals::dark();
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.panel;
    visuals.extreme_bg_color = p.bg;
    visuals.faint_bg_color = p.panel2;
    visuals.code_bg_color = p.bg;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);
    visuals.window_stroke = Stroke::new(1.0_f32, p.border);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(8);

    let r = CornerRadius::same(8);
    visuals.widgets.noninteractive.bg_fill = p.panel;
    visuals.widgets.noninteractive.weak_bg_fill = p.panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = p.panel2;
    visuals.widgets.inactive.weak_bg_fill = p.panel2;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = p.panel3;
    visuals.widgets.hovered.weak_bg_fill = p.panel3;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.hovered.corner_radius = r;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.active.corner_radius = r;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(16);
    ctx.set_style(style);

    p
}

pub fn primary_button(p: Palette, label: &str) -> egui::Button<'_> {
    egui::Button::new(
        egui::RichText::new(label)
            .color(p.accent_ink)
            .strong(),
    )
    .fill(p.accent)
    .stroke(Stroke::new(1.0_f32, p.accent))
    .corner_radius(CornerRadius::same(8))
}

pub fn danger_button(p: Palette, label: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).color(p.err))
        .fill(p.err_soft)
        .stroke(Stroke::new(1.0_f32, p.err.linear_multiply(0.5)))
        .corner_radius(CornerRadius::same(8))
}

pub fn chip(ui: &mut egui::Ui, label: &str, fg: Color32, bg: Color32, border: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(11.5).color(fg));
        });
}

pub fn status_dot(ui: &mut egui::Ui, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), size * 0.5, color);
}

pub fn card_frame(p: Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(14))
}

pub fn compact_card_frame(p: Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.panel2)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
}
