//! "All sessions" (Ctrl+Shift+O): one card per session with its state, the
//! leg it runs and how far the queue is, so many parallel sessions can be
//! watched without switching between them.

use crate::sidebar::{leg_counts, paint_state};
use crate::theme::{self, BATON, BRICK, LINE, MUTED, RAISED, TEXT, TEXT_2, WAITING};
use crate::{App, SessionState};
use eframe::egui::{self, RichText};

const CARD_W: f32 = 300.0;

struct Card {
    id: i64,
    name: String,
    state: SessionState,
    running: Option<String>,
    next: Option<String>,
    finished: usize,
    total: usize,
    /// Its queue stopped because the tests fail.
    red: bool,
    /// Its queue waits at a review stop.
    review: bool,
    note: Option<String>,
}

fn cards(app: &mut App) -> Vec<Card> {
    let mut out = Vec::new();
    for (id, name) in app.all_sessions() {
        let state = app.state(id);
        let note = match state {
            SessionState::NeedsYou => app.needs_you.get(&id).cloned(),
            SessionState::Limited => app.resume_time(id).map(|t| format!("Resumes at {t}")),
            _ => None,
        };
        let b = app.board(id);
        let red = b.held_by_red().is_some();
        let review = b.stop() == Some(relay_core::engine::Stop::Review);
        let (finished, total) = leg_counts(b.goals());
        let running = b.doing().map(|g| g.text.clone());
        let next = b
            .goals()
            .iter()
            .find(|g| g.status == relay_core::engine::GoalStatus::Queued && !g.checkpoint)
            .map(|g| g.text.clone());
        out.push(Card {
            id,
            name,
            state,
            running,
            next,
            finished,
            total,
            red,
            review,
            note,
        });
    }
    // Sessions that need the user first, or whose tests fail, then working ones,
    // stopped last.
    out.sort_by_key(|c| match c.state {
        SessionState::NeedsYou => 0,
        _ if c.red || c.review => 0,
        SessionState::Working => 1,
        SessionState::Limited => 2,
        SessionState::Idle => 3,
        SessionState::Stopped => 4,
    });
    out
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("All sessions")
                .font(theme::title(15.0))
                .color(TEXT()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let on = app.shift_since().is_some();
            let (label, hint) = if on {
                (
                    "End night shift",
                    "Shows what finished, what failed and which sessions wait on you",
                )
            } else {
                (
                    "Start night shift",
                    "Every open session runs its queue on its own; a report waits for you when you are back",
                )
            };
            if ui.button(label).on_hover_text(hint).clicked() {
                if on {
                    app.end_shift();
                } else {
                    crate::palette::start_shift(app);
                }
            }
        });
    });
    ui.add_space(8.0);
    let cards = cards(app);
    if cards.is_empty() {
        theme::empty_state(ui, "No sessions yet. Create a project to start one.");
        return;
    }
    let heat = heat(app);
    let mut open = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            // Rows of as many cards as fit, sharing the width: a card wider
            // than what is left would run under the legs panel.
            const GAP: f32 = 10.0;
            let avail = ui.available_width();
            let cols = (((avail + GAP) / (CARD_W + GAP)).floor() as usize).max(1);
            let width = ((avail - GAP * (cols - 1) as f32) / cols as f32 - 26.0).max(120.0);
            ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
            for row in cards.chunks(cols) {
                ui.horizontal_top(|ui| {
                    for c in row {
                        if card(ui, c, width).clicked() {
                            open = Some(c.id);
                        }
                    }
                });
            }
            heat_ui(ui, &heat);
        });
    if let Some(id) = open {
        app.overview = false;
        app.open_session(ui.ctx(), id);
    }
}

/// Files most edited in the last day, with how many legs touched each and
/// by which sessions: where the work concentrates, and where it collides.
struct Hot {
    file: String,
    legs: usize,
    sessions: Vec<String>,
}

const HEAT_SECS: i64 = 24 * 3600;
const HEAT_ROWS: usize = 12;

