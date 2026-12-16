//! Design tokens and egui styling. See DESIGN.md for the reasoning.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle,
};
use std::sync::Arc;

// Graphite with one accent: the vermilion baton marks what is running or next.
pub const CANVAS: Color32 = Color32::from_rgb(0x12, 0x14, 0x18);
pub const SURFACE: Color32 = Color32::from_rgb(0x16, 0x19, 0x1e);
pub const RAISED: Color32 = Color32::from_rgb(0x1c, 0x1f, 0x26);
pub const SELECTED: Color32 = Color32::from_rgb(0x23, 0x27, 0x30);
pub const SUNKEN: Color32 = Color32::from_rgb(0x0e, 0x10, 0x13);
pub const LINE: Color32 = Color32::from_rgb(0x26, 0x2a, 0x32);
pub const LINE_FIELD: Color32 = Color32::from_rgb(0x6b, 0x72, 0x80);
pub const TEXT: Color32 = Color32::from_rgb(0xe7, 0xe9, 0xee);
pub const TEXT_2: Color32 = Color32::from_rgb(0xc9, 0xcd, 0xd5);
pub const MUTED: Color32 = Color32::from_rgb(0x9b, 0xa2, 0xae);
pub const BATON: Color32 = Color32::from_rgb(0xff, 0x6a, 0x3d);
/// Baton color for text: a step lighter so small labels keep their contrast.
pub const BATON_TEXT: Color32 = Color32::from_rgb(0xff, 0x7a, 0x4d);
pub const DONE: Color32 = Color32::from_rgb(0x4f, 0xb5, 0x7a);
pub const BRICK: Color32 = Color32::from_rgb(0xf0, 0x7a, 0x6e);

pub const R_CONTROL: u8 = 6;
pub const R_CARD: u8 = 8;
pub const SPINE: f32 = 3.0;

/// Font family for titles (Noto Sans Medium).
pub fn title_family() -> FontFamily {
    FontFamily::Name("title".into())
}

pub fn title(size: f32) -> FontId {
    FontId::new(size, title_family())
}

fn install_fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let add = |defs: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        defs.font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(
        &mut defs,
        "sans",
        include_bytes!("../assets/fonts/NotoSans-Regular.ttf"),
    );
    add(
        &mut defs,
        "sans-medium",
        include_bytes!("../assets/fonts/NotoSans-Medium.ttf"),
    );
    add(
        &mut defs,
        "mono",
        include_bytes!("../assets/fonts/NotoSansMono-Regular.ttf"),
    );
    // Ours first; egui's bundled fonts stay as fallbacks for symbols and emoji.
    defs.families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "sans".into());
    defs.families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "mono".into());
    let mut title_stack = vec!["sans-medium".to_string()];
    title_stack.extend(
        defs.families[&FontFamily::Proportional]
            .iter()
            .skip(1)
            .cloned(),
    );
    defs.families.insert(title_family(), title_stack);
    crate::fonts::add_system_fallbacks(&mut defs);
    crate::fonts::add_terminal_fonts(&mut defs);
    ctx.set_fonts(defs);
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Heading, title(15.0)),
            (TextStyle::Monospace, FontId::monospace(14.0)),
        ]
        .into();
        let sp = &mut s.spacing;
        sp.item_spacing = egui::vec2(8.0, 6.0);
        sp.button_padding = egui::vec2(10.0, 5.0);
        sp.interact_size.y = 24.0;
        sp.window_margin = Margin::same(12);
        sp.menu_margin = Margin::same(6);

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = SURFACE;
        v.window_fill = RAISED;
        v.extreme_bg_color = SUNKEN;
        v.faint_bg_color = RAISED;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(R_CARD);
        v.menu_corner_radius = CornerRadius::same(R_CARD);
        // Selected tabs and text sit on slate: the baton stays for running work.
        v.selection.bg_fill = Color32::from_rgb(0x3a, 0x46, 0x60);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.hyperlink_color = BATON;
        v.warn_fg_color = BATON;
        v.error_fg_color = BRICK;
        v.text_cursor.stroke = Stroke::new(2.0, BATON);

        let w = &mut v.widgets;
        let cr = CornerRadius::same(R_CONTROL);
        w.noninteractive.bg_fill = SURFACE;
        w.noninteractive.weak_bg_fill = SURFACE;
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = cr;
        w.inactive.bg_fill = RAISED;
        w.inactive.weak_bg_fill = RAISED;
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT_2);
        w.inactive.corner_radius = cr;
        w.hovered.bg_fill = SELECTED;
        w.hovered.weak_bg_fill = SELECTED;
        w.hovered.bg_stroke = Stroke::new(1.0, LINE_FIELD);
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.corner_radius = cr;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = Color32::from_rgb(0x2c, 0x31, 0x3b);
        w.active.weak_bg_fill = Color32::from_rgb(0x2c, 0x31, 0x3b);
        w.active.bg_stroke = Stroke::new(1.0, BATON);
        w.active.fg_stroke = Stroke::new(1.0, TEXT);
        w.active.corner_radius = cr;
        w.active.expansion = 0.0;
        w.open = w.active;
    });
}

