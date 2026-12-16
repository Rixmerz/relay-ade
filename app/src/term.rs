//! A terminal emulator widget: alacritty_terminal does PTY + parsing, egui paints the grid.

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use eframe::egui::{self, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Vec2};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

const FONT_SIZE: f32 = 14.0;
const BG: Color32 = crate::theme::CANVAS;
const FG: Color32 = crate::theme::TEXT;
/// Selected text sits on a dark amber: the accent hue, deep enough that text
/// keeps its contrast, and distinct from the gray Claude paints behind prompts.
const SELECTION_BG: Color32 = Color32::from_rgb(0x6b, 0x4a, 0x1a);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Clone)]
struct Listener {
    ctx: egui::Context,
    writer: Arc<OnceLock<EventLoopSender>>,
    exited: Arc<AtomicBool>,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::Wakeup | TermEvent::Title(_) | TermEvent::Bell => self.ctx.request_repaint(),
            // Replies to terminal queries (cursor position, device attributes).
            TermEvent::PtyWrite(s) => {
                if let Some(w) = self.writer.get() {
                    let _ = w.send(Msg::Input(Cow::Owned(s.into_bytes())));
                }
            }
            TermEvent::Exit | TermEvent::ChildExit(_) => {
                self.exited.store(true, Ordering::Relaxed);
                self.ctx.request_repaint();
            }
            _ => {}
        }
    }
}

pub struct Launch {
    pub cwd: PathBuf,
    /// `None` runs the user's login shell.
    pub program: Option<(String, Vec<String>)>,
    pub env: HashMap<String, String>,
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    writer: EventLoopSender,
    exited: Arc<AtomicBool>,
    size: Size,
}

impl Terminal {
    pub fn spawn(ctx: &egui::Context, launch: Launch, id: u64) -> std::io::Result<Self> {
        let size = Size {
            cols: 100,
            lines: 30,
        };
        let writer_slot = Arc::new(OnceLock::new());
        let exited = Arc::new(AtomicBool::new(false));
        let listener = Listener {
            ctx: ctx.clone(),
            writer: writer_slot.clone(),
            exited: exited.clone(),
        };
        let config = Config {
            scrolling_history: 10_000,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));

