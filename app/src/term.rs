//! A terminal emulator widget: alacritty_terminal does PTY + parsing, egui paints the grid.

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexSearch};
use alacritty_terminal::term::{ClipboardType, Config, Term, TermMode};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use eframe::egui::{self, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Vec2};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub const FONT_SIZE: f32 = 14.0;
const FONT_MIN: f32 = 9.0;
const FONT_MAX: f32 = 28.0;
#[allow(non_snake_case, reason = "read like the constants they replaced")]
fn BG() -> Color32 {
    crate::theme::SUNKEN()
}
#[allow(non_snake_case, reason = "read like the constants they replaced")]
fn FG() -> Color32 {
    crate::theme::TEXT()
}
/// Width of the scroll bar strip on the terminal's right edge.
const SCROLLBAR_W: f32 = 10.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
/// Selected text sits on a slate blue: distinct from the baton accent and from
/// the gray Claude paints behind prompts, dark enough that text keeps contrast.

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
    copied: Arc<Mutex<Option<String>>>,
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
            // A program copies (OSC 52). Reading the clipboard back stays off,
            // or any output could take what the user copied elsewhere.
            TermEvent::ClipboardStore(ClipboardType::Clipboard, text) => {
                *self.copied.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
                self.ctx.request_repaint();
            }
            TermEvent::ClipboardStore(ClipboardType::Selection, text) => {
                crate::primary::set(text);
            }
            // Programs ask for the background to pick light or dark colors.
            TermEvent::ColorRequest(index, reply) => {
                if let Some(w) = self.writer.get() {
                    let reply = reply(default_rgb(index));
                    let _ = w.send(Msg::Input(Cow::Owned(reply.into_bytes())));
                }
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
    /// The process running in the terminal.
    pub pid: u32,
    size: Size,
    cwd: PathBuf,
    /// Font size in points; Ctrl+= / Ctrl+- / Ctrl+0 change it.
    pub font_size: f32,
    search: Option<Search>,
    /// The link under the pointer, underlined while hovered.
    hover_link: Option<Link>,
    /// The open "what to do with this link" menu and where it opened.
    link_menu: Option<(Pos2, Link)>,
    /// Wheel and trackpad movement not yet worth a whole line. A trackpad
    /// sends a fraction of a line per frame; rounding each one alone lost it.
    scroll_acc: f32,
    /// What the program copied, until the window puts it on the clipboard.
    copied: Arc<Mutex<Option<String>>>,
    /// The button whose press the program was told about: it owns the pointer
    /// until the release.
    mouse_held: Option<u8>,
    /// The last cell reported, so a move inside it says nothing.
    mouse_cell: Option<Point>,
    /// What an input method is composing, drawn at the cursor.
    composing: String,
}

/// A URL or an existing path on screen, and the cells it covers.
#[derive(Clone, Debug, PartialEq)]
struct Link {
    target: String,
    url: bool,
    line: Line,
    cols: std::ops::Range<usize>,
}

/// What the link menu can do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LinkAction {
    Open,
    Reveal,
    Copy,
}

/// The scrollback search bar: its query and the match on screen.
struct Search {
    query: String,
    found: Option<Match>,
    focus: bool,
}

impl Terminal {
    pub fn spawn(ctx: &egui::Context, launch: Launch, id: u64) -> std::io::Result<Self> {
        let size = Size {
            cols: 100,
            lines: 30,
        };
        let writer_slot = Arc::new(OnceLock::new());
        let exited = Arc::new(AtomicBool::new(false));
        let copied = Arc::new(Mutex::new(None));
        let listener = Listener {
            ctx: ctx.clone(),
            writer: writer_slot.clone(),
            exited: exited.clone(),
            copied: copied.clone(),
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
            working_directory: Some(launch.cwd.clone()),
            drain_on_exit: true,
            env,
        };
        let pty = tty::new(&opts, window_size(size, Vec2::new(8.0, 16.0)), id)?;
        let pid = pty.child().id();
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let writer = event_loop.channel();
        let _ = writer_slot.set(writer.clone());
        event_loop.spawn();
        Ok(Self {
            term,
            writer,
            exited,
            pid,
            size,
            cwd: launch.cwd,
            font_size: FONT_SIZE,
            search: None,
            hover_link: None,
            link_menu: None,
            scroll_acc: 0.0,
            copied,
            mouse_held: None,
            mouse_cell: None,
            composing: String::new(),
        })
    }

    /// Text the program asked to put on the clipboard since the last call.
    pub fn take_copied(&self) -> Option<String> {
        self.copied
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Scrolls the view back through history, as a user reading back does.
    #[cfg(test)]
    pub fn scroll_back(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
    }

    /// Lines scrolled back from the live screen; 0 is the bottom.
    #[cfg(test)]
    pub fn display_offset(&self) -> usize {
        self.term.lock().grid().display_offset()
    }

    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// A handle that can write to the PTY from another thread.
    pub fn writer(&self) -> PtyWriter {
        PtyWriter(self.writer.clone())
    }

    pub(crate) fn write(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.writer.send(Msg::Input(Cow::Owned(bytes.into())));
    }

    fn resize(&mut self, size: Size, cell: Vec2) {
        if size == self.size || size.cols < 2 || size.lines < 2 {
            return;
        }
        self.size = size;
        // Lines wrap anew, so the match no longer names the same cells.
        if let Some(search) = self.search.as_mut() {
            search.found = None;
        }
        self.term.lock().resize(size);
        let _ = self.writer.send(Msg::Resize(window_size(size, cell)));
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let font = term_font(self.font_size, Flags::empty());
        let cell = ui.fonts_mut(|f| Vec2::new(f.glyph_width(&font, 'M'), f.row_height(&font)));
        let (full, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        // The scroll bar keeps its strip even when hidden, so the column
        // count does not change when history appears.
        let (rect, bar) = full.split_left_right_at_x(full.right() - SCROLLBAR_W);
        if resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        let opened_menu = !self.report_mouse(ui, &resp, rect, cell)
            && self.handle_link_click(ui, &resp, rect, cell);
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
            if self.link_menu.is_some()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.link_menu = None;
            }
            // With the find bar open, Esc closes it instead of reaching Claude.
            if self.search.is_some()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.search = None;
            }
            if !self.handle_shortcuts(ui) {
                self.handle_input(ui);
            }
            self.offer_ime(ui, rect, cell);
        } else {
            self.composing.clear();
        }
        self.hover_link = None;
        if resp.hovered() {
            let cell_at = resp.hover_pos().map(|p| self.point_at(p, rect, cell).0);
            self.handle_scroll(ui, cell.y, cell_at);
            let dragging = ui.input(|i| i.pointer.any_down());
            self.hover_link = resp
                .hover_pos()
                .filter(|_| !dragging)
                .and_then(|p| self.link_at(p, rect, cell));
            if self.hover_link.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        self.paint(ui, rect, cell, resp.has_focus());
        self.scrollbar(ui, bar, resp.id);
        self.link_menu_ui(ui, resp.id, opened_menu);
        if self.search.is_some() {
            self.search_bar(ui, rect, &resp);
        }
        resp
    }