/// A primary (amber) button: the one accent action of a view.
pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(CANVAS).font(title(14.0)))
        .fill(BATON)
        .corner_radius(R_CONTROL)
}

/// Draws the stack glyph: three offset card outlines. Used in empty states.
pub fn paint_stack(painter: &egui::Painter, center: egui::Pos2, w: f32) {
    let h = w * 0.62;
    for i in 0..3 {
        let o = (2 - i) as f32 * 7.0;
        let r = egui::Rect::from_center_size(center + egui::vec2(o, -o), egui::vec2(w, h));
        painter.rect_filled(r, R_CARD, SURFACE);
        let stroke = if i == 2 {
            Stroke::new(1.5, LINE_FIELD)
        } else {
            Stroke::new(1.0, LINE)
        };
        painter.rect_stroke(r, R_CARD, stroke, egui::StrokeKind::Inside);
    }
}

/// Empty-state block: the stack glyph and one line of guidance.
pub fn empty_state(ui: &mut egui::Ui, line: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(96.0, 72.0), egui::Sense::hover());
        paint_stack(ui.painter(), rect.center(), 64.0);
        ui.add_space(8.0);
        ui.label(egui::RichText::new(line).color(MUTED));
        ui.add_space(24.0);
    });
}

/// The Relay mark: a baton tilted 30 degrees, in the accent color.
pub fn paint_baton(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let c = rect.center();
    let d = egui::vec2(30f32.to_radians().cos(), -30f32.to_radians().sin()) * size * 0.34;
    ui.painter()
        .line_segment([c - d, c + d], Stroke::new(size * 0.2, BATON));
}

/// Agent state: a dot and a word inside an outlined pill, so the state never
/// depends on color alone.
pub fn status_pill(ui: &mut egui::Ui, text: &str, dot: Color32) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, LINE_FIELD))
        .corner_radius(R_CONTROL)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // In a right-to-left bar items run backwards: add the text first
                // so the dot still leads.
                let rtl = ui.layout().prefer_right_to_left();
                if rtl {
                    ui.label(egui::RichText::new(text).small().color(TEXT_2));
                }
                let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot);
                if !rtl {
                    ui.label(egui::RichText::new(text).small().color(TEXT_2));
                }
            });
        });
}

/// The window icon, drawn in code so no image file ships: the baton on a
/// graphite tile, as in packaging/relay.svg.
pub fn window_icon(size: u32) -> egui::IconData {
    let n = size as f32;
    let (sin, cos) = (30f32.to_radians().sin(), 30f32.to_radians().cos());
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            // Rotate into the baton's frame: a capsule along the x axis.
            let (dx, dy) = (x as f32 + 0.5 - n / 2.0, y as f32 + 0.5 - n / 2.0);
            let (u, v) = (dx * cos - dy * sin, dx * sin + dy * cos);
            let half = n * 0.34;
            let r = n * 0.078;
            let du = (u.abs() - (half - r)).max(0.0);
            let inside = du * du + v * v <= r * r;
            let [cr, cg, cb, _] = if inside { BATON } else { CANVAS }.to_array();
            rgba.extend([cr, cg, cb, 255]);
        }
    }
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}