        let mut env = launch.env;
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        let opts = Options {
            shell: launch.program.map(|(p, a)| Shell::new(p, a)),
            working_directory: Some(launch.cwd),
            drain_on_exit: true,
            env,
        };
        let pty = tty::new(&opts, window_size(size, Vec2::new(8.0, 16.0)), id)?;
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let writer = event_loop.channel();
        let _ = writer_slot.set(writer.clone());
        event_loop.spawn();
        Ok(Self {
            term,
            writer,
            exited,
            size,
        })
    }

    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// A handle that can write to the PTY from another thread.
    pub fn writer(&self) -> PtyWriter {
        PtyWriter(self.writer.clone())
    }

    fn write(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.writer.send(Msg::Input(Cow::Owned(bytes.into())));
    }

    fn resize(&mut self, size: Size, cell: Vec2) {
        if size == self.size || size.cols < 2 || size.lines < 2 {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        let _ = self.writer.send(Msg::Resize(window_size(size, cell)));
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let font = FontId::monospace(FONT_SIZE);
        let cell = ui.fonts_mut(|f| Vec2::new(f.glyph_width(&font, 'M'), f.row_height(&font)));
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        self.handle_selection(&resp, rect, cell);
        let size = Size {
            cols: (rect.width() / cell.x).floor().max(1.0) as usize,
            lines: (rect.height() / cell.y).floor().max(1.0) as usize,
        };
        self.resize(size, cell);
        if resp.has_focus() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    resp.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            self.handle_input(ui);
        }
        if resp.hovered() {
            self.handle_scroll(ui);
        }
        self.paint(ui, rect, cell, &font, resp.has_focus());
        resp
    }

    fn handle_scroll(&mut self, ui: &egui::Ui) {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        let cell_h = FONT_SIZE * 1.3;
        let lines = (dy / cell_h).round() as i32;
        if lines == 0 {
            return;
        }
        let mode = *self.term.lock().mode();
        if mode.contains(TermMode::ALT_SCREEN) {
            let seq = if lines > 0 { "\x1b[A" } else { "\x1b[B" };
            self.write(seq.repeat(lines.unsigned_abs() as usize));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
    }

    /// The grid cell under `pos`, and which half of it.
    fn point_at(&self, pos: Pos2, rect: Rect, cell: Vec2) -> (Point, Side) {
        let offset = self.term.lock().grid().display_offset() as i32;
        let x = ((pos.x - rect.min.x) / cell.x).max(0.0);
        let col = (x as usize).min(self.size.cols.saturating_sub(1));
        let row = (((pos.y - rect.min.y) / cell.y).max(0.0) as i32).min(self.size.lines as i32 - 1);
        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (Point::new(Line(row - offset), Column(col)), side)
    }

    /// Mouse drag selects text; a plain click clears the selection.
    fn handle_selection(&mut self, resp: &egui::Response, rect: Rect, cell: Vec2) {
        let Some(pos) = resp.interact_pointer_pos() else {
            return;
        };
        let (point, side) = self.point_at(pos, rect, cell);
        let mut term = self.term.lock();
        if resp.drag_started() {
            // egui reports the drag once the pointer has moved past its threshold;
            // anchor where the button went down, or the first cells are lost.
            let origin = resp.ctx.input(|i| i.pointer.press_origin()).unwrap_or(pos);
            drop(term);
            let (start, start_side) = self.point_at(origin, rect, cell);
            let mut term = self.term.lock();
            let mut sel = Selection::new(SelectionType::Simple, start, start_side);
            sel.update(point, side);
            term.selection = Some(sel);
        } else if resp.dragged() {
            if let Some(sel) = term.selection.as_mut() {
                sel.update(point, side);
            }
        } else if resp.clicked() {
            term.selection = None;
        }
    }

    fn handle_input(&mut self, ui: &egui::Ui) {
        let mut events = ui.input(|i| i.events.clone());
        // Ctrl+C with text selected copies it; without a selection it stays SIGINT.
        let copy = events.iter().any(|e| matches!(e, egui::Event::Copy));
        let selected = copy
            .then(|| self.term.lock().selection_to_string())
            .flatten()
            .filter(|t| !t.is_empty());
        if let Some(text) = selected {
            ui.ctx().copy_text(text);
            self.term.lock().selection = None;
            events.retain(|e| !matches!(e, egui::Event::Copy));
        }
        let mode = *self.term.lock().mode();
        let typed = input_bytes(&events, mode);
        if !typed.is_empty() {
            self.term.lock().selection = None;
        }
        for b in typed {
            self.term.lock().scroll_display(Scroll::Bottom);
            self.write(b);
        }
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, cell: Vec2, font: &FontId, focused: bool) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, BG);
        let term = self.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let selection = content.selection;
        let mut runs: Vec<(Pos2, String, Color32)> = Vec::new();

        for indexed in content.display_iter {
            let c = indexed.cell;
            if c.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let row = indexed.point.line.0 + offset;
            let pos =
                rect.min + Vec2::new(indexed.point.column.0 as f32 * cell.x, row as f32 * cell.y);
            let (mut fg, mut bg) = (resolve(c.fg, colors, true), resolve(c.bg, colors, false));
            if c.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if c.flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.6);
            }
            if selection.is_some_and(|r| r.contains(indexed.point)) {
                bg = SELECTION_BG;
            }
            if bg != BG {
                let w = if c.flags.contains(Flags::WIDE_CHAR) {
                    2.0
                } else {
                    1.0
                };
                painter.rect_filled(
                    Rect::from_min_size(pos, Vec2::new(cell.x * w, cell.y)),
                    0.0,
                    bg,
                );
            }
            if c.c == ' ' || c.flags.contains(Flags::HIDDEN) {
                continue;
            }
            let wide = c.flags.contains(Flags::WIDE_CHAR);
            match runs.last_mut() {
                Some((p, s, col))
                    if !wide
                        && *col == fg
                        && p.y == pos.y
                        && (p.x + s.chars().count() as f32 * cell.x - pos.x).abs() < 0.5 =>
                {
                    s.push(c.c);
                }
                _ => runs.push((pos, c.c.to_string(), fg)),
            }
        }
        for (pos, text, color) in runs {
            painter.text(pos, egui::Align2::LEFT_TOP, text, font.clone(), color);
        }
        paint_cursor(&painter, &content.cursor, offset, rect, cell, focused);
    }
}