    /// Terminal-level keys that never reach the program: zoom and search.
    /// Returns true when one was used this frame.
    fn handle_shortcuts(&mut self, ui: &egui::Ui) -> bool {
        let zoom = ui.input_mut(|i| {
            let ctrl = Modifiers::COMMAND;
            if i.consume_key(ctrl, Key::Equals) || i.consume_key(ctrl, Key::Plus) {
                Some(1.0)
            } else if i.consume_key(ctrl, Key::Minus) {
                Some(-1.0)
            } else if i.consume_key(ctrl, Key::Num0) {
                Some(0.0)
            } else {
                None
            }
        });
        if let Some(step) = zoom {
            self.font_size = if step == 0.0 {
                FONT_SIZE
            } else {
                (self.font_size + step).clamp(FONT_MIN, FONT_MAX)
            };
            return true;
        }
        // Ctrl+Shift+C/V is how Linux terminals copy and paste. egui only
        // turns a bare Ctrl+C/V into clipboard events, and a Ctrl+Shift letter
        // maps to no bytes, so both keys did nothing.
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C)) {
            let text = self.term.lock().selection_to_string();
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                ui.ctx().copy_text(text);
                self.term.lock().selection = None;
            }
            return true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::V)) {
            // The window reads the clipboard and hands it back as a Paste
            // event next frame, bracketed like any other paste.
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            return true;
        }
        let find = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::F));
        if find {
            self.search = Some(Search {
                query: String::new(),
                found: None,
                focus: true,
            });
            return true;
        }
        false
    }

    /// A small find bar over the terminal's top right corner.
    fn search_bar(&mut self, ui: &mut egui::Ui, rect: Rect, term_resp: &egui::Response) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let mut close = false;
        let mut step = None;
        egui::Area::new(term_resp.id.with("search"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.right_top() + Vec2::new(-320.0, 6.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(crate::theme::RAISED())
                    .stroke(egui::Stroke::new(1.0, crate::theme::LINE_FIELD()))
                    .corner_radius(crate::theme::R_CONTROL)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let edit = crate::theme::field(
                                ui,
                                egui::TextEdit::singleline(&mut search.query)
                                    .hint_text("Find in scrollback")
                                    .desired_width(180.0),
                            );
                            if std::mem::take(&mut search.focus) {
                                edit.request_focus();
                            }
                            let enter =
                                edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            if enter {
                                let back = ui.input(|i| i.modifiers.shift);
                                step = Some(if back {
                                    Direction::Left
                                } else {
                                    Direction::Right
                                });
                                edit.request_focus();
                            } else if edit.changed() {
                                step = Some(Direction::Left);
                            }
                            if ui
                                .add(crate::theme::compact_button("↑"))
                                .on_hover_text("Previous (Shift+Enter)")
                                .clicked()
                            {
                                step = Some(Direction::Left);
                            }
                            if ui
                                .add(crate::theme::compact_button("↓"))
                                .on_hover_text("Next (Enter)")
                                .clicked()
                            {
                                step = Some(Direction::Right);
                            }
                            let label = if search.found.is_some() || search.query.is_empty() {
                                ""
                            } else {
                                "No match"
                            };
                            ui.label(
                                egui::RichText::new(label)
                                    .small()
                                    .color(crate::theme::MUTED()),
                            );
                            close = ui
                                .add(crate::theme::compact_button("×"))
                                .on_hover_text("Close (Esc)")
                                .clicked()
                                || ui.input(|i| i.key_pressed(Key::Escape));
                        });
                    });
            });
        if close {
            self.search = None;
            term_resp.request_focus();
            return;
        }
        if let Some(dir) = step {
            self.find(dir);
        }
    }

    /// Moves the search match one step in `dir` and scrolls it into view.
    fn find(&mut self, dir: Direction) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let Ok(mut regex) = RegexSearch::new(&regex_escape(&search.query)) else {
            search.found = None;
            return;
        };
        let mut term = self.term.lock();
        let origin = match (&search.found, dir) {
            // One cell past the match, or the same one is found again. The
            // clamp keeps a match from before the history was cut in the grid.
            (Some(m), Direction::Right) => {
                m.end()
                    .grid_clamp(&*term, Boundary::Grid)
                    .add(&*term, Boundary::None, 1)
            }
            (Some(m), Direction::Left) => {
                m.start()
                    .grid_clamp(&*term, Boundary::Grid)
                    .sub(&*term, Boundary::None, 1)
            }
            (None, _) => Point::new(Line(term.screen_lines() as i32 - 1), Column(0)),
        };
        let side = if dir == Direction::Right {
            Side::Right
        } else {
            Side::Left
        };
        search.found = term.search_next(&mut regex, origin, dir, side, None);
        if let Some(m) = &search.found {
            term.scroll_to_point(*m.start());
        }
    }

    /// The live screen as text (scrolling back does not change it), one line
    /// per row, trailing blanks trimmed.
    pub fn screen_text(&self) -> String {
        screen_of(&self.term)
    }

    /// Reads the screen from another thread (the input queue checks Claude's
    /// input box before typing).
    pub fn screen_reader(&self) -> impl Fn() -> String + Send + 'static {
        let term = self.term.clone();
        move || screen_of(&term)
    }
}

/// Cells that only hold the room a wide character takes.
const SPACERS: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);
/// Stands for such a cell where columns must keep their number.
const NO_CHAR: char = '\0';
/// Rows a wrapped link is followed over, each way.
const LINK_ROWS: i32 = 20;

