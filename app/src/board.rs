//! Right panel: the relay track of the selected session. Goals are numbered
//! legs read top to bottom: running, next (takes the baton), queued, finished.

use crate::App;
use crate::sidebar::{Target, arm, confirm_delete, is_armed, more_button};
use crate::theme::{
    self, BATON, BATON_TEXT, BRICK, DONE, LINE, LINE_FIELD, MUTED, RAISED, SELECTED, SURFACE, TEXT,
    TEXT_2,
};
use eframe::egui::{self, Color32, RichText};
use relay_core::engine::{Goal, GoalStatus, now_secs};
use std::time::Instant;

const SUMMARY_PREVIEW: usize = 180;
/// Width of the leg-number column left of each card.
const RAIL: f32 = 36.0;
const MARK_R: f32 = 12.0;

#[derive(Default)]
pub struct BoardState {
    pub armed: Option<(Target, Instant)>,
    /// Queued goal being dragged to a new place in the queue.
    pub dragging: Option<i64>,
    /// Where the card was grabbed, from its top-left corner.
    pub grab: egui::Vec2,
    /// Queued goal whose text is being edited, and the draft.
    pub editing: Option<(i64, String)>,
}

enum CardAction {
    Move(i64, usize),
    SendNow(i64),
    Delete(i64),
    Edit(i64, String),
    Retry(i64),
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    let Some(sid) = app.selected else {
        ui.label(
            RichText::new("Relay")
                .font(theme::title(15.0))
                .color(TEXT()),
        );
        theme::empty_state(ui, "Open a session to see its legs");
        return;
    };
    let live = app.is_live(sid);
    let (goals, busy, autorun) = {
        let b = app.board(sid);
        (b.goals().to_vec(), b.is_busy(), b.autorun)
    };
    header(app, ui, sid, live, autorun);
    ui.add_space(4.0);
    if goals.is_empty() {
        theme::empty_state(
            ui,
            "No legs yet. Type in Claude's prompt while it works, or start a line with >>",
        );
        return;
    }

    let mut action = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let running: Vec<&Goal> = goals
                .iter()
                .filter(|g| g.status == GoalStatus::Doing)
                .collect();
            let queued: Vec<&Goal> = goals
                .iter()
                .filter(|g| g.status == GoalStatus::Queued)
                .collect();
            let done: Vec<&Goal> = goals
                .iter()
                .filter(|g| g.status == GoalStatus::Done)
                .rev()
                .collect();
            let first_leg = done.len() + 1;
            for g in &running {
                running_card(ui, g, busy, first_leg);
            }
            let first_queued = first_leg + running.len();
            if queued.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("Nothing waiting.").color(MUTED()));
            }
            let mut rects = Vec::with_capacity(queued.len());
            for (i, g) in queued.iter().enumerate() {
                let ctx = QueueCtx {
                    index: i,
                    total: queued.len(),
                    leg: first_queued + i,
                    after_running: !running.is_empty(),
                    live,
                };
                rects.push(queued_card(ui, &mut app.board_state, g, ctx, &mut action));
            }
            drop_target(ui, &mut app.board_state, &queued, &rects, &mut action);
            if !done.is_empty() {
                ui.add_space(14.0);
                ui.separator();
                section(ui, "Finished", done.len());
                for g in done {
                    done_card(ui, &mut app.board_state, g, &mut action);
                }
            }
            ui.add_space(12.0);
        });

    if let Some(a) = action {
        let b = app.board(sid);
        let actions = match a {
            CardAction::Move(id, to) => {
                b.reorder(id, to);
                Vec::new()
            }
            CardAction::Delete(id) => {
                b.delete(id);
                Vec::new()
            }
            CardAction::SendNow(id) => b.send_goal_now(id),
            CardAction::Edit(id, text) => {
                b.edit(id, &text);
                Vec::new()
            }
            CardAction::Retry(id) => b.retry(id),
        };
        app.apply(sid, actions);
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, sid: i64, live: bool, autorun: bool) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Relay")
                .font(theme::title(15.0))
                .color(TEXT()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let transcript = app
                .store
                .session(sid)
                .ok()
                .flatten()
                .and_then(|s| s.claude_id)
                .and_then(|uuid| crate::session::find_transcript(&uuid));
            more_button(ui, |ui| {
                let open = ui
                    .add_enabled(transcript.is_some(), egui::Button::new("Open transcript"))
                    .on_hover_text("The session's full Claude log, every leg included")
                    .on_disabled_hover_text("No transcript yet: the session has not run");
                if open.clicked()
                    && let Some(path) = &transcript
                    && let Err(e) = std::process::Command::new("xdg-open").arg(path).spawn()
                {
                    log::warn!("cannot open transcript: {e}");
                }
            });
            let mut on = autorun;
            let toggle = ui
                .add_enabled(live, egui::Checkbox::new(&mut on, "Auto-pass"))
                .on_hover_text(
                    "Pass the baton to the next leg when one finishes. Off after a restart.",
                )
                .on_disabled_hover_text("Open the session to run its queue");
            if toggle.changed() {
                let actions = app.board(sid).set_autorun(on);
                app.apply(sid, actions);
            }
        });
    });
}

