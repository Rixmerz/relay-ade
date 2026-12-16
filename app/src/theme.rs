//! Design tokens and egui styling. See DESIGN.md for the reasoning.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle,
};
use std::sync::Arc;

pub const CANVAS: Color32 = Color32::from_rgb(0x1a, 0x18, 0x16);
pub const SURFACE: Color32 = Color32::from_rgb(0x21, 0x1e, 0x1b);
pub const RAISED: Color32 = Color32::from_rgb(0x2b, 0x28, 0x24);
pub const SUNKEN: Color32 = Color32::from_rgb(0x16, 0x14, 0x12);
pub const LINE: Color32 = Color32::from_rgb(0x3a, 0x35, 0x30);
pub const LINE_FIELD: Color32 = Color32::from_rgb(0x75, 0x6c, 0x61);
pub const TEXT: Color32 = Color32::from_rgb(0xed, 0xe6, 0xdc);
pub const TEXT_2: Color32 = Color32::from_rgb(0xb8, 0xae, 0xa1);
pub const MUTED: Color32 = Color32::from_rgb(0xa0, 0x96, 0x89);
pub const AMBER: Color32 = Color32::from_rgb(0xe9, 0xa2, 0x3b);
pub const SAGE: Color32 = Color32::from_rgb(0x93, 0xb8, 0x85);
pub const BRICK: Color32 = Color32::from_rgb(0xe5, 0x7a, 0x68);

pub const R_CONTROL: u8 = 4;
pub const R_CARD: u8 = 6;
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
        v.selection.bg_fill = AMBER.gamma_multiply(0.28);
        v.selection.stroke = Stroke::new(1.0, AMBER);
        v.hyperlink_color = AMBER;
        v.warn_fg_color = AMBER;
        v.error_fg_color = BRICK;
        v.text_cursor.stroke = Stroke::new(2.0, AMBER);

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
        w.hovered.bg_fill = Color32::from_rgb(0x36, 0x32, 0x2d);
        w.hovered.weak_bg_fill = Color32::from_rgb(0x36, 0x32, 0x2d);
        w.hovered.bg_stroke = Stroke::new(1.0, LINE_FIELD);
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.corner_radius = cr;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = Color32::from_rgb(0x40, 0x3b, 0x35);
        w.active.weak_bg_fill = Color32::from_rgb(0x40, 0x3b, 0x35);
        w.active.bg_stroke = Stroke::new(1.0, AMBER);
        w.active.fg_stroke = Stroke::new(1.0, TEXT);
        w.active.corner_radius = cr;
        w.active.expansion = 0.0;
        w.open = w.active;
    });
}

/// A primary (amber) button: the one accent action of a view.
pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(CANVAS).font(title(14.0)))
        .fill(AMBER)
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