fn screen_of(term: &Arc<FairMutex<Term<Listener>>>) -> String {
    let term = term.lock();
    // The live bottom of the grid, not the scrolled view: a user reading
    // back through output must not hide Claude's input box from Relay.
    let grid = term.grid();
    (0..grid.screen_lines() as i32)
        .map(|l| {
            let row = &grid[Line(l)];
            // A wide character fills two cells; the second holds a blank that
            // is not part of the text.
            let line: String = (0..grid.columns())
                .map(|c| &row[Column(c)])
                .filter(|c| !c.flags.intersects(SPACERS))
                .map(|c| c.c)
                .collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Terminal {
    /// Ctrl+click: opens the OSC 8 link, URL or existing file path under the pointer.
    /// Ctrl+click opens a link at once; a plain or right click on one opens
    /// the menu of what to do with it. Returns whether the menu opened now.
    fn handle_link_click(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        rect: Rect,
        cell: Vec2,
    ) -> bool {
        let pointer = resp.interact_pointer_pos();
        let link = pointer
            .filter(|_| resp.clicked() || resp.secondary_clicked())
            .and_then(|p| self.link_at(p, rect, cell));
        if resp.clicked() && ui.input(|i| i.modifiers.command) {
            if let Some(link) = link {
                run_link_action(ui.ctx(), &link, LinkAction::Open);
            }
            return false;
        }
        self.handle_selection(resp, rect, cell);
        if resp.middle_clicked() {
            resp.request_focus();
            self.paste_primary();
        }
        match (pointer, link) {
            (Some(at), Some(link)) => {
                self.link_menu = Some((at, link));
                true
            }
            _ => false,
        }
    }

    /// The URL or existing path under `pos`, if any.
    fn link_at(&self, pos: Pos2, rect: Rect, cell: Vec2) -> Option<Link> {
        let (point, _) = self.point_at(pos, rect, cell);
        let term = self.term.lock();
        let grid = term.grid();
        if point.line < grid.topmost_line() || point.line > grid.bottommost_line() {
            return None;
        }
        let row = &grid[point.line];
        let col = point.column.0;
        if let Some(link) = row[point.column].hyperlink() {
            let same = |c: usize| row[Column(c)].hyperlink().as_ref() == Some(&link);
            let start = (0..col)
                .rev()
                .take_while(|&c| same(c))
                .last()
                .unwrap_or(col);
            let end = (col..grid.columns())
                .take_while(|&c| same(c))
                .last()
                .unwrap_or(col)
                + 1;
            return Some(Link {
                url: link.uri().contains("://") && !link.uri().starts_with("file://"),
                target: link.uri().to_string(),
                line: point.line,
                cols: start..end,
            });
        }
        // A long URL wraps: read the rows it runs over as one line.
        let last = grid.columns() - 1;
        let wraps = |l: Line| grid[l][Column(last)].flags.contains(Flags::WRAPLINE);
        let mut first = point.line;
        while first > grid.topmost_line() && first > point.line - LINK_ROWS && wraps(first - 1) {
            first -= 1;
        }
        let mut end = point.line;
        while end < grid.bottommost_line() && end < point.line + LINK_ROWS && wraps(end) {
            end += 1;
        }
        let mut line = String::new();
        let mut l = first;
        while l <= end {
            line.extend((0..=last).map(|c| {
                let cell = &grid[l][Column(c)];
                if cell.flags.intersects(SPACERS) {
                    NO_CHAR
                } else {
                    cell.c
                }
            }));
            l += 1;
        }
        let width = grid.columns();
        drop(term);
        let above = (point.line - first).0 as usize * width;
        let (target, all) = link_target(&line, above + col, &self.cwd)?;
        // The part on the row under the pointer is what gets underlined.
        // The pointer can be on the dots after the link, a row further down.
        let cols = all.start.saturating_sub(above)..all.end.saturating_sub(above).min(width);
        if cols.is_empty() {
            return None;
        }
        Some(Link {
            url: target.contains("://"),
            target,
            line: point.line,
            cols,
        })
    }

    /// The menu a plain or right click on a link opens, beside the pointer.
    fn link_menu_ui(&mut self, ui: &egui::Ui, term_id: egui::Id, opened_now: bool) {
        let Some((at, link)) = self.link_menu.clone() else {
            return;
        };
        let mut chosen = None;
        let area = egui::Area::new(term_id.with("link_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at + Vec2::new(4.0, 4.0))
            .constrain(true)
            .show(ui.ctx(), |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.set_min_width(200.0);
                    ui.label(
                        egui::RichText::new(shorten(&link.target, 56))
                            .monospace()
                            .color(crate::theme::TEXT_2()),
                    );
                    ui.separator();
                    for (label, action) in link_actions(&link) {
                        let button = egui::Button::new(label).min_size(Vec2::new(200.0, 28.0));
                        if ui.add(button).clicked() {
                            chosen = Some(action);
                        }
                    }
                });
            });
        if let Some(action) = chosen {
            run_link_action(ui.ctx(), &link, action);
            self.link_menu = None;
        } else if !opened_now && area.response.clicked_elsewhere() {
            self.link_menu = None;
        }
    }

    /// `at` is the cell under the pointer, for programs that read the mouse.
    fn handle_scroll(&mut self, ui: &egui::Ui, cell_h: f32, at: Option<Point>) {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        self.scroll_acc += dy / cell_h;
        let whole = self.scroll_acc.trunc();
        self.scroll_acc -= whole;
        let lines = whole as i32;
        if lines == 0 {
            return;
        }
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) {
            // A program that asked for the mouse (Claude Code's fullscreen
            // view, vim, htop) scrolls itself: send it wheel events, never
            // arrow keys, which Claude reads as prompt history.
            let at = at.unwrap_or_default();
            let wheel = wheel_report(lines, at, mode.contains(TermMode::SGR_MOUSE));
            self.write(wheel.repeat(lines.unsigned_abs() as usize));
        } else if btw_panel_open(&self.screen_text()) {
            // Claude Code's /btw panel scrolls its answer on SGR wheel
            // events even though Claude never asks for the mouse; arrows do
            // nothing there. The view jumps to the live screen first: a view
            // left scrolled back would hide the panel and keep the wheel.
            self.term.lock().scroll_display(Scroll::Bottom);
            let at = at.unwrap_or_default();
            self.write(wheel_report(lines, at, true).repeat(lines.unsigned_abs() as usize));
        } else if mode.contains(TermMode::ALT_SCREEN) {
            let seq = if lines > 0 { "\x1b[A" } else { "\x1b[B" };
            self.write(seq.repeat(lines.unsigned_abs() as usize));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
    }

    /// A bar beside the terminal for its scrollback: the thumb shows where
    /// the view is, and a click or drag on the bar jumps there. Hidden while
    /// there is no history, or a full-screen program owns the screen.
    fn scrollbar(&mut self, ui: &egui::Ui, bar: Rect, id: egui::Id) {
        let (history, alt) = {
            let term = self.term.lock();
            (
                term.grid().history_size(),
                term.mode().contains(TermMode::ALT_SCREEN),
            )
        };
        if history == 0 || alt {
            return;
        }
        let track = bar.shrink2(Vec2::new(2.0, 4.0));
        let lines = self.size.lines.max(1);
        let thumb_h = (track.height() * lines as f32 / (history + lines) as f32)
            .clamp(SCROLLBAR_MIN_THUMB.min(track.height()), track.height());
        let travel = (track.height() - thumb_h).max(1.0);
        let resp = ui.interact(bar, id.with("scrollbar"), Sense::click_and_drag());
        let pressed = resp.is_pointer_button_down_on() || resp.clicked();
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()).filter(|_| pressed) {
            // The thumb's middle follows the pointer; the top of the track is
            // the oldest line, the bottom the live screen.
            let t = ((pos.y - track.top() - thumb_h / 2.0) / travel).clamp(0.0, 1.0);
            let target = ((1.0 - t) * history as f32).round() as i32;
            let mut term = self.term.lock();
            let delta = target - term.grid().display_offset() as i32;
            if delta != 0 {
                term.scroll_display(Scroll::Delta(delta));
            }
        }
        let offset = self.term.lock().grid().display_offset();
        let top = track.top() + travel * (1.0 - offset as f32 / history as f32);
        let thumb = Rect::from_min_size(
            Pos2::new(track.left(), top),
            Vec2::new(track.width(), thumb_h),
        );
        let active = resp.hovered() || resp.dragged();
        let painter = ui.painter();
        if active {
            painter.rect_filled(track, 3.0, crate::theme::RAISED());
        }
        let color = if active {
            crate::theme::TEXT_2()
        } else {
            crate::theme::LINE_FIELD()
        };
        painter.rect_filled(thumb, 3.0, color);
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
        if resp.drag_stopped() {
            let text = self.term.lock().selection_to_string();
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                crate::primary::set(text);
            }
        }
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

    /// Tells a program that reads the mouse about presses, drags and
    /// releases. Shift keeps the pointer for Relay, to select text as in any
    /// terminal, and so does a link, for its menu. Returns whether the
    /// program has the pointer.
    fn report_mouse(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        rect: Rect,
        cell: Vec2,
    ) -> bool {
        let (mode, scrolled) = {
            let term = self.term.lock();
            (*term.mode(), term.grid().display_offset() > 0)
        };
        if !mode.intersects(TermMode::MOUSE_MODE) {
            self.mouse_held = None;
            return false;
        }
        let mut owned = self.mouse_held.is_some();
        for event in ui.input(|i| i.events.clone()) {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    let Some(code) = button_code(button) else {
                        continue;
                    };
                    let at = self.point_at(pos, rect, cell).0;
                    if !pressed {
                        if self.mouse_held == Some(code) {
                            self.mouse_held = None;
                            self.write(mouse_report(code, modifiers, at, mode, true));
                        }
                    } else if self.mouse_held.is_none()
                        && resp.contains_pointer()
                        && rect.contains(pos)
                        && !modifiers.shift
                        && !scrolled
                        && self.link_menu.is_none()
                        && self.link_at(pos, rect, cell).is_none()
                    {
                        owned = true;
                        self.mouse_held = Some(code);
                        self.mouse_cell = Some(at);
                        self.write(mouse_report(code, modifiers, at, mode, false));
                    }
                }
                egui::Event::PointerMoved(pos) => {
                    let at = self.point_at(pos, rect, cell).0;
                    let wanted = match self.mouse_held {
                        Some(_) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
                        None => {
                            mode.contains(TermMode::MOUSE_MOTION) && resp.hovered() && !scrolled
                        }
                    };
                    if wanted && self.mouse_cell != Some(at) {
                        self.mouse_cell = Some(at);
                        // 32 marks a move; 3 is "no button".
                        let code = 32 + self.mouse_held.unwrap_or(3);
                        let modifiers = ui.input(|i| i.modifiers);
                        self.write(mouse_report(code, modifiers, at, mode, false));
                    }
                }
                _ => {}
            }
        }
        owned
    }

    /// Pastes the primary selection, as a middle click does in a terminal.
    fn paste_primary(&self) {
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let (term, writer) = (self.term.clone(), PtyWriter(self.writer.clone()));
        crate::primary::read(move |text| {
            term.lock().scroll_display(Scroll::Bottom);
            writer.write(&paste_bytes(&text, bracketed));
        });
    }

    /// Lets the input method (Japanese, Chinese, emoji pickers) compose here,
    /// its window beside the cursor. Without this it stays off.
    fn offer_ime(&self, ui: &egui::Ui, rect: Rect, cell: Vec2) {
        let (at, offset) = {
            let term = self.term.lock();
            let grid = term.grid();
            (grid.cursor.point, grid.display_offset() as i32)
        };
        let cursor_rect = cell_rect(at, offset, rect, cell);
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Terminal,
                rect,
                cursor_rect,
                should_interrupt_composition: false,
            });
        });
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
        for event in &events {
            if let egui::Event::Ime(ime) = event {
                self.composing = match ime {
                    egui::ImeEvent::Preedit { text, .. } => text.clone(),
                    _ => String::new(),
                };
            }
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

    fn paint(&self, ui: &egui::Ui, rect: Rect, cell: Vec2, focused: bool) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, BG());
        let term = self.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        if let Some(link) = &self.hover_link {
            let y = rect.min.y + (link.line.0 + offset + 1) as f32 * cell.y - 1.5;
            let x = |c: usize| rect.min.x + c as f32 * cell.x;
            painter.hline(
                x(link.cols.start)..=x(link.cols.end),
                y,
                egui::Stroke::new(1.0, crate::theme::TEXT_2()),
            );
        }
        let colors = content.colors;
        let selection = content.selection;
        let found = self.search.as_ref().and_then(|s| s.found.clone());
        let mut runs: Vec<Run> = Vec::new();

        for indexed in content.display_iter {
            let c = indexed.cell;
            if c.flags.intersects(SPACERS) {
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
                bg = crate::theme::palette().selection;
            }
            if found.as_ref().is_some_and(|m| m.contains(&indexed.point)) {
                bg = crate::theme::palette().found;
            }
            let wide = c.flags.contains(Flags::WIDE_CHAR);
            let width = if wide { 2.0 } else { 1.0 };
            let cell_rect = Rect::from_min_size(pos, Vec2::new(cell.x * width, cell.y));
            if bg != BG() {
                painter.rect_filled(cell_rect, 0.0, bg);
            }
            decorate(&painter, c.flags, cell_rect, fg);
            if c.c == ' ' || c.flags.contains(Flags::HIDDEN) {
                continue;
            }
            if paint_shape(&painter, c.c, cell_rect, fg) {
                continue;
            }
            let style = c.flags & (Flags::BOLD | Flags::ITALIC);
            // Accents and joiners written after their letter.
            let marks = c.zerowidth().unwrap_or_default();
            let ascii = c.c.is_ascii() && marks.is_empty();
            // ASCII shares one advance with the cell, so it can be drawn in runs.
            // Anything else (icons, symbols from fallback fonts) sits in its own cell.
            match runs.last_mut() {
                Some(r)
                    if ascii
                        && r.ascii
                        && r.color == fg
                        && r.style == style
                        && r.pos.y == pos.y
                        && (r.pos.x + r.text.len() as f32 * cell.x - pos.x).abs() < 0.5 =>
                {
                    r.text.push(c.c);
                }
                _ => runs.push(Run {
                    pos,
                    text: std::iter::once(&c.c).chain(marks).collect(),
                    color: fg,
                    style,
                    ascii,
                    width: cell_rect.width(),
                }),
            }
        }
        // Laying out text is the slow part; the program's output need not wait.
        let cursor = content.cursor;
        drop(term);
        for r in runs {
            let font = term_font(self.font_size, r.style);
            if r.ascii {
                painter.text(r.pos, egui::Align2::LEFT_TOP, r.text, font, r.color);
            } else {
                // Center the glyph in its cell so wide or narrow fallbacks stay aligned.
                let center = r.pos + Vec2::new(r.width / 2.0, cell.y / 2.0);
                painter.text(center, egui::Align2::CENTER_CENTER, r.text, font, r.color);
            }
        }
        paint_cursor(&painter, &cursor, offset, rect, cell, focused);
        if !self.composing.is_empty() {
            let at = cell_rect(cursor.point, offset, rect, cell).min;
            let font = term_font(self.font_size, Flags::empty());
            let text = painter.layout_no_wrap(self.composing.clone(), font, FG());
            // Kept inside the terminal when the cursor is near its right edge.
            let x = at.x.min(rect.max.x - text.size().x).max(rect.min.x);
            let area = Rect::from_min_size(Pos2::new(x, at.y), text.size());
            painter.rect_filled(area, 0.0, crate::theme::RAISED());
            let line = egui::Stroke::new(1.0, crate::theme::BATON());
            painter.hline(area.x_range(), area.bottom() - 1.0, line);
            painter.galley(area.min, text, FG());
        }
    }
}