fn section(ui: &mut egui::Ui, name: &str, n: usize) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{name} · {n}"))
                .small()
                .color(MUTED()),
        );
    });
    ui.add_space(2.0);
}

/// How a leg's number is drawn on the rail.
#[derive(Clone, Copy)]
enum Mark {
    /// Filled baton disc: the running leg.
    Running,
    /// Baton ring: the leg that takes the baton next.
    Next,
    /// Grey ring: further down the queue.
    Waiting,
}

/// Looks of one leg card: its rail mark, border and whether the rail line goes on.
#[derive(Clone, Copy)]
struct Leg {
    number: usize,
    mark: Mark,
    border: Color32,
    fill: Color32,
    line_below: Option<Color32>,
}

/// A leg card: the numbered mark on the rail to its left, the card to its right.
fn card(
    ui: &mut egui::Ui,
    leg: Leg,
    sense: egui::Sense,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let row = ui.horizontal(|ui| {
        let (rail, _) = ui.allocate_exact_size(egui::vec2(RAIL, 0.0), egui::Sense::hover());
        // A sensing scope registers its interaction before its children, so
        // buttons inside the card keep their clicks over the card's own sense.
        let builder = egui::UiBuilder::new().sense(sense);
        let resp = ui
            .scope_builder(builder, |ui| {
                egui::Frame::new()
                    .fill(leg.fill)
                    .stroke(egui::Stroke::new(1.0, leg.border))
                    .corner_radius(theme::R_CARD)
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical(add);
                    });
            })
            .response;
        (rail.left(), resp)
    });
    let (x, resp) = row.inner;
    paint_mark(ui, x, resp.rect, leg);
    ui.add_space(10.0);
    resp
}

fn paint_mark(ui: &egui::Ui, left: f32, card: egui::Rect, leg: Leg) {
    let c = egui::pos2(left + RAIL / 2.0 - 2.0, card.top() + MARK_R + 2.0);
    let p = ui.painter();
    if let Some(color) = leg.line_below {
        let bottom = card.bottom() + 10.0;
        p.line_segment(
            [c + egui::vec2(0.0, MARK_R), egui::pos2(c.x, bottom)],
            egui::Stroke::new(2.0, color),
        );
    }
    let (fill, ring, text) = match leg.mark {
        Mark::Running => (BATON(), BATON(), theme::CANVAS()),
        Mark::Next => (SURFACE(), BATON(), BATON_TEXT()),
        Mark::Waiting => (SURFACE(), LINE_FIELD(), MUTED()),
    };
    p.circle(c, MARK_R, fill, egui::Stroke::new(1.5, ring));
    p.text(
        c,
        egui::Align2::CENTER_CENTER,
        leg.number.to_string(),
        theme::title(12.0),
        text,
    );
}

fn running_card(ui: &mut egui::Ui, g: &Goal, busy: bool, number: usize) {
    let leg = Leg {
        number,
        mark: Mark::Running,
        border: BATON(),
        fill: SELECTED(),
        line_below: Some(BATON()),
    };
    card(ui, leg, egui::Sense::hover(), |ui| {
        ui.horizontal(|ui| {
            if busy {
                ui.spinner();
            }
            let since = g.started_at.map(|t| elapsed(now_secs() - t));
            let state = match (busy, since) {
                (true, Some(d)) => format!("Running · {d}"),
                (true, None) => "Running".to_string(),
                (false, _) => "Running · waiting for the turn to end".to_string(),
            };
            ui.label(RichText::new(state).small().color(BATON_TEXT()));
        });
        ui.label(
            RichText::new(&g.text)
                .font(theme::title(14.0))
                .color(TEXT()),
        );
    });
}

#[derive(Clone, Copy)]
struct QueueCtx {
    index: usize,
    total: usize,
    /// Leg number shown on the rail.
    leg: usize,
    /// A leg is running, so the first queued one is "Next".
    after_running: bool,
    live: bool,
}

