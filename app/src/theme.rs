//! Design tokens and egui styling. See DESIGN.md for the reasoning.

use crate::eds;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle,
};
use std::sync::Arc;

/// Every color token of one theme. See DESIGN.md for the reasoning.
pub struct Palette {
    pub canvas: Color32,
    pub surface: Color32,
    pub raised: Color32,
    pub selected: Color32,
    pub sunken: Color32,
    pub line: Color32,
    pub line_field: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub muted: Color32,
    pub baton: Color32,
    /// Baton color for text: tuned so small labels keep their contrast.
    pub baton_text: Color32,
    /// An agent that waits for the user.
    pub waiting: Color32,
    pub done: Color32,
    pub brick: Color32,
    /// Background of selected text and tabs.
    pub selection: Color32,
    /// Background of the terminal's current search match.
    pub found: Color32,
    /// The terminal's 16 ANSI colors.
    pub ansi: [Color32; 16],
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const DARK: Palette = Palette {
    canvas: rgb(0x1d2027),
    surface: rgb(0x22262d),
    raised: rgb(0x2a2e37),
    selected: rgb(0x333844),
    sunken: rgb(0x191c21),
    line: rgb(0x383d48),
    line_field: rgb(0x7f8696),
    text: rgb(0xe7e9ee),
    text_2: rgb(0xc9cdd5),
    muted: rgb(0xa3aab5),
    baton: rgb(0xff6a3d),
    baton_text: rgb(0xff8255),
    waiting: rgb(0xe5b45a),
    done: rgb(0x56be82),
    brick: rgb(0xf4857a),
    selection: rgb(0x44506b),
    found: rgb(0x7a341f),
    ansi: [
        rgb(0x383d48),
        rgb(0xf06a5a),
        rgb(0x4fb57a),
        rgb(0xe5b45a),
        rgb(0x6aa3e8),
        rgb(0xc08ce0),
        rgb(0x4fb8c0),
        rgb(0xc9cdd5),
        rgb(0x7d8492),
        rgb(0xff8a75),
        rgb(0x74d098),
        rgb(0xf2cb7c),
        rgb(0x8fbcf5),
        rgb(0xd4abef),
        rgb(0x7ad3d9),
        rgb(0xe7e9ee),
    ],
};

/// Light theme: same roles, every text color >= 4.5:1 on its surface.
pub const LIGHT: Palette = Palette {
    canvas: rgb(0xf4f5f7),
    surface: rgb(0xeceef2),
    raised: rgb(0xffffff),
    selected: rgb(0xe2e5eb),
    sunken: rgb(0xfbfbfc),
    line: rgb(0xd5d9e0),
    line_field: rgb(0x798093),
    text: rgb(0x1a1d23),
    text_2: rgb(0x3a404a),
    muted: rgb(0x5b6270),
    baton: rgb(0xc8401a),
    baton_text: rgb(0xb83a16),
    waiting: rgb(0x805300),
    done: rgb(0x1e7444),
    brick: rgb(0xb42318),
    selection: rgb(0xc9d6ee),
    found: rgb(0xf6c7b4),
    ansi: [
        rgb(0x1a1d23),
        rgb(0xb42318),
        rgb(0x1e7444),
        rgb(0x8a5a00),
        rgb(0x1f5fbf),
        rgb(0x7b3fb0),
        rgb(0x0e6e78),
        rgb(0x5b6270),
        rgb(0x6b7280),
        rgb(0xc8401a),
        rgb(0x277a4c),
        rgb(0x946000),
        rgb(0x2f6fd0),
        rgb(0x8e4fc4),
        rgb(0x167f8a),
        rgb(0x1a1d23),
    ],
};

/// The palette in use, and whether it is a light one.
static ACTIVE: std::sync::RwLock<(&Palette, bool)> = std::sync::RwLock::new((&DARK, false));

fn active() -> (&'static Palette, bool) {
    *ACTIVE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The active palette.
pub fn palette() -> &'static Palette {
    active().0
}

pub fn is_light() -> bool {
    active().1
}

/// Switches to `palette` and restyles egui to match. The palette stays in
/// memory for good: the user switches a few times, and every token read is a
/// plain reference.
pub fn set(ctx: &egui::Context, palette: Palette, light: bool) {
    *ACTIVE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = (Box::leak(Box::new(palette)), light);
    apply_style(ctx);
}

#[cfg(test)]
pub fn set_light(ctx: &egui::Context, on: bool) {
    set(ctx, if on { LIGHT } else { DARK }, on);
}

// Graphite with one accent: the vermilion baton marks what is running or next.
// Each token reads the active palette, so the light theme switches at once.
#[allow(non_snake_case, reason = "tokens keep their constant-style names")]
mod tokens {
    use super::{Color32, palette};
    pub fn CANVAS() -> Color32 {
        palette().canvas
    }
    pub fn SURFACE() -> Color32 {
        palette().surface
    }
    pub fn RAISED() -> Color32 {
        palette().raised
    }
    pub fn SELECTED() -> Color32 {
        palette().selected
    }
    pub fn SUNKEN() -> Color32 {
        palette().sunken
    }
    pub fn LINE() -> Color32 {
        palette().line
    }
    pub fn LINE_FIELD() -> Color32 {
        palette().line_field
    }
    pub fn TEXT() -> Color32 {
        palette().text
    }
    pub fn TEXT_2() -> Color32 {
        palette().text_2
    }
    pub fn MUTED() -> Color32 {
        palette().muted
    }
    pub fn BATON() -> Color32 {
        palette().baton
    }
    pub fn BATON_TEXT() -> Color32 {
        palette().baton_text
    }
    pub fn WAITING() -> Color32 {
        palette().waiting
    }
    pub fn DONE() -> Color32 {
        palette().done
    }
    pub fn BRICK() -> Color32 {
        palette().brick
    }
}
pub use tokens::*;

pub const R_CONTROL: u8 = eds::RADIUS_MD as u8;
pub const R_CARD: u8 = eds::RADIUS_LG as u8;
/// The least height of anything to click.
pub const CONTROL_H: f32 = eds::CONTROL_HEIGHT_SM;
pub const SPINE: f32 = 3.0;

/// Font family for titles (Inter SemiBold).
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
    // Medium, not Regular: its thinner strokes fall between two pixels at
    // common scales (1.25) and look faded.
    add(
        &mut defs,
        "sans",
        include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    );
    add(
        &mut defs,
        "sans-semibold",
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    );
    add(
        &mut defs,
        "mono",
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    );
    // For the scripts and symbols the two above leave out.
    add(
        &mut defs,
        "noto",
        include_bytes!("../assets/fonts/NotoSans-Regular.ttf"),
    );
    add(
        &mut defs,
        "noto-mono",
        include_bytes!("../assets/fonts/NotoSansMono-Regular.ttf"),
    );
    // Ours first; egui's bundled fonts stay as fallbacks for symbols and emoji.
    defs.families
        .entry(FontFamily::Proportional)
        .or_default()
        .splice(0..0, ["sans".into(), "noto".into()]);
    defs.families
        .entry(FontFamily::Monospace)
        .or_default()
        .splice(0..0, ["mono".into(), "noto-mono".into()]);
    let mut title_stack = vec!["sans-semibold".to_string()];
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
    apply_style(ctx);
}