fn paint_cursor(
    painter: &egui::Painter,
    cursor: &alacritty_terminal::term::RenderableCursor,
    offset: i32,
    rect: Rect,
    cell: Vec2,
    focused: bool,
) {
    if cursor.shape == CursorShape::Hidden {
        return;
    }
    let Point {
        line: Line(l),
        column: Column(c),
    } = cursor.point;
    let pos = rect.min + Vec2::new(c as f32 * cell.x, (l + offset) as f32 * cell.y);
    let r = Rect::from_min_size(pos, cell);
    let color = crate::theme::AMBER.gamma_multiply(0.7);
    if focused && cursor.shape == CursorShape::Block {
        painter.rect_filled(r, 0.0, color);
    } else {
        painter.rect_stroke(
            r,
            0.0,
            egui::Stroke::new(1.0, color),
            egui::StrokeKind::Inside,
        );
    }
}

/// Writes to a PTY from any thread.
#[derive(Clone)]
pub struct PtyWriter(EventLoopSender);

impl PtyWriter {
    pub fn write(&self, bytes: &[u8]) {
        let _ = self.0.send(Msg::Input(Cow::Owned(bytes.to_vec())));
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.writer.send(Msg::Shutdown);
    }
}

fn window_size(s: Size, cell: Vec2) -> WindowSize {
    WindowSize {
        num_lines: s.lines as u16,
        num_cols: s.cols as u16,
        cell_width: cell.x as u16,
        cell_height: cell.y as u16,
    }
}

/// Bytes to send to the PTY for a frame's input events.
fn input_bytes(events: &[egui::Event], mode: TermMode) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for (i, ev) in events.iter().cloned().enumerate() {
        log::trace!("terminal input: {ev:?}");
        // A key press that also produced text is that text. egui names keys it
        // cannot map after their physical position, so on some keymaps `>`
        // arrives as Escape + Text(">"); sending both would emit ESC first.
        let made_text = matches!(events.get(i + 1), Some(egui::Event::Text(_)));
        let bytes: Option<Vec<u8>> = match ev {
            egui::Event::Text(t) => Some(t.into_bytes()),
            egui::Event::Paste(t) if mode.contains(TermMode::BRACKETED_PASTE) => {
                Some(format!("\x1b[200~{t}\x1b[201~").into_bytes())
            }
            egui::Event::Paste(t) => Some(t.into_bytes()),
            // egui turns Ctrl+C / Ctrl+X into clipboard events.
            egui::Event::Copy => Some(vec![0x03]),
            egui::Event::Cut => Some(vec![0x18]),
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if !made_text => key_bytes(key, modifiers, mode),
            _ => None,
        };
        out.extend(bytes);
    }
    out
}