fn queued_card(
    ui: &mut egui::Ui,
    st: &mut BoardState,
    g: &Goal,
    q: QueueCtx,
    action: &mut Option<CardAction>,
) -> egui::Rect {
    let next = q.index == 0;
    let leg = Leg {
        number: q.leg,
        mark: if next { Mark::Next } else { Mark::Waiting },
        border: if next { LINE_FIELD() } else { LINE() },
        fill: RAISED(),
        line_below: (q.index + 1 < q.total).then_some(LINE_FIELD()),
    };
    let target = Target::Goal(g.id);
    let dragged = st.dragging == Some(g.id);
    let handle = card(ui, leg, egui::Sense::drag(), |ui| {
        if dragged {
            ui.multiply_opacity(0.4);
        }
        // Selectable text would take the press and turn a drag into a selection.
        if next {
            let label = if q.after_running {
                "Next · takes the baton"
            } else {
                "Next"
            };
            ui.add(
                egui::Label::new(RichText::new(label).small().color(TEXT_2())).selectable(false),
            );
        }
        if edit_text(ui, st, g, action) {
            return;
        }
        ui.horizontal(|ui| {
            if confirm_delete(ui, &mut st.armed, target) {
                *action = Some(CardAction::Delete(g.id));
                return;
            }
            if is_armed(&st.armed, target) {
                return;
            }
            let send = ui
                .add_enabled(q.live, egui::Button::new("Pass now").small())
                .on_hover_text("Interrupt the running leg and run this one now")
                .on_disabled_hover_text("Open the session first");
            if send.clicked() {
                *action = Some(CardAction::SendNow(g.id));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                more_button(ui, |ui| {
                    let top = ui
                        .add_enabled(q.index > 0, egui::Button::new("Move to top"))
                        .clicked();
                    let up = ui
                        .add_enabled(q.index > 0, egui::Button::new("Move up"))
                        .clicked();
                    let down = ui
                        .add_enabled(q.index + 1 < q.total, egui::Button::new("Move down"))
                        .clicked();
                    if top {
                        *action = Some(CardAction::Move(g.id, 0));
                    } else if up {
                        *action = Some(CardAction::Move(g.id, q.index - 1));
                    } else if down {
                        *action = Some(CardAction::Move(g.id, q.index + 1));
                    }
                    if ui.button("Edit text").clicked() {
                        st.editing = Some((g.id, g.text.clone()));
                    }
                    ui.separator();
                    if ui
                        .button(RichText::new("Delete goal").color(BRICK()))
                        .clicked()
                    {
                        arm(&mut st.armed, target);
                    }
                });
                if q.index + 1 < q.total
                    && ui.small_button("↓").on_hover_text("Move down").clicked()
                {
                    *action = Some(CardAction::Move(g.id, q.index + 1));
                }
                if q.index > 0 && ui.small_button("↑").on_hover_text("Move up").clicked() {
                    *action = Some(CardAction::Move(g.id, q.index - 1));
                }
            });
        });
    });
    let handle = handle.on_hover_cursor(egui::CursorIcon::Grab);
    // The card senses drag only (a click sense would delay drags), so read
    // the double click from the pointer itself.
    let double = ui.input(|i| {
        i.pointer
            .button_double_clicked(egui::PointerButton::Primary)
    });
    if double && handle.hovered() {
        st.editing = Some((g.id, g.text.clone()));
    }
    let rect = handle.rect;
    if handle.drag_started() {
        st.dragging = Some(g.id);
        st.grab = handle
            .interact_pointer_pos()
            .map_or(egui::Vec2::ZERO, |p| p - rect.min);
    }
    rect
}

/// A queued goal's text, or its editor once the card was double-clicked
/// (Enter saves, Esc cancels). True while the editor is open, so the card
/// hides its buttons.
fn edit_text(
    ui: &mut egui::Ui,
    st: &mut BoardState,
    g: &Goal,
    action: &mut Option<CardAction>,
) -> bool {
    let Some((_, draft)) = st.editing.as_mut().filter(|(id, _)| *id == g.id) else {
        // Selectable text would take the press and turn a drag into a selection.
        ui.add(egui::Label::new(RichText::new(&g.text).color(TEXT())).selectable(false));
        return false;
    };
    let hint = ui.label(
        RichText::new("Editing · Enter saves, Esc cancels")
            .small()
            .color(MUTED()),
    );
    let edit = ui.add(
        egui::TextEdit::multiline(draft)
            .desired_rows(2)
            .desired_width(f32::INFINITY)
            .return_key(Some(egui::KeyboardShortcut::new(
                egui::Modifiers::SHIFT,
                egui::Key::Enter,
            ))),
    );
    let edit = edit.labelled_by(hint.id);
    if !edit.has_focus() && !edit.lost_focus() {
        edit.request_focus();
    }
    let (enter, esc) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if esc {
        st.editing = None;
    } else if enter || edit.lost_focus() {
        let text = draft.clone();
        st.editing = None;
        *action = Some(CardAction::Edit(g.id, text));
    }
    true
}