/// Styles egui from the active palette.
fn apply_style(ctx: &egui::Context) {
    let theme = if is_light() {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    ctx.set_theme(theme);
    ctx.style_mut_of(theme, |s| {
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
        sp.interact_size.y = CONTROL_H;
        sp.window_margin = Margin::same(12);
        sp.menu_margin = Margin::same(6);

        let v = &mut s.visuals;
        v.dark_mode = !is_light();
        v.override_text_color = None;
        v.panel_fill = SURFACE();
        v.window_fill = RAISED();
        v.extreme_bg_color = SUNKEN();
        v.faint_bg_color = RAISED();
        v.window_stroke = Stroke::new(1.0, LINE());
        v.window_corner_radius = CornerRadius::same(R_CARD);
        v.menu_corner_radius = CornerRadius::same(R_CARD);
        // Selected tabs and text sit on slate: the baton stays for running work.
        v.selection.bg_fill = palette().selection;
        v.selection.stroke = Stroke::new(1.0, TEXT());
        v.hyperlink_color = TEXT_2();
        v.warn_fg_color = BRICK();
        v.error_fg_color = BRICK();
        v.text_cursor.stroke = Stroke::new(2.0, BATON());

        let w = &mut v.widgets;
        let cr = CornerRadius::same(R_CONTROL);
        w.noninteractive.bg_fill = SURFACE();
        w.noninteractive.weak_bg_fill = SURFACE();
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE());
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT());
        w.noninteractive.corner_radius = cr;
        w.inactive.bg_fill = RAISED();
        w.inactive.weak_bg_fill = RAISED();
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT_2());
        w.inactive.corner_radius = cr;
        w.hovered.bg_fill = SELECTED();
        w.hovered.weak_bg_fill = SELECTED();
        w.hovered.bg_stroke = Stroke::new(1.0, LINE_FIELD());
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT());
        w.hovered.corner_radius = cr;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = palette().selection;
        w.active.weak_bg_fill = palette().selection;
        w.active.bg_stroke = Stroke::new(1.0, BATON());
        w.active.fg_stroke = Stroke::new(1.0, TEXT());
        w.active.corner_radius = cr;
        w.active.expansion = 0.0;
        w.open = w.active;
    });
}