fn heat(app: &mut App) -> Vec<Hot> {
    let now = relay_core::engine::now_secs();
    let mut out: Vec<Hot> = Vec::new();
    for (id, name) in app.all_sessions() {
        for g in app.board(id).goals() {
            let recent =
                g.finished_at.is_none_or(|t| now - t < HEAT_SECS) && g.started_at.is_some();
            if !recent {
                continue;
            }
            for f in &g.files {
                let i = match out.iter().position(|h| &h.file == f) {
                    Some(i) => i,
                    None => {
                        out.push(Hot {
                            file: f.clone(),
                            legs: 0,
                            sessions: Vec::new(),
                        });
                        out.len() - 1
                    }
                };
                out[i].legs += 1;
                if !out[i].sessions.contains(&name) {
                    out[i].sessions.push(name.clone());
                }
            }
        }
    }
    out.sort_by_key(|h| std::cmp::Reverse((h.sessions.len(), h.legs)));
    out.truncate(HEAT_ROWS);
    out
}

fn heat_ui(ui: &mut egui::Ui, heat: &[Hot]) {
    if heat.is_empty() {
        return;
    }
    ui.add_space(14.0);
    ui.label(
        RichText::new("Files touched in the last day")
            .font(theme::title(14.0))
            .color(TEXT()),
    );
    let top = heat.iter().map(|h| h.legs).max().unwrap_or(1).max(1);
    for h in heat {
        ui.horizontal(|ui| {
            // Bar length shows how many legs touched the file.
            let w = 80.0 * h.legs as f32 / top as f32;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(80.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(
                egui::Rect::from_min_size(rect.min, egui::vec2(w.max(3.0), 10.0)),
                2.0,
                if h.sessions.len() > 1 {
                    TEXT()
                } else {
                    MUTED()
                },
            );
            let name = std::path::Path::new(&h.file)
                .file_name()
                .map_or(h.file.clone(), |n| n.to_string_lossy().into_owned());
            ui.label(RichText::new(name).monospace().color(TEXT()))
                .on_hover_text(&h.file);
            let who = if h.sessions.len() > 1 {
                format!(
                    "{} legs · {} sessions: {}",
                    h.legs,
                    h.sessions.len(),
                    h.sessions.join(", ")
                )
            } else {
                crate::board::legs(h.legs)
            };
            ui.label(RichText::new(who).small().color(TEXT_2()));
        });
    }
}

fn card(ui: &mut egui::Ui, c: &Card, width: f32) -> egui::Response {
    let border = if c.red {
        BRICK()
    } else if c.state == SessionState::NeedsYou {
        WAITING()
    } else {
        LINE()
    };
    let builder = egui::UiBuilder::new().sense(egui::Sense::click());
    let resp = ui
        .scope_builder(builder, |ui| {
            egui::Frame::new()
                .fill(RAISED())
                .stroke(egui::Stroke::new(1.0, border))
                .corner_radius(theme::R_CARD)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.set_min_height(96.0);
                    ui.vertical(|ui| card_body(ui, c));
                });
        })
        .response;
    let stop = match (c.red, c.review) {
        (true, _) => ", the tests fail",
        (_, true) => ", stopped for your review",
        _ => "",
    };
    let spoken = format!("{}: {}{stop}", c.name, c.state.label());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken.as_str()));
    if resp.has_focus() {
        let ring = egui::Stroke::new(2.0, BATON());
        ui.painter()
            .rect_stroke(resp.rect, theme::R_CARD, ring, egui::StrokeKind::Inside);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn card_body(ui: &mut egui::Ui, c: &Card) {
    {
        {
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                paint_state(ui.painter(), dot.center(), c.state);
                ui.label(RichText::new(c.state.label()).small().color(TEXT_2()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if c.total > 0 {
                        ui.label(
                            RichText::new(format!("{}/{}", c.finished, c.total))
                                .monospace()
                                .color(MUTED()),
                        );
                    }
                });
            });
            ui.label(RichText::new(&c.name).color(TEXT()));
            ui.add_space(4.0);
            if c.red {
                ui.label(RichText::new("✖ Tests fail").small().color(BRICK()));
            }
            if c.review {
                ui.label(
                    RichText::new("‖ Stopped for your review")
                        .small()
                        .color(TEXT()),
                );
            }
            if let Some(n) = &c.note {
                ui.label(RichText::new(n).small().color(TEXT()));
            }
            match (&c.running, &c.next) {
                (Some(r), _) => {
                    ui.label(
                        RichText::new(format!("Running: {r}"))
                            .small()
                            .color(TEXT_2()),
                    );
                }
                (None, Some(n)) => {
                    ui.label(RichText::new(format!("Next: {n}")).small().color(TEXT_2()));
                }
                (None, None) => {
                    ui.label(RichText::new("Nothing queued").small().color(MUTED()));
                }
            }
        }
    }
}
