//! "All sessions" (Ctrl+Shift+O): one card per session with its state, the
//! leg it runs and how far the queue is, so many parallel sessions can be
//! watched without switching between them.

use crate::sidebar::{leg_counts, paint_state};
use crate::theme::{self, BATON, LINE, MUTED, RAISED, TEXT, TEXT_2};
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
            note,
        });
    }
    // Sessions that need the user first, then working ones, stopped last.
    out.sort_by_key(|c| match c.state {
        SessionState::NeedsYou => 0,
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
            if ui
                .button("Back to terminal")
                .on_hover_text("Ctrl+Shift+O")
                .clicked()
            {
                app.overview = false;
            }
        });
    });
    ui.add_space(8.0);
    let cards = cards(app);
    if cards.is_empty() {
        theme::empty_state(ui, "No sessions yet. Create a project to start one.");
        return;
    }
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
        });
    if let Some(id) = open {
        app.overview = false;
        app.open_session(ui.ctx(), id);
    }
}

fn card(ui: &mut egui::Ui, c: &Card, width: f32) -> egui::Response {
    let border = if c.state == SessionState::NeedsYou {
        BATON()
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