/// Runs `add` with inactive widgets outlined in the field color. Checkboxes
/// and radio buttons have no other edge on raised panels; buttons keep their
/// borderless look because only this scope changes.
pub fn with_marks<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, LINE_FIELD());
        add(ui)
    })
    .inner
}

/// A text field with an edge: its fill alone is too close to the panels'.
pub fn field(ui: &mut egui::Ui, edit: egui::TextEdit) -> egui::Response {
    with_marks(ui, |ui| ui.add(edit))
}

/// A button for a card or a row: small text, but as tall as any other.
pub fn compact_button(text: &str) -> egui::Button<'static> {
    let button = egui::Button::new(egui::RichText::new(text).small());
    let button = button.min_size(egui::vec2(CONTROL_H, CONTROL_H));
    // Words need an edge to read as a button on a card of the same fill; an
    // arrow or a cross reads as one already.
    if text.chars().count() > 1 {
        button.stroke(Stroke::new(1.0, LINE_FIELD()))
    } else {
        button
    }
}

/// A color as CSS writes it, for the pages Relay serves.
pub fn css(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// The primary button: the one accent action of a view.
pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(CANVAS()).font(title(14.0)))
        .fill(BATON())
        .corner_radius(R_CONTROL)
}

/// The frame every dialog uses: room around the content and a card edge.
pub fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(RAISED())
        .stroke(egui::Stroke::new(1.0, LINE()))
        .corner_radius(R_CARD)
        .inner_margin(20)
}

/// Empty-state block: one line that says what goes here and how to start.
pub fn empty_state(ui: &mut egui::Ui, line: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        ui.label(egui::RichText::new(line).color(TEXT_2()));
        ui.add_space(12.0);
    });
}

/// The Relay mark: a baton tilted 30 degrees, in the accent color.
pub fn paint_baton(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let c = rect.center();
    let d = egui::vec2(30f32.to_radians().cos(), -30f32.to_radians().sin()) * size * 0.34;
    ui.painter()
        .line_segment([c - d, c + d], Stroke::new(size * 0.2, BATON()));
}

/// Agent state: a dot and a word inside an outlined pill, so the state never
/// depends on color alone.
pub fn status_pill(ui: &mut egui::Ui, text: &str, dot: Color32) -> egui::Response {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, LINE_FIELD()))
        .corner_radius(R_CONTROL)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // In a right-to-left bar items run backwards: add the text first
                // so the dot still leads.
                let rtl = ui.layout().prefer_right_to_left();
                if rtl {
                    ui.label(egui::RichText::new(text).small().color(TEXT_2()));
                }
                let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot);
                if !rtl {
                    ui.label(egui::RichText::new(text).small().color(TEXT_2()));
                }
            });
        })
        .response
}

/// The window icon: packaging/relay-ade.svg rendered to raw 64x64 RGBA with
/// `rsvg-convert -w 64 packaging/relay-ade.svg | magick png:- -depth 8 rgba:app/assets/icon-64.rgba`.
pub fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/icon-64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}

/// A spinner that asks for ten frames a second. egui's own asks for every
/// frame, and a leg can run for hours.
pub fn spinner(ui: &mut egui::Ui) {
    const SIZE: f32 = 14.0;
    const STEPS: u64 = 10;
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(SIZE), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let wait = std::time::Duration::from_millis(1000 / STEPS);
    ui.ctx().request_repaint_after(wait);
    let turn = ui
        .input(|i| (i.time * STEPS as f64).floor() / STEPS as f64)
        .fract() as f32;
    let points = (0..=20)
        .map(|n| {
            let angle = (turn + n as f32 / 27.0) * std::f32::consts::TAU;
            rect.center() + egui::Vec2::angled(angle) * (SIZE / 2.0 - 2.0)
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(points, egui::Stroke::new(2.0, BATON())));
}