/// Where the cell `at` is drawn, with the view `offset` lines back.
fn cell_rect(at: Point, offset: i32, rect: Rect, cell: Vec2) -> Rect {
    let pos = rect.min
        + Vec2::new(
            at.column.0 as f32 * cell.x,
            (at.line.0 + offset) as f32 * cell.y,
        );
    Rect::from_min_size(pos, cell)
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
    let r = cell_rect(cursor.point, offset, rect, cell);
    let color = crate::theme::BATON().gamma_multiply(0.7);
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

/// Consecutive glyphs drawn with one call.
struct Run {
    pos: Pos2,
    text: String,
    color: Color32,
    style: Flags,
    ascii: bool,
    width: f32,
}

/// The terminal font for a cell's bold and italic flags (see fonts.rs).
fn term_font(size: f32, flags: Flags) -> FontId {
    let name = match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
        (false, false) => crate::fonts::TERM_STYLES[0].0,
        (true, false) => crate::fonts::TERM_STYLES[1].0,
        (false, true) => crate::fonts::TERM_STYLES[2].0,
        (true, true) => crate::fonts::TERM_STYLES[3].0,
    };
    FontId::new(size, egui::FontFamily::Name(name.into()))
}

/// Underline (single, double, curly, dotted, dashed) and strikeout lines.
fn decorate(painter: &egui::Painter, flags: Flags, r: Rect, color: Color32) {
    let stroke = egui::Stroke::new(1.0, color);
    let base = r.bottom() - 1.5;
    if flags.intersects(Flags::ALL_UNDERLINES) {
        painter.hline(r.x_range(), base, stroke);
        if flags.contains(Flags::DOUBLE_UNDERLINE) {
            painter.hline(r.x_range(), base - 2.5, stroke);
        }
    }
    if flags.contains(Flags::STRIKEOUT) {
        painter.hline(r.x_range(), r.center().y, stroke);
    }
}