/// While a queued card is dragged, marks where it would land and moves it there
/// on release.
fn drop_target(
    ui: &mut egui::Ui,
    st: &mut BoardState,
    queued: &[&Goal],
    rects: &[egui::Rect],
    action: &mut Option<CardAction>,
) {
    let Some(id) = st.dragging else { return };
    let Some(from) = queued.iter().position(|g| g.id == id) else {
        st.dragging = None;
        return;
    };
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    let Some(pos) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    // Slot k = before card k; rects.len() = after the last one.
    let slot = rects
        .iter()
        .position(|r| pos.y < r.center().y)
        .unwrap_or(rects.len());
    let unchanged = slot == from || slot == from + 1;
    if !unchanged {
        let y = match rects.get(slot) {
            Some(r) => r.top() - 3.0,
            None => rects.last().map_or(0.0, |r| r.bottom() + 3.0),
        };
        let x = rects.first().map_or(0.0..=0.0, |r| r.left()..=r.right());
        ui.painter().hline(x, y, egui::Stroke::new(2.0, BATON()));
    }
    // The card itself follows the pointer, above everything else.
    let width = rects[from].width();
    egui::Area::new(egui::Id::unique("queue-drag-ghost"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pos - st.grab)
        .interactable(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(RAISED())
                .stroke(egui::Stroke::new(1.0, BATON()))
                .corner_radius(theme::R_CARD)
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 16,
                    spread: 0,
                    color: Color32::from_black_alpha(140),
                })
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.set_width(width - 28.0);
                    ui.label(RichText::new("Moving").small().color(BATON()));
                    ui.label(RichText::new(&queued[from].text).color(TEXT()));
                });
        });
    if ui.input(|i| i.pointer.any_released()) {
        st.dragging = None;
        if !unchanged {
            let to = if slot > from { slot - 1 } else { slot };
            *action = Some(CardAction::Move(id, to));
        }
    }
}

/// Strips markdown emphasis that reads as noise in a plain label.
fn plain(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

fn done_card(ui: &mut egui::Ui, st: &mut BoardState, g: &Goal, action: &mut Option<CardAction>) {
    let target = Target::Goal(g.id);
    ui.horizontal(|ui| {
        ui.label(RichText::new("✔").color(DONE()));
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&g.text).color(TEXT_2()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if confirm_delete(ui, &mut st.armed, target) {
                        *action = Some(CardAction::Delete(g.id));
                        return;
                    }
                    if !is_armed(&st.armed, target) {
                        more_button(ui, |ui| {
                            if ui
                                .button("Run again")
                                .on_hover_text("Queue this goal as a new leg")
                                .clicked()
                            {
                                *action = Some(CardAction::Retry(g.id));
                            }
                            ui.separator();
                            if ui
                                .button(RichText::new("Delete card").color(BRICK()))
                                .clicked()
                            {
                                arm(&mut st.armed, target);
                            }
                        });
                    }
                });
            });
            summary(ui, g);
        });
    });
    ui.add_space(6.0);
}

/// A duration in words that fit a card: "40 s", "12 min", "2 h 5 min".
fn elapsed(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

fn summary(ui: &mut egui::Ui, g: &Goal) {
    if let (Some(a), Some(b)) = (g.started_at, g.finished_at) {
        ui.label(
            RichText::new(format!("Took {}", elapsed(b - a)))
                .small()
                .color(MUTED()),
        );
    }
    if let Some(s) = &g.summary {
        let s = plain(s);
        let long = s.chars().count() > SUMMARY_PREVIEW;
        let preview: String = s.chars().take(SUMMARY_PREVIEW).collect();
        let shown = if long {
            format!("{preview}…")
        } else {
            preview
        };
        ui.label(RichText::new(shown).small().color(MUTED()));
        if long {
            egui::CollapsingHeader::new(RichText::new("Full summary").small().color(MUTED()))
                .id_salt(("summary", g.id))
                .show(ui, |ui| ui.label(RichText::new(&s).color(TEXT_2())));
        }
    }
    if let Some(r) = &g.reason {
        ui.label(RichText::new(plain(r)).small().color(MUTED()))
            .on_hover_text("Why the /goal evaluator marked it met");
    }
}

#[cfg(test)]
mod tests {
    use super::elapsed;

    #[test]
    fn durations_read_in_words() {
        assert_eq!(elapsed(-3), "0 s");
        assert_eq!(elapsed(59), "59 s");
        assert_eq!(elapsed(60 * 12 + 5), "12 min");
        assert_eq!(elapsed(3600 * 2 + 60 * 5), "2 h 5 min");
    }
}