fn key_bytes(key: Key, m: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let app = mode.contains(TermMode::APP_CURSOR);
    let arrow = |c: char| {
        Some(
            if app {
                format!("\x1bO{c}")
            } else {
                format!("\x1b[{c}")
            }
            .into_bytes(),
        )
    };
    if m.ctrl && !m.shift {
        // Ctrl+letter -> control byte. Ctrl+C/X arrive as Copy/Cut events instead.
        let name = key.name();
        if name.len() == 1 {
            let ch = name.as_bytes()[0].to_ascii_lowercase();
            if ch.is_ascii_lowercase() {
                return Some(vec![ch - b'a' + 1]);
            }
        }
    }
    let s: &[u8] = match key {
        Key::Enter if m.shift || m.alt => b"\x1b\r",
        Key::Enter => b"\r",
        Key::Backspace if m.ctrl || m.alt => b"\x1b\x7f",
        Key::Backspace => b"\x7f",
        Key::Tab if m.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Escape => b"\x1b",
        Key::ArrowUp => return arrow('A'),
        Key::ArrowDown => return arrow('B'),
        Key::ArrowRight => return arrow('C'),
        Key::ArrowLeft => return arrow('D'),
        Key::Home => b"\x1b[H",
        Key::End => b"\x1b[F",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        Key::Delete => b"\x1b[3~",
        Key::Insert => b"\x1b[2~",
        _ => return None,
    };
    Some(s.to_vec())
}

fn resolve(color: Color, colors: &alacritty_terminal::term::color::Colors, fg: bool) -> Color32 {
    match color {
        Color::Spec(Rgb { r, g, b }) => Color32::from_rgb(r, g, b),
        Color::Indexed(i) => indexed(i as usize, colors),
        Color::Named(n) => {
            if let Some(Rgb { r, g, b }) = colors[n] {
                return Color32::from_rgb(r, g, b);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => FG,
                NamedColor::DimForeground => FG.gamma_multiply(0.6),
                NamedColor::Background => BG,
                NamedColor::Cursor => FG,
                _ if (n as usize) < 16 => indexed(n as usize, colors),
                _ if fg => FG,
                _ => BG,
            }
        }
    }
}

/// Warm ANSI palette tuned to the theme (see DESIGN.md).
const ANSI16: [(u8, u8, u8); 16] = [
    (0x2b, 0x28, 0x24),
    (0xe5, 0x7a, 0x68),
    (0x93, 0xb8, 0x85),
    (0xe9, 0xa2, 0x3b),
    (0x7f, 0xa7, 0xc9),
    (0xc9, 0x9a, 0xc4),
    (0x84, 0xb8, 0xb0),
    (0xcf, 0xc6, 0xb9),
    (0x6e, 0x66, 0x5c),
    (0xf0, 0x92, 0x80),
    (0xab, 0xcc, 0x9d),
    (0xf2, 0xbb, 0x66),
    (0x9c, 0xbf, 0xdd),
    (0xdb, 0xb3, 0xd6),
    (0xa0, 0xcd, 0xc6),
    (0xed, 0xe6, 0xdc),
];

fn indexed(i: usize, colors: &alacritty_terminal::term::color::Colors) -> Color32 {
    if let Some(Rgb { r, g, b }) = colors[i] {
        return Color32::from_rgb(r, g, b);
    }
    match i {
        0..16 => {
            let (r, g, b) = ANSI16[i];
            Color32::from_rgb(r, g, b)
        }
        16..232 => {
            let n = i - 16;
            let step = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            Color32::from_rgb(step(n / 36), step((n / 6) % 6), step(n % 6))
        }
        232..256 => {
            let v = (8 + (i - 232) * 10) as u8;
            Color32::from_rgb(v, v, v)
        }
        _ => FG,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn sent(events: &[egui::Event]) -> Vec<u8> {
        input_bytes(events, TermMode::empty()).concat()
    }

    #[test]
    fn a_key_that_produced_text_sends_only_the_text() {
        // Recorded from a live window: `>` typed through a virtual keymap.
        let gt = [
            key(Key::Escape, true),
            egui::Event::Text(">".into()),
            key(Key::Escape, false),
        ];
        assert_eq!(sent(&gt), b">");
    }

    #[test]
    fn keys_without_text_still_translate() {
        assert_eq!(
            sent(&[key(Key::Escape, true), key(Key::Escape, false)]),
            b"\x1b"
        );
        assert_eq!(sent(&[key(Key::Enter, true)]), b"\r");
        assert_eq!(sent(&[key(Key::ArrowUp, true)]), b"\x1b[A");
    }
}