/// Draws powerline separators and full blocks as exact shapes that fill the
/// cell, as prompt themes expect; a font glyph leaves seams. Returns false for
/// any other character.
fn paint_shape(painter: &egui::Painter, ch: char, r: Rect, color: Color32) -> bool {
    let (l, t, rt, b) = (r.left(), r.top(), r.right(), r.bottom());
    let mid = r.center().y;
    let fill = |pts: Vec<Pos2>| {
        painter.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
    };
    let line = |pts: Vec<Pos2>| {
        painter.add(egui::Shape::line(pts, egui::Stroke::new(1.0, color)));
    };
    match ch {
        '\u{e0b0}' => fill(vec![Pos2::new(l, t), Pos2::new(rt, mid), Pos2::new(l, b)]),
        '\u{e0b2}' => fill(vec![Pos2::new(rt, t), Pos2::new(rt, b), Pos2::new(l, mid)]),
        '\u{e0b1}' => line(vec![Pos2::new(l, t), Pos2::new(rt, mid), Pos2::new(l, b)]),
        '\u{e0b3}' => line(vec![Pos2::new(rt, t), Pos2::new(l, mid), Pos2::new(rt, b)]),
        '\u{e0b4}' | '\u{e0b6}' => {
            // Half discs: rounded powerline caps.
            let right = ch == '\u{e0b4}';
            let (cx, sign) = if right { (l, 1.0) } else { (rt, -1.0) };
            let ry = r.height() / 2.0;
            let rx = r.width();
            let pts = (0..=16)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 16.0;
                    Pos2::new(cx + sign * rx * a.cos(), mid + ry * a.sin())
                })
                .collect();
            fill(pts);
        }
        '█' => {
            painter.rect_filled(r, 0.0, color);
        }
        _ => return false,
    }
    true
}

/// Escapes regex syntax so the search box matches its text literally.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Hands a URL or path to the desktop's opener, without waiting for it.
fn open(target: &str) {
    crate::open_path(target);
}

/// What a link's menu offers: a URL opens in the browser; a file opens or
/// shows in the file manager; a folder opens in it.
fn link_actions(link: &Link) -> Vec<(&'static str, LinkAction)> {
    if link.url {
        return vec![
            ("Open in browser", LinkAction::Open),
            ("Copy link", LinkAction::Copy),
        ];
    }
    let path = link.target.strip_prefix("file://").unwrap_or(&link.target);
    if std::path::Path::new(path).is_dir() {
        vec![
            ("Open folder", LinkAction::Open),
            ("Copy path", LinkAction::Copy),
        ]
    } else {
        vec![
            ("Open", LinkAction::Open),
            ("Show in file manager", LinkAction::Reveal),
            ("Copy path", LinkAction::Copy),
        ]
    }
}

fn run_link_action(ctx: &egui::Context, link: &Link, action: LinkAction) {
    match action {
        LinkAction::Open => open(&link.target),
        LinkAction::Copy => ctx.copy_text(link.target.clone()),
        LinkAction::Reveal => reveal(link.target.clone()),
    }
}

/// Shows a file selected in Finder.
#[cfg(target_os = "macos")]
fn reveal(target: String) {
    let path = target
        .strip_prefix("file://")
        .unwrap_or(&target)
        .to_string();
    if let Err(e) = std::process::Command::new("open")
        .args(["-R", &path])
        .spawn()
    {
        log::warn!("cannot show {path} in Finder: {e}");
    }
}

/// Shows a file selected in the file manager (the FileManager1 D-Bus call
/// Nautilus, Dolphin, Thunar and Nemo answer); without one, opens its folder.
#[cfg(not(target_os = "macos"))]
fn reveal(target: String) {
    std::thread::spawn(move || {
        let path = target
            .strip_prefix("file://")
            .unwrap_or(&target)
            .to_string();
        let uri = format!("['file://{}']", uri_encode(&path));
        let shown = std::process::Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.FileManager1",
                "--object-path",
                "/org/freedesktop/FileManager1",
                "--method",
                "org.freedesktop.FileManager1.ShowItems",
                &uri,
                "",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !shown {
            let dir = std::path::Path::new(&path)
                .parent()
                .unwrap_or(std::path::Path::new("/"));
            open(&dir.to_string_lossy());
        }
    });
}

/// Percent-encodes a path for a file:// URI, keeping `/` and unreserved bytes.
fn uri_encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b if b.is_ascii_alphanumeric() => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// `text` cut to `max` characters, keeping its end (a path's file name).
fn shorten(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    let tail: String = text.chars().skip(n - (max - 1)).collect();
    format!("…{tail}")
}

/// The link under column `col` of `line` and the columns it covers: a URL, or
/// a path (optionally with `:line[:col]`) that exists, absolute or relative to
/// `cwd`.
fn link_target(
    line: &str,
    col: usize,
    cwd: &std::path::Path,
) -> Option<(String, std::ops::Range<usize>)> {
    let chars: Vec<char> = line.chars().collect();
    if col >= chars.len() || chars[col].is_whitespace() {
        return None;
    }
    let is_sep = |c: char| c.is_whitespace() || "\"'`<>()[]{}".contains(c);
    let start = (0..col)
        .rev()
        .find(|&i| is_sep(chars[i]))
        .map_or(0, |i| i + 1);
    let end = (col..chars.len())
        .find(|&i| is_sep(chars[i]))
        .unwrap_or(chars.len());
    let token: String = chars[start..end].iter().collect();
    let token = token.trim_end_matches(['.', ',', ';', ':']);
    let cols = start..start + token.chars().count();
    let token = token.replace(NO_CHAR, "");
    let token = token.as_str();
    // Bare punctuation: nothing, not the folder itself.
    if token.is_empty() {
        return None;
    }
    if token.starts_with("https://") || token.starts_with("http://") {
        return Some((token.to_string(), cols));
    }
    // Strip a trailing :line or :line:col; the opener takes only the file.
    let mut path = token;
    while let Some((head, tail)) = path.rsplit_once(':') {
        if tail.chars().all(|c| c.is_ascii_digit()) && !tail.is_empty() {
            path = head;
        } else {
            break;
        }
    }
    let p = std::path::Path::new(path);
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    full.exists()
        .then(|| (full.to_string_lossy().into_owned(), cols))
}

/// Rows from the bottom that can be a panel's footer. The same words higher
/// up are conversation, and the wheel must then scroll the history.
const FOOTER_ROWS: usize = 4;

/// Whether Claude Code's /btw side-question panel is on the live screen,
/// known by the footer it always draws.
fn btw_panel_open(screen: &str) -> bool {
    screen
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(FOOTER_ROWS)
        .any(|l| l.contains("Ask a side question") || l.contains("esc to go back"))
}

/// One mouse-wheel notch as the terminal reports it: up for positive
/// `lines`, at the 1-based cell of `at`; SGR form when the program asked for
/// it, the legacy byte form otherwise.
fn wheel_report(lines: i32, at: Point, sgr: bool) -> Vec<u8> {
    let button = if lines > 0 { 64 } else { 65 };
    cell_report(button, at, sgr, false)
}

/// The number a terminal gives each mouse button.
fn button_code(button: egui::PointerButton) -> Option<u8> {
    match button {
        egui::PointerButton::Primary => Some(0),
        egui::PointerButton::Middle => Some(1),
        egui::PointerButton::Secondary => Some(2),
        _ => None,
    }
}

/// A press, move or release of the button `code`, as the program asked for it.
fn mouse_report(code: u8, held: Modifiers, at: Point, mode: TermMode, release: bool) -> Vec<u8> {
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    // The old form cannot say which button was released.
    let code = if release && !sgr { 3 } else { code };
    let keys = 4 * u8::from(held.shift) + 8 * u8::from(held.alt) + 16 * u8::from(held.ctrl);
    cell_report(code + keys, at, sgr, release)
}

fn cell_report(button: u8, at: Point, sgr: bool, release: bool) -> Vec<u8> {
    let col = at.column.0 + 1;
    let row = (at.line.0.max(0) as usize) + 1;
    if sgr {
        let end = if release { 'm' } else { 'M' };
        format!("\x1b[<{button};{col};{row}{end}").into_bytes()
    } else {
        // Raw bytes: past column 95 they are not UTF-8.
        let byte = |n: usize| u8::try_from(32 + n.min(223)).unwrap_or(255);
        vec![0x1b, b'[', b'M', 32 + button, byte(col), byte(row)]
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
            // Alt+letter reaches programs as Escape and the letter. On a Mac
            // Option composes characters instead.
            egui::Event::Text(t) if alt_key(events, i) => Some(format!("\x1b{t}").into_bytes()),
            egui::Event::Text(t) => Some(t.into_bytes()),
            egui::Event::Ime(egui::ImeEvent::Commit(t)) => Some(plain_text(&t).into_bytes()),
            egui::Event::Paste(t) => {
                Some(paste_bytes(&t, mode.contains(TermMode::BRACKETED_PASTE)))
            }
            // An image on the clipboard (a screenshot) has no text to send:
            // pass the Ctrl+V on, and Claude Code reads the image itself.
            egui::Event::PasteImage(_) => Some(vec![0x16]),
            // egui turns Ctrl+C / Ctrl+X into clipboard events.
            // On a Mac those are Cmd+C and Cmd+X, which must not interrupt.
            egui::Event::Copy if !cfg!(target_os = "macos") => Some(vec![0x03]),
            egui::Event::Cut if !cfg!(target_os = "macos") => Some(vec![0x18]),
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

/// Whether the text event at `i` came from a key held with Alt alone.
fn alt_key(events: &[egui::Event], i: usize) -> bool {
    !cfg!(target_os = "macos")
        && matches!(
            i.checked_sub(1).and_then(|p| events.get(p)),
            Some(egui::Event::Key { pressed: true, modifiers, .. })
                if modifiers.alt && !modifiers.ctrl
        )
}

/// Pasted text as the program must receive it. Control characters go: an
/// escape sequence in the clipboard could end the bracketed paste early, and
/// what follows would run as if typed. Without bracketed paste a line end is
/// the Enter key, as every terminal sends it.
pub(crate) fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = plain_text(text);
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace('\n', "\r").into_bytes()
    }
}

/// `text` without control characters, its line ends as `\n`.
pub(crate) fn plain_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// The control byte of Ctrl and a key, as terminals have always sent it.
fn ctrl_byte(key: Key) -> Option<u8> {
    match key {
        Key::Space => return Some(0),
        Key::OpenBracket => return Some(0x1b),
        Key::Backslash => return Some(0x1c),
        Key::CloseBracket => return Some(0x1d),
        Key::Slash => return Some(0x1f),
        _ => {}
    }
    // Ctrl+C/X arrive as Copy/Cut events instead.
    match key.name().as_bytes() {
        [c] if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase() - b'a' + 1),
        _ => None,
    }
}

/// xterm's code for the modifiers held with a function key; 1 is none.
fn modifier_code(m: Modifiers) -> u8 {
    1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl)
}

fn key_bytes(key: Key, m: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    if m.ctrl
        && !m.shift
        && let Some(b) = ctrl_byte(key)
    {
        return Some(if m.alt { vec![0x1b, b] } else { vec![b] });
    }
    let code = modifier_code(m);
    // Arrows, Home, End and F1 to F4: a letter, with the modifiers before it.
    let letter = |c: char, ss3: bool| {
        let seq = match (code, ss3) {
            (1, true) => format!("\x1bO{c}"),
            (1, false) => format!("\x1b[{c}"),
            _ => format!("\x1b[1;{code}{c}"),
        };
        Some(seq.into_bytes())
    };
    // The other function keys: a number and `~`.
    let tilde = |n: u8| {
        let seq = if code == 1 {
            format!("\x1b[{n}~")
        } else {
            format!("\x1b[{n};{code}~")
        };
        Some(seq.into_bytes())
    };
    let app = mode.contains(TermMode::APP_CURSOR);
    let s: &[u8] = match key {
        Key::Enter if m.shift || m.alt => b"\x1b\r",
        Key::Enter => b"\r",
        Key::Backspace if m.ctrl || m.alt => b"\x1b\x7f",
        Key::Backspace => b"\x7f",
        Key::Tab if m.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Escape => b"\x1b",
        Key::ArrowUp => return letter('A', app),
        Key::ArrowDown => return letter('B', app),
        Key::ArrowRight => return letter('C', app),
        Key::ArrowLeft => return letter('D', app),
        Key::Home => return letter('H', app),
        Key::End => return letter('F', app),
        Key::F1 => return letter('P', true),
        Key::F2 => return letter('Q', true),
        Key::F3 => return letter('R', true),
        Key::F4 => return letter('S', true),
        Key::Insert => return tilde(2),
        Key::Delete => return tilde(3),
        Key::PageUp => return tilde(5),
        Key::PageDown => return tilde(6),
        Key::F5 => return tilde(15),
        Key::F6 => return tilde(17),
        Key::F7 => return tilde(18),
        Key::F8 => return tilde(19),
        Key::F9 => return tilde(20),
        Key::F10 => return tilde(21),
        Key::F11 => return tilde(23),
        Key::F12 => return tilde(24),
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
                NamedColor::Foreground | NamedColor::BrightForeground => FG(),
                NamedColor::DimForeground => FG().gamma_multiply(0.6),
                NamedColor::Background => BG(),
                NamedColor::Cursor => FG(),
                _ if (n as usize) < 16 => indexed(n as usize, colors),
                _ if fg => FG(),
                _ => BG(),
            }
        }
    }
}

/// The theme's color `index`, for a program that asks. One the program set
/// itself is not looked up: the question arrives with the terminal locked.
fn default_rgb(index: usize) -> Rgb {
    let none = alacritty_terminal::term::color::Colors::default();
    let c = if index == NamedColor::Background as usize {
        BG()
    } else {
        indexed(index, &none)
    };
    let [r, g, b, _] = c.to_array();
    Rgb { r, g, b }
}

fn indexed(i: usize, colors: &alacritty_terminal::term::color::Colors) -> Color32 {
    if let Some(Rgb { r, g, b }) = colors[i] {
        return Color32::from_rgb(r, g, b);
    }
    match i {
        0..16 => crate::theme::palette().ansi[i],
        16..232 => {
            let n = i - 16;
            let step = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            Color32::from_rgb(step(n / 36), step((n / 6) % 6), step(n % 6))
        }
        232..256 => {
            let v = (8 + (i - 232) * 10) as u8;
            Color32::from_rgb(v, v, v)
        }
        _ => FG(),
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
    fn an_image_paste_reaches_the_program_as_ctrl_v() {
        let image = std::sync::Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::RED));
        assert_eq!(sent(&[egui::Event::PasteImage(image)]), vec![0x16]);
        assert_eq!(sent(&[egui::Event::Paste("hi".into())]), b"hi");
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
    fn links_are_found_under_the_pointer() {
        let cwd = std::env::temp_dir();
        let line = "see https://example.com/a?b=1. for more";
        assert_eq!(
            link_target(line, 8, &cwd),
            Some(("https://example.com/a?b=1".to_string(), 4..29))
        );
        assert_eq!(link_target(line, 2, &cwd), None);
        let file = cwd.join("relay-link-test.rs");
        std::fs::write(&file, "").unwrap();
        let line = "error at relay-link-test.rs:12:4 here";
        let found = link_target(line, 12, &cwd).map(|(t, _)| t);
        let _ = std::fs::remove_file(&file);
        assert_eq!(found.as_deref(), file.to_str());
    }

    #[test]
    fn search_text_is_literal() {
        assert_eq!(regex_escape("a.b(c)"), "a\\.b\\(c\\)");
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

    fn with_mods(k: Key, modifiers: Modifiers) -> Vec<u8> {
        key_bytes(k, modifiers, TermMode::empty()).unwrap_or_default()
    }

    #[test]
    fn modified_and_function_keys_are_sent_as_xterm_does() {
        assert_eq!(with_mods(Key::ArrowLeft, Modifiers::CTRL), b"\x1b[1;5D");
        assert_eq!(with_mods(Key::ArrowUp, Modifiers::SHIFT), b"\x1b[1;2A");
        assert_eq!(with_mods(Key::Delete, Modifiers::CTRL), b"\x1b[3;5~");
        assert_eq!(with_mods(Key::F1, Modifiers::NONE), b"\x1bOP");
        assert_eq!(with_mods(Key::F12, Modifiers::NONE), b"\x1b[24~");
        assert_eq!(with_mods(Key::Space, Modifiers::CTRL), b"\0");
        assert_eq!(with_mods(Key::A, Modifiers::CTRL), b"\x01");
        let app = key_bytes(Key::Home, Modifiers::NONE, TermMode::APP_CURSOR);
        assert_eq!(app.as_deref(), Some(b"\x1bOH".as_slice()));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn alt_and_a_letter_send_escape_first() {
        let mut press = key(Key::B, true);
        if let egui::Event::Key { modifiers, .. } = &mut press {
            *modifiers = Modifiers::ALT;
        }
        assert_eq!(sent(&[press, egui::Event::Text("b".into())]), b"\x1bb");
        assert_eq!(
            sent(&[key(Key::B, true), egui::Event::Text("b".into())]),
            b"b"
        );
    }

    #[test]
    fn pasted_text_cannot_leave_the_paste() {
        let evil = egui::Event::Paste("a\x1b[201~\r\nrm x\r".into());
        let got = input_bytes(std::slice::from_ref(&evil), TermMode::BRACKETED_PASTE).concat();
        assert_eq!(got, b"\x1b[200~a[201~\nrm x\n\x1b[201~");
        assert_eq!(sent(&[egui::Event::Paste("a\r\nb\tc".into())]), b"a\rb\tc");
    }

    #[test]
    fn far_columns_keep_the_old_wheel_report_in_bytes() {
        let at = Point::new(Line(0), Column(150));
        assert_eq!(wheel_report(1, at, false), [0x1b, b'[', b'M', 96, 183, 33]);
    }

    /// A terminal whose program printed `text` and stays open.
    fn showing(text: &str, cols: usize) -> Terminal {
        let launch = Launch {
            cwd: std::env::temp_dir(),
            program: Some((
                "sh".into(),
                vec!["-c".into(), format!("read go; printf '{text}'; sleep 30")],
            )),
            env: Default::default(),
        };
        let mut t = Terminal::spawn(&egui::Context::default(), launch, 4242).unwrap();
        t.resize(Size { cols, lines: 10 }, Vec2::new(8.0, 16.0));
        t.write(*b"\r");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let tail: String = text.trim_end_matches("\\n").chars().rev().take(4).collect();
        let tail: String = tail.chars().rev().collect();
        while !t.screen_text().contains(&tail) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        t
    }

    /// Whether the program's answer shows up before the deadline.
    fn shows(t: &Terminal, text: &str) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if t.screen_text().contains(text) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn mouse_reports_name_the_button_the_cell_and_the_keys() {
        let at = Point::new(Line(2), Column(4));
        let sgr = TermMode::SGR_MOUSE;
        let report = |code, keys, mode, up| {
            String::from_utf8(mouse_report(code, keys, at, mode, up)).unwrap()
        };
        assert_eq!(report(0, Modifiers::NONE, sgr, false), "\x1b[<0;5;3M");
        assert_eq!(report(2, Modifiers::NONE, sgr, true), "\x1b[<2;5;3m");
        assert_eq!(report(32, Modifiers::CTRL, sgr, false), "\x1b[<48;5;3M");
        let old = TermMode::empty();
        assert_eq!(report(0, Modifiers::NONE, old, false), "\x1b[M %#");
        assert_eq!(report(0, Modifiers::NONE, old, true), "\x1b[M#%#");
    }

    fn on_screen(t: Terminal) -> egui_kittest::Harness<'static, Terminal> {
        egui_kittest::Harness::builder()
            .with_size(Vec2::new(700.0, 300.0))
            .build_ui_state(
                |ui, t: &mut Terminal| {
                    crate::theme::install(ui.ctx());
                    t.show(ui);
                },
                t,
            )
    }

    fn press(
        pos: Pos2,
        button: egui::PointerButton,
        pressed: bool,
        held: Modifiers,
    ) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: held,
        }
    }

    /// Presses at the first point, moves to the second and releases there.
    fn drag(
        h: &mut egui_kittest::Harness<'static, Terminal>,
        button: egui::PointerButton,
        held: Modifiers,
        x: [f32; 2],
    ) {
        let [from, to] = x.map(|x| Pos2::new(x, 30.0));
        for e in [
            egui::Event::PointerMoved(from),
            press(from, button, true, held),
            egui::Event::PointerMoved(to),
            press(to, button, false, held),
        ] {
            h.event(e);
            h.step();
        }
        h.step();
    }

    #[test]
    fn a_program_that_reads_the_mouse_gets_the_drag_and_shift_selects() {
        // What reaches the program is echoed on its screen.
        let t = showing("\\033[?1002h\\033[?1006hhello world and more text", 80);
        let mut h = on_screen(t);
        h.step();
        let left = egui::PointerButton::Primary;
        drag(&mut h, left, Modifiers::NONE, [20.0, 120.0]);
        assert!(shows(h.state(), "[<0;"), "{}", h.state().screen_text());
        assert!(shows(h.state(), "[<32;"), "{}", h.state().screen_text());
        assert!(shows(h.state(), "m"), "{}", h.state().screen_text());
        assert!(h.state().term.lock().selection.is_none());
        let before = h.state().screen_text();
        drag(&mut h, left, Modifiers::SHIFT, [20.0, 120.0]);
        let picked = h.state().term.lock().selection_to_string();
        assert!(picked.is_some_and(|p| p.contains("lo wor")));
        assert_eq!(h.state().screen_text(), before);
    }

    #[test]
    fn a_middle_click_pastes_what_was_selected() {
        let mut h = on_screen(showing("hello world and more text\\n", 80));
        h.step();
        drag(
            &mut h,
            egui::PointerButton::Primary,
            Modifiers::NONE,
            [20.0, 200.0],
        );
        let picked = h.state().term.lock().selection_to_string().unwrap();
        assert!(picked.len() > 3, "{picked:?}");
        drag(
            &mut h,
            egui::PointerButton::Middle,
            Modifiers::NONE,
            [20.0, 20.0],
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while h.state().screen_text().matches(picked.trim()).count() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                h.state().screen_text()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn an_input_method_composes_at_the_cursor() {
        let mut h = on_screen(showing("ready", 80));
        h.step();
        drag(
            &mut h,
            egui::PointerButton::Primary,
            Modifiers::NONE,
            [20.0, 20.0],
        );
        let ime = h.output().platform_output.ime;
        assert!(ime.is_some_and(|i| i.cursor_rect.min.x > 20.0));
        h.event(egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "nihon".into(),
            active_range_chars: None,
        }));
        h.step();
        assert_eq!(h.state().composing, "nihon");
        h.event(egui::Event::Ime(egui::ImeEvent::Commit("done!".into())));
        h.step();
        assert_eq!(h.state().composing, "");
        assert!(shows(h.state(), "readydone!"));
    }

    #[test]
    fn a_program_can_copy_but_never_read_the_clipboard() {
        let t = showing("\\033]52;c;aGVsbG8=\\007\\033]52;c;?\\007done", 80);
        assert_eq!(t.take_copied().as_deref(), Some("hello"));
        assert_eq!(t.take_copied(), None);
        assert!(!t.screen_text().contains("52;"), "{}", t.screen_text());
    }

    #[test]
    fn a_program_that_asks_gets_the_background_color() {
        // The terminal echoes what a program does not read.
        let t = showing("\\033]11;?\\007done", 80);
        let Rgb { r, g, b } = default_rgb(NamedColor::Background as usize);
        assert_eq!(Color32::from_rgb(r, g, b), BG());
        let answer = format!("11;rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}");
        assert!(shows(&t, &answer), "{}", t.screen_text());
    }

    #[test]
    fn text_from_an_input_method_is_typed_once_composed() {
        let ime = egui::Event::Ime;
        let draft = egui::ImeEvent::Preedit {
            text: "に".into(),
            active_range_chars: None,
        };
        assert_eq!(sent(&[ime(draft)]), b"");
        let done = egui::ImeEvent::Commit("日本".into());
        assert_eq!(sent(&[ime(done)]), "日本".as_bytes());
    }

    fn found(t: &Terminal) -> Option<Match> {
        t.search.as_ref().and_then(|s| s.found.clone())
    }

    fn search_for(t: &mut Terminal, query: &str) {
        t.search = Some(Search {
            query: query.into(),
            found: None,
            focus: false,
        });
        t.find(Direction::Left);
        assert!(found(t).is_some(), "{:?}", t.screen_text());
    }

    #[test]
    fn find_steps_through_every_match_both_ways() {
        let mut t = showing("needle\\nneedle\\nneedle\\n", 80);
        search_for(&mut t, "needle");
        let last = found(&t);
        t.find(Direction::Left);
        let previous = found(&t);
        assert_ne!(last, previous);
        t.find(Direction::Right);
        assert_eq!(found(&t), last);
    }

    #[test]
    fn find_after_the_terminal_shrank_does_not_panic() {
        let mut t = showing("%60sneedle\\n", 80);
        search_for(&mut t, "needle");
        t.resize(Size { cols: 40, lines: 5 }, Vec2::new(8.0, 16.0));
        t.find(Direction::Right);
        t.find(Direction::Left);
        assert!(found(&t).is_some());
    }

    #[test]
    fn wide_characters_read_without_gaps() {
        let t = showing("日本.txt", 80);
        assert!(
            t.screen_text().contains("日本.txt"),
            "{:?}",
            t.screen_text()
        );
    }

    #[test]
    fn a_wrapped_url_is_one_link() {
        let url = "https://example.com/a/very/long/path/that/wraps";
        let t = showing(url, 20);
        let cell = Vec2::new(8.0, 16.0);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(160.0, 160.0));
        let row = t
            .screen_text()
            .lines()
            .position(|l| l.contains("https"))
            .unwrap();
        for (line, cols) in [(row, 0..20), (row + 1, 0..20), (row + 2, 0..7)] {
            let at = Pos2::new(12.0, line as f32 * 16.0 + 4.0);
            let link = t.link_at(at, rect, cell).unwrap();
            assert_eq!((link.target.as_str(), link.cols), (url, cols));
        }
        let blank = std::path::Path::new("/tmp");
        assert_eq!(link_target("a , b", 2, blank), None);
    }

    #[test]
    fn words_of_the_btw_footer_higher_up_are_conversation() {
        assert!(btw_panel_open("answer\n\n esc to go back\n\n"));
        assert!(!btw_panel_open("press esc to go back\n1\n2\n3\n4\n"));
    }
}
