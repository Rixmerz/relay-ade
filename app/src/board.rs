//! Right panel: the relay track of the selected session. Goals are numbered
//! legs read top to bottom: running, next, queued, finished.

use crate::App;
use crate::sidebar::more_button;
use crate::theme::{
    self, BATON, BATON_TEXT, BRICK, DONE, LINE, LINE_FIELD, MUTED, RAISED, SELECTED, SURFACE, TEXT,
    TEXT_2,
};
use eframe::egui::{self, Color32, RichText};
use relay_core::engine::{Goal, GoalStatus, Outcome, PASSED_ALONG, now_secs};
use std::time::Instant;

const SUMMARY_PREVIEW: usize = 180;
/// Width of the leg-number column left of each card.
const RAIL: f32 = 36.0;
const MARK_R: f32 = 12.0;
/// How long a deleted leg can be brought back.
const UNDO_WINDOW: std::time::Duration = std::time::Duration::from_secs(8);
/// Choices for the per-session leg time limit, in minutes (0 = off).
pub const LEG_LIMITS: [u64; 5] = [0, 15, 30, 60, 120];

/// Setting key for a session's leg time limit in minutes.
pub fn limit_key(session_id: i64) -> String {
    format!("leg_limit:{session_id}")
}

/// A leg deleted moments ago, kept so the toast can undo it.
pub struct Undo {
    pub session_id: i64,
    pub goal: Goal,
    pub index: usize,
    pub at: Instant,
    /// Its milestone. Membership is dropped on delete because ids are reused:
    /// the next leg added would otherwise inherit it.
    pub milestone: Option<i64>,
}

#[derive(Default)]
pub struct BoardState {
    /// Queued goal being dragged to a new place in the queue.
    pub dragging: Option<i64>,
    /// Where the card was grabbed, from its top-left corner.
    pub grab: egui::Vec2,
    /// Queued goal whose text is being edited, and the draft.
    pub editing: Option<(i64, String)>,
    pub undo: Option<Undo>,
    /// A prompt the hook just moved to the queue: (session, leg, when).
    /// The toast offers to send it now instead.
    pub stacked: Option<(i64, i64, Instant)>,
    /// The session the leg ids here belong to: each session counts its own,
    /// so a draft for leg 3 must not show up on another session's leg 3.
    session: Option<i64>,
    /// Long queued legs shown whole instead of cut short.
    pub expanded: std::collections::HashSet<i64>,
    /// How each card was last laid out, to keep its room while off screen.
    laid_out: std::collections::HashMap<i64, LaidOut>,
}

/// The room a card took, good while nothing it shows changed.
#[derive(Clone, Copy)]
struct LaidOut {
    content: u64,
    width: f32,
    /// Down to where the next card starts.
    height: f32,
    /// The card itself, from the top left corner of its room.
    card: egui::Rect,
}

/// Cards this far outside the visible part are laid out anyway, so scrolling
/// and Tab find the next ones ready.
const NEAR: f32 = 400.0;

/// Lays a card out with `add`, which returns its rectangle, or only leaves its
/// room when it is well off screen: with hundreds of legs, laying out cards
/// nobody sees took most of the frame. `content` is a hash of what it shows.
fn in_view(
    ui: &mut egui::Ui,
    st: &mut BoardState,
    id: i64,
    content: u64,
    add: impl FnOnce(&mut egui::Ui, &mut BoardState) -> egui::Rect,
) -> egui::Rect {
    let top = ui.cursor().min;
    let width = ui.available_width();
    let busy = st.dragging == Some(id) || st.editing.as_ref().is_some_and(|(e, _)| *e == id);
    let known = st
        .laid_out
        .get(&id)
        .filter(|l| !busy && l.content == content && l.width == width)
        .copied();
    if let Some(l) = known {
        let near = ui.clip_rect().expand(NEAR);
        if top.y > near.bottom() || top.y + l.height < near.top() {
            // One widget either way, or the ids of the cards below would
            // change as this one scrolls out, and close their open menus.
            ui.allocate_space(egui::vec2(width, l.height - ui.spacing().item_spacing.y));
            return l.card.translate(top.to_vec2());
        }
    }
    let card = add(ui, st);
    let laid_out = LaidOut {
        content,
        width,
        height: ui.cursor().top() - top.y,
        card: card.translate(-top.to_vec2()),
    };
    st.laid_out.insert(id, laid_out);
    card
}

fn hash_of(content: impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    content.hash(&mut h);
    h.finish()
}

fn done_in_view(
    ui: &mut egui::Ui,
    st: &mut BoardState,
    g: &Goal,
    others: &[(i64, String)],
    action: &mut Option<CardAction>,
) {
    let times = (g.started_at, g.finished_at, g.tokens);
    let content = hash_of((&g.text, &g.summary, &g.reason, &g.files, times));
    let content = hash_of((content, g.outcome.map(|o| o as u8)));
    in_view(ui, st, g.id, content, |ui, _| {
        let top = ui.cursor().min;
        done_card(ui, g, others, action);
        egui::Rect::from_min_max(top, ui.cursor().min)
    });
}

/// A queued leg longer than this shows its start and a "Show all" toggle, so
/// one pasted wall of text does not push the rest of the queue off screen.
const CARD_TEXT_MAX: usize = 240;

/// Why Pass now is off while Claude waits in the terminal.
const WAITING_HINT: &str = "Claude is waiting for your answer in the terminal; answer it first";

/// How long the "Added to the queue" toast stays.
const STACKED_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// "Added to the queue" with Pass now / Keep queued, for a prompt typed
/// while Claude worked. Keeping it queued is the default: the toast goes.
fn stacked_toast(app: &mut App, ui: &mut egui::Ui, sid: i64) {
    let Some((s, id, at)) = app.board_state.stacked else {
        return;
    };
    let queued = app
        .board(s)
        .goals()
        .iter()
        .find(|g| g.id == id && g.status == GoalStatus::Queued)
        .map(|g| g.text.clone());
    let Some(text) = queued.filter(|_| at.elapsed() < STACKED_WINDOW) else {
        app.board_state.stacked = None;
        return;
    };
    if s != sid {
        return;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(500));
    let (mut now, mut keep) = (false, false);
    egui::Frame::new()
        .fill(RAISED())
        .stroke(egui::Stroke::new(1.0, LINE_FIELD()))
        .corner_radius(theme::R_CONTROL)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            let short: String = text.chars().take(60).collect();
            ui.label(RichText::new("Added to the queue").small().color(TEXT_2()));
            ui.label(RichText::new(short).color(TEXT()));
            ui.horizontal(|ui| {
                let waiting = app.dialog_open(sid);
                now = ui
                    .add_enabled(!waiting, theme::primary_button("Pass now"))
                    .on_disabled_hover_text(WAITING_HINT)
                    .on_hover_text(
                        "Send it to Claude now, as you wrote it. The running leg keeps going, and nothing checks how this one ends.",
                    )
                    .clicked();
                keep = ui.button("Keep queued").clicked();
            });
        });
    ui.add_space(6.0);
    if now {
        app.board_state.stacked = None;
        let actions = app.board(sid).send_goal_now(id);
        app.apply(sid, actions);
    } else if keep {
        app.board_state.stacked = None;
    }
}

pub(crate) enum CardAction {
    Move(i64, usize),
    SendNow(i64),
    Delete(i64),
    Edit(i64, String),
    Retry(i64),
    Halt,
    /// Move a queued leg to another session.
    MoveTo(i64, i64),
    /// Put a leg in a milestone of the project, or take it out.
    SetMilestone(i64, Option<i64>),
    /// Send a queued leg as a plain prompt (true) or as `/goal` (false).
    AsPrompt(i64, bool),
    /// Put the folder back where a finished leg started, and queue it again.
    Rewind(i64),
    /// Send a finished leg's outcome to another session as context.
    HandOff(i64, i64),
    /// Send a leg cut short, or one that left the tests failing, again.
    Again(i64),
    /// Start a queued leg the way its card says, with auto-pass left as it is.
    Start(i64),
    /// Turn auto-pass on, past whatever stopped the queue.
    GoOn,
    /// A leg cut short was finished after all.
    MarkDone(i64),
}

/// Carries out a card action. The board and `relay ctl` both come here, so a
/// scripted test drives the same code a click does.
pub(crate) fn run_action(app: &mut App, sid: i64, a: CardAction) {
    // Keys typed now would land in Claude's open dialog (and could answer it)
    // instead of reaching Claude as a prompt.
    if matches!(a, CardAction::SendNow(_) | CardAction::Start(_)) && app.dialog_open(sid) {
        app.error = Some(WAITING_HINT.into());
        return;
    }
    if let CardAction::Rewind(id) = a {
        app.rewind_leg(sid, id);
        return;
    }
    if let CardAction::HandOff(id, to) = a {
        hand_off(app, sid, id, to);
        return;
    }
    if matches!(a, CardAction::Halt) {
        let actions = app.halt(sid);
        app.apply(sid, actions);
        return;
    }
    if let CardAction::MarkDone(id) = a {
        let before = app.board(sid).goals().to_vec();
        let actions = app.board(sid).mark_done(id);
        app.apply(sid, actions);
        app.gate_finished(sid, &before);
        return;
    }
    if matches!(a, CardAction::Again(_)) {
        // The same files may fail again, and that must stop the queue again.
        app.told_red.remove(&sid);
    }
    if let CardAction::Again(id) = a {
        let actions = app.board(sid).again(id);
        keep_milestone(app, sid, id);
        app.apply(sid, actions);
        return;
    }
    let b = app.board(sid);
    let actions = match a {
        CardAction::Start(id) => b.start_leg(id),
        CardAction::GoOn => b.set_autorun(true),
        CardAction::Move(id, to) => {
            let held = holds_queue(b, id);
            b.reorder(id, to);
            go_on(b, held)
        }
        CardAction::Delete(id) => {
            let index = b.goals().iter().position(|g| g.id == id);
            let goal = index.map(|i| b.goals()[i].clone());
            let held = holds_queue(b, id);
            b.delete(id);
            // The running leg stays: there is nothing to undo.
            if b.goals().iter().any(|g| g.id == id) {
                return;
            }
            let milestone = app.store.leg_milestone(sid, id).ok().flatten();
            let r = app.store.assign_leg(sid, id, None);
            app.report(r);
            if let (Some(goal), Some(index)) = (goal, index) {
                app.board_state.undo = Some(Undo {
                    session_id: sid,
                    goal,
                    index,
                    at: Instant::now(),
                    milestone,
                });
            }
            go_on(app.board(sid), held)
        }
        CardAction::MoveTo(id, to) => {
            let held = holds_queue(b, id);
            if let Some(goal) = b.take_goal(id) {
                let ms = app.store.leg_milestone(sid, id).ok().flatten();
                let _ = app.store.assign_leg(sid, id, None);
                app.persist(sid);
                let actions = app.board(to).push_goal(goal);
                let new_id = app.board(to).goals().last().map(|g| g.id);
                if let (Some(m), Some(n)) = (ms, new_id) {
                    let r = app.store.assign_leg(to, n, Some(m));
                    app.report(r);
                }
                app.apply(to, actions);
            }
            go_on(app.board(sid), held)
        }
        CardAction::SetMilestone(id, m) => {
            let r = app.store.assign_leg(sid, id, m);
            app.report(r);
            Vec::new()
        }
        CardAction::SendNow(id) => b.send_goal_now(id),
        CardAction::Edit(id, text) => {
            b.edit(id, &text);
            Vec::new()
        }
        CardAction::Retry(id) => b.retry(id),
        CardAction::AsPrompt(id, plain) => {
            b.set_as_prompt(id, plain);
            Vec::new()
        }
        CardAction::Halt
        | CardAction::Again(_)
        | CardAction::Rewind(_)
        | CardAction::HandOff(..)
        | CardAction::MarkDone(_) => Vec::new(),
    };
    app.apply(sid, actions);
}

/// The new copy of finished leg `id` belongs to the same milestone.
fn keep_milestone(app: &mut App, sid: i64, id: i64) {
    let Some(milestone) = app.store.leg_milestone(sid, id).ok().flatten() else {
        return;
    };
    let goals = app.board(sid).goals();
    let text = goals.iter().find(|g| g.id == id).map(|g| g.text.clone());
    let copy =
        |g: &&Goal| g.id != id && g.status != GoalStatus::Done && Some(&g.text) == text.as_ref();
    if let Some(copy) = goals.iter().find(copy).map(|g| g.id) {
        app.persist(sid);
        let r = app.store.assign_leg(sid, copy, Some(milestone));
        app.report(r);
    }
}

/// Whether the queue waits for the user to say what to do with leg `id`.
fn holds_queue(b: &relay_core::engine::Engine, id: i64) -> bool {
    b.goals().iter().any(|g| g.id == id && g.is_interrupted())
}

/// Once the user decided about the leg that held the queue, it goes on.
fn go_on(b: &mut relay_core::engine::Engine, held: bool) -> Vec<relay_core::engine::Action> {
    let on = b.autorun;
    if held { b.set_autorun(on) } else { Vec::new() }
}

/// What the running card shows besides the goal itself.
struct RunInfo {
    busy: bool,
    number: usize,
    activity: Option<(String, Option<String>)>,
    pending: Option<String>,
    context: u64,
    live: bool,
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    let Some(sid) = app.selected else {
        ui.label(
            RichText::new("Queue")
                .font(theme::title(15.0))
                .color(TEXT()),
        );
        theme::empty_state(ui, "Open a session to see its queue.");
        return;
    };
    if app.board_state.session != Some(sid) {
        let st = &mut app.board_state;
        st.session = Some(sid);
        st.editing = None;
        st.dragging = None;
        st.expanded.clear();
        st.laid_out.clear();
    }
    let live = app.is_live(sid);
    let waiting = app.needs_you.contains_key(&sid);
    let passing: Vec<i64> = {
        let b = app.board(sid);
        b.goals()
            .iter()
            .map(|g| g.id)
            .filter(|id| b.is_passing(*id))
            .collect()
    };
    let (goals, busy, autorun, activity, pending, context) = {
        let b = app.board(sid);
        (
            b.goals().to_vec(),
            b.is_busy(),
            b.autorun,
            b.activity()
                .map(|(n, d)| (n.to_string(), d.map(str::to_string))),
            b.pending_reason().map(str::to_string),
            b.context_tokens(),
        )
    };
    let can_start = app.board(sid).can_start();
    let others = other_sessions(app, sid);
    let ms_list: Vec<(i64, String)> = app
        .store
        .session_place(sid)
        .ok()
        .flatten()
        .and_then(|(p, _)| app.store.milestones(p).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|m| (m.id, m.name))
        .collect();
    let leg_ms = app.store.session_leg_milestones(sid).unwrap_or_default();
    header(app, ui, sid, live, autorun, &goals);
    ui.add_space(4.0);
    undo_toast(app, ui, sid);
    stacked_toast(app, ui, sid);
    let mut action = None;
    held_line(app, ui, sid, &mut action);
    overlap_warning(app, ui, sid, &goals);
    if goals.is_empty() {
        theme::empty_state(
            ui,
            "No legs yet. A leg is one task for Claude: type it in Claude's prompt while it works, or start a line with >>.",
        );
        ui.vertical_centered(|ui| {
            if ui.button("Add legs…").clicked() {
                app.palette.add_legs = Some(String::new());
            }
        });
        return;
    }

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
            let first_leg = done.iter().filter(|g| !g.checkpoint).count() + 1;
            for g in &running {
                let info = RunInfo {
                    busy,
                    number: first_leg,
                    activity: activity.clone(),
                    pending: pending.clone(),
                    context,
                    live,
                };
                running_card(ui, g, &info, &mut action);
            }
            let first_queued = first_leg + running.len();
            if queued.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("Nothing waiting.").color(MUTED()));
            }
            let mut rects = Vec::with_capacity(queued.len());
            let mut stops = 0;
            for (i, g) in queued.iter().enumerate() {
                // Review stops are not legs: they take no number.
                stops += usize::from(g.checkpoint);
                let ctx = QueueCtx {
                    index: i,
                    total: queued.len(),
                    leg: first_queued + i - stops,
                    after_running: !running.is_empty(),
                    autorun,
                    busy: !can_start,
                    live,
                    waiting,
                    passing: passing.contains(&g.id),
                    others: &others,
                    milestones: &ms_list,
                    milestone: leg_ms
                        .get(&g.id)
                        .and_then(|m| ms_list.iter().find(|(id, _)| id == m)),
                };
                let st = &mut app.board_state;
                let content = hash_of((
                    (&g.text, g.sends_as_prompt(), g.stacked, ctx.milestone),
                    (i == 0, i + 1 == queued.len(), ctx.after_running),
                    (autorun, ctx.busy, live, waiting, ctx.passing),
                    st.expanded.contains(&g.id),
                ));
                rects.push(in_view(ui, st, g.id, content, |ui, st| {
                    queued_card(ui, st, g, ctx, &mut action)
                }));
            }
            drop_target(ui, &mut app.board_state, &queued, &rects, &mut action);
            if !done.is_empty() {
                ui.add_space(14.0);
                ui.separator();
                section(
                    ui,
                    "Finished",
                    done.iter().filter(|g| !g.checkpoint).count(),
                );
                // The list runs newest first: the first few stay open and
                // older ones fold under "N earlier".
                let (recent, older) = done.split_at(done.len().min(DONE_SHOWN));
                for g in recent {
                    done_in_view(ui, &mut app.board_state, g, &others, &mut action);
                }
                if !older.is_empty() {
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{} earlier", older.len()))
                            .small()
                            .color(MUTED()),
                    )
                    .id_salt(("older-done", sid))
                    .show(ui, |ui| {
                        for g in older {
                            done_in_view(ui, &mut app.board_state, g, &others, &mut action);
                        }
                    });
                }
            }
            ui.add_space(12.0);
        });

    if let Some(a) = action {
        run_action(app, sid, a);
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, sid: i64, live: bool, autorun: bool, goals: &[Goal]) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Queue")
                .font(theme::title(15.0))
                .color(TEXT()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            more_button(ui, |ui| header_menu(app, ui, sid, goals));
            let mut on = autorun;
            let toggle = theme::with_marks(ui, |ui| {
                ui.add_enabled(live, egui::Checkbox::new(&mut on, "Auto-pass"))
            })
            .on_hover_text("Send the next leg when one finishes. With hook-n-hooks installed, it stops if the tests fail. Off after a restart.")
            .on_disabled_hover_text("Launch the session to run its queue");
            if toggle.changed() {
                let actions = app.board(sid).set_autorun(on);
                app.apply(sid, actions);
            }
        });
    });
}

fn header_menu(app: &mut App, ui: &mut egui::Ui, sid: i64, goals: &[Goal]) {
    if ui
        .button("Add legs…")
        .on_hover_text("Type or paste legs, or queue a saved template")
        .clicked()
    {
        app.palette.add_legs = Some(String::new());
    }
    if ui
        .button("Add review stop")
        .on_hover_text("Auto-pass halts here so you can check the work so far")
        .clicked()
    {
        app.board(sid).add_checkpoint();
        app.persist(sid);
    }
    let finished = goals
        .iter()
        .any(|g| g.status == GoalStatus::Done && !g.checkpoint);
    let copy = ui
        .add_enabled(finished, egui::Button::new("Copy finished legs"))
        .on_hover_text("As Markdown, for a commit message or a standup");
    if copy.clicked() {
        ui.ctx().copy_text(finished_markdown(goals));
    }
    ui.separator();
    ui.label(RichText::new("Leg time limit").small().color(MUTED()));
    let key = limit_key(sid);
    let current: u64 = app
        .store
        .setting(&key)
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    for m in LEG_LIMITS {
        let label = if m == 0 {
            "Off".to_string()
        } else {
            format!("{m} min")
        };
        if theme::with_marks(ui, |ui| ui.radio(current == m, label)).clicked() {
            let r = app.store.set_setting(&key, &m.to_string());
            app.report(r);
        }
    }
    ui.separator();
    if ui
        .button("Hide the queue")
        .on_hover_text("Ctrl+Shift+G hides it and brings it back")
        .clicked()
    {
        app.hide_board = true;
    }
    let transcript = app
        .store
        .session(sid)
        .ok()
        .flatten()
        .and_then(|s| s.claude_id)
        .and_then(|uuid| crate::session::find_transcript(&uuid));
    let open = ui
        .add_enabled(transcript.is_some(), egui::Button::new("Open transcript"))
        .on_hover_text("The session's full Claude log, every leg included")
        .on_disabled_hover_text("No transcript yet: the session has not run");
    if open.clicked()
        && let Some(path) = &transcript
    {
        crate::open_path(&path.to_string_lossy());
    }
}

/// Every other Claude session, as (id, "project / session"), for "Move to".
fn other_sessions(app: &App, sid: i64) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    for p in app.store.projects().unwrap_or_default() {
        for r in app.store.routes(p.id).unwrap_or_default() {
            for s in app.store.sessions(r.id).unwrap_or_default() {
                if s.id != sid && s.claude_id.is_some() {
                    out.push((s.id, format!("{} / {}", p.name, s.name)));
                }
            }
        }
    }
    out
}

/// "1 leg", "3 legs".
pub(crate) fn legs(n: usize) -> String {
    if n == 1 {
        "1 leg".into()
    } else {
        format!("{n} legs")
    }
}

/// Legs finished this long ago no longer count as overlapping work.
const OVERLAP_WINDOW_SECS: i64 = 6 * 3600;

/// Files this session's recent legs touched, for overlap checks.
fn recent_files(goals: &[Goal], now: i64) -> Vec<String> {
    goals
        .iter()
        .filter(|g| match g.status {
            GoalStatus::Doing => true,
            GoalStatus::Done => g.finished_at.is_some_and(|t| now - t < OVERLAP_WINDOW_SECS),
            _ => false,
        })
        .flat_map(|g| g.files.iter().cloned())
        .collect()
}

/// Files this session and another session in the same folder both edited
/// lately: two Claudes on one file overwrite each other.
pub(crate) fn overlaps(app: &mut App, sid: i64, goals: &[Goal]) -> Vec<(String, String)> {
    let now = relay_core::engine::now_secs();
    let mine = recent_files(goals, now);
    if mine.is_empty() {
        return Vec::new();
    }
    let Some((_, dir)) = app.store.session_place(sid).ok().flatten() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (other, name) in other_sessions(app, sid) {
        let same_dir =
            app.store.session_place(other).ok().flatten().map(|p| p.1) == Some(dir.clone());
        if !same_dir {
            continue;
        }
        let theirs = recent_files(app.board(other).goals(), now);
        for f in mine.iter().filter(|f| theirs.contains(f)) {
            if !out.iter().any(|(x, _): &(String, String)| x == f) {
                out.push((f.clone(), name.clone()));
            }
        }
    }
    out
}

fn overlap_warning(app: &mut App, ui: &mut egui::Ui, sid: i64, goals: &[Goal]) {
    let shared = overlaps(app, sid, goals);
    if shared.is_empty() {
        return;
    }
    let names: Vec<String> = shared
        .iter()
        .take(3)
        .map(|(f, s)| format!("{} (also {s})", file_name(f)))
        .collect();
    let more = shared.len().saturating_sub(3);
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    ui.label(
        RichText::new(format!("⚠ Same files as another session: {}{tail}", names.join(", ")))
            .small()
            .color(BRICK()),
    )
    .on_hover_text("Two sessions editing one file overwrite each other's work. Finish one, or hand its outcome off to the other.");
    ui.add_space(4.0);
}

/// "Leg deleted · Undo" for a few seconds after a delete.
fn undo_toast(app: &mut App, ui: &mut egui::Ui, sid: i64) {
    if app
        .board_state
        .undo
        .as_ref()
        .is_some_and(|u| u.at.elapsed() > UNDO_WINDOW)
    {
        app.board_state.undo = None;
    }
    let Some(u) = app
        .board_state
        .undo
        .as_ref()
        .filter(|u| u.session_id == sid)
    else {
        return;
    };
    let mut undo = false;
    egui::Frame::new()
        .fill(RAISED())
        .stroke(egui::Stroke::new(1.0, LINE_FIELD()))
        .corner_radius(theme::R_CONTROL)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let text: String = u.goal.text.chars().take(40).collect();
                ui.label(
                    RichText::new(format!("Deleted: {text}"))
                        .small()
                        .color(TEXT_2()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    undo = ui.button("Undo").clicked();
                });
            });
        });
    ui.add_space(6.0);
    if undo && let Some(u) = app.board_state.undo.take() {
        let id = u.goal.id;
        let text = u.goal.text.clone();
        app.board(sid).restore(u.goal, u.index);
        // `restore` refuses when a new leg took the id meanwhile.
        let back = app
            .board(sid)
            .goals()
            .iter()
            .any(|g| g.id == id && g.text == text);
        if let (true, Some(m)) = (back, u.milestone) {
            let r = app.store.assign_leg(sid, id, Some(m));
            app.report(r);
        }
        app.persist(sid);
    }
}

/// Why the queue is not moving, and what to do about it, above its legs. A
/// queue that stopped on its own must not look like one that ended well.
fn held_line(app: &mut App, ui: &mut egui::Ui, sid: i64, action: &mut Option<CardAction>) {
    let live = app.is_live(sid);
    let waiting = app.needs_you.contains_key(&sid);
    let limit = app.resume_time(sid);
    let b = app.board(sid);
    let left = b.goals().iter().any(|g| g.status == GoalStatus::Queued);
    let ready = live && !waiting;
    let hint = if waiting {
        WAITING_HINT
    } else {
        "Launch the session first"
    };
    if let Some(g) = b.held_by_red().cloned() {
        notice(ui, BRICK(), |ui| {
            let title = if left {
                "✖ Queue stopped: the tests fail"
            } else {
                "✖ The tests fail"
            };
            ui.label(RichText::new(title).font(theme::title(14.0)).color(TEXT()));
            ui.add(
                egui::Label::new(RichText::new(format!("After: {}", g.text)).color(TEXT_2()))
                    .truncate(),
            );
            ui.horizontal_wrapped(|ui| {
                let again = ui
                    .add_enabled(ready, theme::compact_button("Send again"))
                    .on_hover_text("Claude does this leg over, before the rest of the queue")
                    .on_disabled_hover_text(hint);
                if again.clicked() {
                    *action = Some(CardAction::Again(g.id));
                }
                if left {
                    let on = ui
                        .add_enabled(ready, theme::compact_button("Go on anyway"))
                        .on_hover_text(
                            "Turn auto-pass on and send the next leg, with the tests failing",
                        )
                        .on_disabled_hover_text(hint);
                    if on.clicked() {
                        *action = Some(CardAction::GoOn);
                    }
                }
            });
            closed_line(ui, live);
        });
        return;
    }
    if !left {
        return;
    }
    if b.held_for_review() {
        notice(ui, LINE_FIELD(), |ui| {
            ui.label(
                RichText::new("‖ Stopped for your review")
                    .font(theme::title(14.0))
                    .color(TEXT()),
            );
            let on = ui
                .add_enabled(ready, theme::compact_button("Go on"))
                .on_hover_text("Turn auto-pass on and send the next leg")
                .on_disabled_hover_text(hint);
            if on.clicked() {
                *action = Some(CardAction::GoOn);
            }
            closed_line(ui, live);
        });
        return;
    }
    let cut_short = b
        .goals()
        .iter()
        .find(|g| g.status == GoalStatus::Queued)
        .is_some_and(Goal::is_interrupted);
    let why = if !live {
        "The session is closed. Launch it to run its queue.".to_string()
    } else if waiting {
        "Claude waits for your answer in the terminal.".to_string()
    } else if let (Some(at), true) = (limit, b.rate_limited().is_some()) {
        format!("Usage limit reached. The queue goes on at {at}.")
    } else if cut_short {
        "The first leg was cut short. Send it again or mark it done.".to_string()
    } else if !b.autorun {
        "Auto-pass is off. Legs wait until you start them.".to_string()
    } else {
        return;
    };
    ui.label(RichText::new(why).small().color(TEXT_2()));
    ui.add_space(4.0);
}

/// Why a notice's buttons are off when the session does not run.
fn closed_line(ui: &mut egui::Ui, live: bool) {
    if !live {
        let line = RichText::new("The session is closed. Launch it to go on.").small();
        ui.label(line.color(TEXT_2()));
    }
}

/// A boxed message at the top of the queue.
fn notice(ui: &mut egui::Ui, edge: Color32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(RAISED())
        .stroke(egui::Stroke::new(1.0, edge))
        .corner_radius(theme::R_CONTROL)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(8.0);
}

/// How a finished leg's end looks: its mark, and the words that go with it.
pub(crate) struct Ending {
    pub mark: &'static str,
    pub color: Color32,
    pub words: &'static str,
    hint: &'static str,
}

/// Only a leg something checked gets the green mark.
pub(crate) fn ending(g: &Goal) -> Ending {
    let (mark, color, words, hint) = match g.outcome {
        Some(Outcome::Met) => (
            "✔",
            DONE(),
            "Met",
            "Claude's /goal evaluator marked it met, for this reason",
        ),
        Some(Outcome::Red | Outcome::RedPassed) => (
            "✖",
            BRICK(),
            "Tests fail",
            "The /goal evaluator marked it met, but the project's tests failed when it ended",
        ),
        Some(Outcome::Sent) if g.reason.as_deref() == Some(PASSED_ALONG) => (
            "→",
            MUTED(),
            "Sent, not checked",
            "Claude took it during another leg. Nothing checked how it went.",
        ),
        Some(Outcome::Sent) => (
            "→",
            MUTED(),
            "Answered, not checked",
            "It went as a plain prompt, so it ended with Claude's reply",
        ),
        Some(Outcome::ByHand) => ("✔", MUTED(), "Marked done by you", "You said it was done"),
        None => ("✔", MUTED(), "", "Finished before Relay kept how legs end"),
    };
    Ending {
        mark,
        color,
        words,
        hint,
    }
}

/// Finished legs, oldest first, as a Markdown list with their summaries.
pub fn finished_markdown(goals: &[Goal]) -> String {
    let mut out = String::new();
    for g in goals
        .iter()
        .filter(|g| g.status == GoalStatus::Done && !g.checkpoint)
    {
        let red = if g.outcome.is_some_and(Outcome::is_red) {
            " (tests fail)"
        } else if g.outcome == Some(Outcome::Sent) {
            " (not checked)"
        } else {
            ""
        };
        out.push_str(&format!("- {}{red}\n", g.text));
        if let Some(s) = &g.summary {
            let first = plain(s)
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .to_string();
            if !first.is_empty() {
                out.push_str(&format!("  {}\n", first.trim()));
            }
        }
    }
    out
}

/// Token counts that fit a card: "950", "38k", "1.2M".
pub fn short_count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn files_changed(n: usize) -> String {
    if n == 1 {
        "1 file changed".to_string()
    } else {
        format!("{n} files changed")
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Finished legs shown open; older ones fold under "N earlier".
const DONE_SHOWN: usize = 3;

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
    /// Baton ring: the leg that goes next.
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

fn running_card(ui: &mut egui::Ui, g: &Goal, info: &RunInfo, action: &mut Option<CardAction>) {
    let leg = Leg {
        number: info.number,
        mark: Mark::Running,
        border: BATON(),
        fill: SELECTED(),
        line_below: Some(BATON()),
    };
    card(ui, leg, egui::Sense::hover(), |ui| {
        ui.horizontal(|ui| {
            if info.busy {
                theme::spinner(ui);
            }
            let since = g.started_at.map(|t| elapsed(now_secs() - t));
            let mut state = match (info.busy, since) {
                (true, Some(d)) => format!("Running · {d}"),
                (true, None) => "Running".to_string(),
                (false, _) => "Running · waiting for the turn to end".to_string(),
            };
            if let Some(t) = g.tokens {
                state.push_str(&format!(" · {} tokens", short_count(t as u64)));
            }
            ui.label(RichText::new(state).small().color(BATON_TEXT()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let stop = ui
                    .add_enabled(info.live, theme::compact_button("Stop"))
                    .on_hover_text(
                        "Interrupt this leg, put it back in the queue and pause auto-pass",
                    );
                if stop.clicked() {
                    *action = Some(CardAction::Halt);
                }
            });
        });
        ui.label(
            RichText::new(&g.text)
                .font(theme::title(14.0))
                .color(TEXT()),
        );
        if let Some((tool, detail)) = &info.activity {
            let target = detail.as_deref().map(file_name).unwrap_or("");
            ui.label(
                RichText::new(format!("{tool} {target}").trim_end().to_string())
                    .font(egui::FontId::monospace(11.0))
                    .color(TEXT_2()),
            )
            .on_hover_text(detail.clone().unwrap_or_default());
        }
        if let Some(r) = &info.pending {
            ui.label(
                RichText::new(format!("Not yet: {}", plain(r)))
                    .small()
                    .color(TEXT_2()),
            )
            .on_hover_text("The /goal evaluator's latest reason for not marking it met");
        }
        let mut meta = Vec::new();
        if !g.files.is_empty() {
            meta.push(files_changed(g.files.len()));
        }
        if info.context > 0 {
            meta.push(format!("context {}", short_count(info.context)));
        }
        if !meta.is_empty() {
            ui.label(RichText::new(meta.join(" · ")).small().color(MUTED()))
                .on_hover_text(
                    "Context: tokens the last call carried. Claude compacts when it fills up.",
                );
        }
    });
}

/// Room a "move" arrow takes on a card, with the space beside it.
const ARROW_W: f32 = 42.0;

#[derive(Clone, Copy)]
struct QueueCtx<'a> {
    index: usize,
    total: usize,
    /// Leg number shown on the rail.
    leg: usize,
    /// A leg is running, so the first queued one is "Next".
    after_running: bool,
    autorun: bool,
    /// Something is under way, so a leg started now would not reach Claude.
    busy: bool,
    live: bool,
    /// Claude waits for an answer in the terminal; typed keys would go there.
    waiting: bool,
    /// Sent with Pass now; Claude has not taken the prompt yet.
    passing: bool,
    /// Sessions this leg can move to.
    others: &'a [(i64, String)],
    /// The project's milestones, and the one this leg is in.
    milestones: &'a [(i64, String)],
    milestone: Option<&'a (i64, String)>,
}

fn queued_card(
    ui: &mut egui::Ui,
    st: &mut BoardState,
    g: &Goal,
    q: QueueCtx,
    action: &mut Option<CardAction>,
) -> egui::Rect {
    if g.checkpoint {
        return checkpoint_card(ui, g, q, action);
    }
    let next = q.index == 0;
    let leg = Leg {
        number: q.leg,
        mark: if next { Mark::Next } else { Mark::Waiting },
        border: if next { LINE_FIELD() } else { LINE() },
        fill: RAISED(),
        line_below: (q.index + 1 < q.total).then_some(LINE_FIELD()),
    };
    let dragged = st.dragging == Some(g.id);
    let handle = card(ui, leg, egui::Sense::drag(), |ui| {
        if dragged {
            ui.multiply_opacity(0.4);
        }
        // Selectable text would take the press and turn a drag into a selection.
        if next {
            let label = if !q.autorun || g.is_interrupted() {
                "Next · waits for you"
            } else if q.after_running {
                "Next · goes when the running leg ends"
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
        let origin = g.stacked.then_some("from Claude's prompt");
        let milestone = q.milestone.map(|(_, name)| format!("◆ {name}"));
        let sends = if g.sends_as_prompt() {
            "sends as a prompt"
        } else {
            "sends as /goal"
        };
        let tags: Vec<String> = milestone
            .into_iter()
            .chain(origin.map(String::from))
            .chain(std::iter::once(sends.to_string()))
            .collect();
        let mut why = String::from(if g.sends_as_prompt() {
            "Typed as is, for one reply. Change it in ⋯."
        } else {
            "Sent as /goal: Claude works until the evaluator marks it met. Change it in ⋯."
        });
        if g.stacked {
            why.insert_str(
                0,
                "Typed in Claude's prompt while it worked, then queued by the hook. ",
            );
        }
        ui.add(
            egui::Label::new(RichText::new(tags.join(" · ")).small().color(MUTED()))
                .selectable(false),
        )
        .on_hover_text(why);
        if let Some(r) = g.reason.as_deref().filter(|_| g.is_stalled()) {
            ui.add(
                egui::Label::new(RichText::new(plain(r)).small().color(TEXT()))
                    .selectable(false),
            )
            .on_hover_text(if g.is_interrupted() {
                "The legs after it may build on it, so the queue waits for you: look at what it left, then send it again or mark it done."
            } else {
                "Relay set this leg aside (Claude kept waiting on you, or you cleared its /goal), so the legs after it run first. Drag it when it can go on, and it runs again."
            });
        }
        ui.horizontal(|ui| {
            if g.is_interrupted() {
                let again = ui
                    .add_enabled(q.live && !q.waiting, theme::compact_button("Send again"))
                    .on_hover_text("Claude goes on in the same conversation, with what it already did")
                    .on_disabled_hover_text("Launch the session first");
                if again.clicked() {
                    *action = Some(CardAction::Again(g.id));
                }
                if ui.add(theme::compact_button("Mark done")).clicked() {
                    *action = Some(CardAction::MarkDone(g.id));
                }
            }
            if q.passing {
                ui.label(RichText::new("Sent · waiting for Claude to take it").small().color(TEXT_2()))
                    .on_hover_text("Claude has the prompt; this card finishes when it shows up in the conversation");
            }
            let idle = !q.autorun && !q.after_running && !q.busy;
            if next && idle && !q.passing && !g.is_interrupted() && !g.sends_as_prompt() {
                let start = ui
                    .add_enabled(q.live && !q.waiting, theme::compact_button("Start"))
                    .on_hover_text("Send it as /goal: Claude works until the evaluator marks it met. The legs after it still wait.")
                    .on_disabled_hover_text(if q.waiting {
                        WAITING_HINT
                    } else {
                        "Launch the session first"
                    });
                if start.clicked() {
                    *action = Some(CardAction::Start(g.id));
                }
            }
            let send = (!q.passing && !g.is_interrupted()).then(|| {
                ui.add_enabled(q.live && !q.waiting, theme::compact_button("Pass now"))
                    .on_hover_text(
                        "Send the text to Claude now, as you wrote it. The running leg keeps going, and nothing checks how this one ends.",
                    )
                    .on_disabled_hover_text(if q.waiting {
                        WAITING_HINT
                    } else {
                        "Launch the session first"
                    })
            });
            if send.is_some_and(|r| r.clicked()) {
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
                    let plain = g.sends_as_prompt();
                    let (label, hint) = if plain {
                        (
                            "Send as /goal",
                            "Claude works until the evaluator marks it met",
                        )
                    } else {
                        ("Send as a plain prompt", "One reply, no /goal evaluator")
                    };
                    if ui.button(label).on_hover_text(hint).clicked() {
                        *action = Some(CardAction::AsPrompt(g.id, !plain));
                    }
                    if !q.milestones.is_empty() {
                        ui.menu_button("Milestone", |ui| {
                            let current = q.milestone.map(|(id, _)| *id);
                            if ui.radio(current.is_none(), "None").clicked() {
                                *action = Some(CardAction::SetMilestone(g.id, None));
                            }
                            for (id, name) in q.milestones {
                                if ui.radio(current == Some(*id), name).clicked() {
                                    *action = Some(CardAction::SetMilestone(g.id, Some(*id)));
                                }
                            }
                        });
                    }
                    if !q.others.is_empty() {
                        ui.menu_button("Move to session", |ui| {
                            for (id, name) in q.others {
                                if ui.button(name).clicked() {
                                    *action = Some(CardAction::MoveTo(g.id, *id));
                                }
                            }
                        });
                    }
                    ui.separator();
                    if ui
                        .button(RichText::new("Delete leg").color(BRICK()))
                        .clicked()
                    {
                        *action = Some(CardAction::Delete(g.id));
                    }
                });
                // A narrow panel keeps these in the menu only.
                let arrows = ui.available_width() > 2.0 * ARROW_W;
                if arrows
                    && q.index + 1 < q.total
                    && ui.add(theme::compact_button("↓")).on_hover_text("Move down").clicked()
                {
                    *action = Some(CardAction::Move(g.id, q.index + 1));
                }
                if arrows && q.index > 0 && ui.add(theme::compact_button("↑")).on_hover_text("Move up").clicked() {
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

/// A review stop in the queue: a thin dashed marker, draggable like a leg.
fn checkpoint_card(
    ui: &mut egui::Ui,
    g: &Goal,
    q: QueueCtx,
    action: &mut Option<CardAction>,
) -> egui::Rect {
    ui.add_space(2.0);
    let row = ui.horizontal(|ui| {
        ui.add_space(RAIL);
        let r = ui
            .label(
                RichText::new("‖ Stop here for review")
                    .small()
                    .color(TEXT_2()),
            )
            .on_hover_text("Auto-pass halts when it reaches this point");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(theme::compact_button("✕"))
                .on_hover_text("Remove the stop")
                .clicked()
            {
                *action = Some(CardAction::Delete(g.id));
            }
            if q.index + 1 < q.total
                && ui
                    .add(theme::compact_button("↓"))
                    .on_hover_text("Move down")
                    .clicked()
            {
                *action = Some(CardAction::Move(g.id, q.index + 1));
            }
            if q.index > 0
                && ui
                    .add(theme::compact_button("↑"))
                    .on_hover_text("Move up")
                    .clicked()
            {
                *action = Some(CardAction::Move(g.id, q.index - 1));
            }
        });
        r.rect
    });
    let rect = row.response.rect;
    let y = rect.center().y;
    let p = ui.painter();
    let mut x = rect.left() + RAIL / 2.0 - 8.0;
    while x < rect.left() + RAIL - 4.0 {
        p.hline(x..=x + 3.0, y, egui::Stroke::new(1.5, LINE_FIELD()));
        x += 6.0;
    }
    ui.add_space(8.0);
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
        card_text(ui, st, g);
        return false;
    };
    let hint = ui.label(
        RichText::new("Editing · Enter saves, Esc cancels")
            .small()
            .color(MUTED()),
    );
    let edit = theme::field(
        ui,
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
            // Shift+Enter is a new line.
            i.key_pressed(egui::Key::Enter) && !i.modifiers.shift,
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

/// A queued leg's text, cut at a word near `CARD_TEXT_MAX` unless expanded.
fn card_text(ui: &mut egui::Ui, st: &mut BoardState, g: &Goal) {
    let long = g.text.chars().count() > CARD_TEXT_MAX;
    let open = st.expanded.contains(&g.id);
    let text = if long && !open {
        format!("{}…", cut_at_word(&g.text, CARD_TEXT_MAX))
    } else {
        g.text.clone()
    };
    // Selectable text would take the press and turn a drag into a selection.
    ui.add(egui::Label::new(RichText::new(text).color(TEXT())).selectable(false));
    if !long {
        return;
    }
    let words = g.text.split_whitespace().count();
    let label = if open {
        "Show less".to_string()
    } else {
        format!("Show all · {words} words")
    };
    if ui.link(RichText::new(label).small()).clicked() && !st.expanded.remove(&g.id) {
        st.expanded.insert(g.id);
    }
}

/// The start of `text`, at most `max` characters, ending on a whole word.
fn cut_at_word(text: &str, max: usize) -> &str {
    let end = text.char_indices().nth(max).map_or(text.len(), |(i, _)| i);
    let head = &text[..end];
    match head.rfind(' ') {
        Some(i) if i > max / 2 => head[..i].trim_end(),
        _ => head,
    }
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
    let (over_trash, trash_top) = trash(ui, pos);
    // Slot k = before card k; rects.len() = after the last one.
    let slot = rects
        .iter()
        .position(|r| pos.y < r.center().y)
        .unwrap_or(rects.len());
    let unchanged = over_trash || slot == from || slot == from + 1;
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
        // Over the bin, the card lifts above it so the bin stays visible.
        .fixed_pos(if over_trash {
            egui::pos2(pos.x - st.grab.x, trash_top - 64.0)
        } else {
            pos - st.grab
        })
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
                    let (label, color) = if over_trash {
                        ("Delete", BRICK())
                    } else {
                        ("Moving", BATON())
                    };
                    ui.label(RichText::new(label).small().color(color));
                    ui.label(RichText::new(&queued[from].text).color(TEXT()));
                });
        });
    if ui.input(|i| i.pointer.any_released()) {
        st.dragging = None;
        if over_trash {
            *action = Some(CardAction::Delete(id));
        } else if !unchanged {
            let to = if slot > from { slot - 1 } else { slot };
            *action = Some(CardAction::Move(id, to));
        }
    }
}

/// The floating bin shown at the foot of the board while a card is dragged.
/// Returns whether the pointer is over it, so a release there deletes, and
/// its top edge.
fn trash(ui: &egui::Ui, pos: egui::Pos2) -> (bool, f32) {
    let view = ui.clip_rect();
    let size = egui::vec2(view.width().min(220.0), 52.0);
    let rect = egui::Rect::from_center_size(
        egui::pos2(view.center().x, view.bottom() - size.y / 2.0 - 12.0),
        size,
    );
    let over = rect.contains(pos);
    let (fill, line, text) = if over {
        (BRICK(), BRICK(), "Release to delete")
    } else {
        (RAISED(), LINE_FIELD(), "Drop here to delete")
    };
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("queue-trash"),
    ));
    painter.rect(
        rect,
        theme::R_CARD,
        if over {
            fill.gamma_multiply(0.25)
        } else {
            fill
        },
        egui::Stroke::new(if over { 2.0 } else { 1.0 }, line),
        egui::StrokeKind::Inside,
    );
    bin_icon(&painter, rect.left_center() + egui::vec2(24.0, 0.0), line);
    painter.text(
        rect.center() + egui::vec2(12.0, 0.0),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(14.0),
        if over { TEXT() } else { TEXT_2() },
    );
    (over, rect.top())
}

/// A small waste bin drawn with strokes: the bundled fonts carry no bin glyph.
fn bin_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let s = egui::Stroke::new(1.5, color);
    let body = egui::Rect::from_center_size(c + egui::vec2(0.0, 2.0), egui::vec2(12.0, 13.0));
    painter.rect_stroke(body, 2.0, s, egui::StrokeKind::Middle);
    painter.hline(c.x - 8.0..=c.x + 8.0, body.top() - 2.0, s);
    painter.hline(c.x - 3.0..=c.x + 3.0, body.top() - 5.0, s);
    for dx in [-3.0, 0.0, 3.0] {
        painter.vline(c.x + dx, body.top() + 3.0..=body.bottom() - 3.0, s);
    }
}

/// Strips markdown emphasis that reads as noise in a plain label.
fn plain(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

/// The relay between sessions: the finished leg's outcome reaches another
/// session as a prompt, so its work starts from what this one learned.
fn hand_off(app: &mut App, from: i64, id: i64, to: i64) {
    let Some(g) = app.board(from).goals().iter().find(|g| g.id == id).cloned() else {
        return;
    };
    let name = app
        .all_sessions()
        .into_iter()
        .find(|(s, _)| *s == from)
        .map(|(_, n)| n)
        .unwrap_or_default();
    let mut text = format!(
        "Context from session \"{name}\", which finished \"{}\"",
        g.text
    );
    if let Some(sum) = g.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        text.push_str(&format!(": {sum}"));
    }
    if !g.files.is_empty() {
        text.push_str(&format!(" Files it changed: {}.", g.files.join(", ")));
    }
    text.push_str(
        " Take it into account in your next work; no reply needed beyond a short acknowledgment.",
    );
    let b = app.board(to);
    let before = b.goals().len();
    // Added with auto-pass off, or it could start as a `/goal` right here.
    let autorun = std::mem::replace(&mut b.autorun, false);
    b.add_goal(&text);
    // Nothing is added when the same text already waits; the last leg is
    // then some other one.
    if b.goals().len() > before
        && let Some(new) = b.goals().last().map(|g| g.id)
    {
        b.set_as_prompt(new, true);
    }
    let actions = b.set_autorun(autorun);
    app.apply(to, actions);
}

fn done_card(
    ui: &mut egui::Ui,
    g: &Goal,
    others: &[(i64, String)],
    action: &mut Option<CardAction>,
) {
    if g.checkpoint {
        ui.horizontal(|ui| {
            ui.label(RichText::new("‖ Stopped for review").small().color(MUTED()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(theme::compact_button("✕"))
                    .on_hover_text("Remove")
                    .clicked()
                {
                    *action = Some(CardAction::Delete(g.id));
                }
            });
        });
        ui.add_space(4.0);
        return;
    }
    ui.horizontal(|ui| {
        let end = ending(g);
        ui.label(RichText::new(end.mark).color(end.color));
        ui.vertical(|ui| {
            // "⋯" first, then the title wraps in the width left: a long
            // title laid out on one line would widen the whole panel, and
            // egui then draws the terminal over it.
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    more_button(ui, |ui| {
                        if ui
                            .button("Run again")
                            .on_hover_text("Queue this goal as a new leg")
                            .clicked()
                        {
                            *action = Some(CardAction::Retry(g.id));
                        }
                        if !others.is_empty() {
                            ui.menu_button("Hand off to", |ui| {
                                for (id, name) in others {
                                    if ui
                                        .button(name)
                                        .on_hover_text("Queue this leg's outcome there as context")
                                        .clicked()
                                    {
                                        *action = Some(CardAction::HandOff(g.id, *id));
                                    }
                                }
                            });
                        }
                        ui.menu_button("Undo this leg", |ui| {
                            ui.label(
                                RichText::new(
                                    "Puts the folder back where this leg started (git reset to that point) \
                                     and queues the leg again. Later legs are undone too. \
                                     What the folder holds now is stashed first.",
                                )
                                .small()
                                .color(TEXT_2()),
                            );
                            if ui
                                .button(RichText::new("Undo the folder to before this leg").color(BRICK()))
                                .clicked()
                            {
                                *action = Some(CardAction::Rewind(g.id));
                            }
                        });
                        ui.separator();
                        if ui
                            .button(RichText::new("Delete card").color(BRICK()))
                            .clicked()
                        {
                            *action = Some(CardAction::Delete(g.id));
                        }
                    });
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        ui.add(egui::Label::new(RichText::new(&g.text).color(TEXT_2())).wrap());
                    });
                });
            });
            summary(ui, g, &end);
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

fn summary(ui: &mut egui::Ui, g: &Goal, end: &Ending) {
    let red = g.outcome.is_some_and(Outcome::is_red);
    let mut meta = Vec::new();
    if red {
        ui.label(RichText::new(end.words).color(BRICK()))
            .on_hover_text(end.hint);
    } else if !end.words.is_empty() {
        meta.push(end.words.to_string());
    }
    if let (Some(a), Some(b)) = (g.started_at, g.finished_at) {
        meta.push(format!("Took {}", elapsed(b - a)));
    }
    if let Some(t) = g.tokens {
        meta.push(format!("{} tokens", short_count(t as u64)));
    }
    if !meta.is_empty() {
        ui.label(RichText::new(meta.join(" · ")).small().color(MUTED()))
            .on_hover_text(end.hint);
    }
    if !g.files.is_empty() {
        egui::CollapsingHeader::new(
            RichText::new(files_changed(g.files.len()))
                .small()
                .color(MUTED()),
        )
        .id_salt(("files", g.id))
        .show(ui, |ui| {
            for f in &g.files {
                let link = ui
                    .link(RichText::new(file_name(f)).small().monospace())
                    .on_hover_text(f);
                if link.clicked() {
                    crate::open_path(f);
                }
            }
        });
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
    // On the other endings the reason only repeats the words above.
    let said = matches!(
        g.outcome,
        None | Some(Outcome::Met | Outcome::Red | Outcome::RedPassed)
    );
    if let Some(r) = g.reason.as_ref().filter(|_| said) {
        let color = if red { TEXT_2() } else { MUTED() };
        ui.label(RichText::new(plain(r)).small().color(color))
            .on_hover_text(end.hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_markdown() {
        assert_eq!(short_count(950), "950");
        assert_eq!(short_count(38_400), "38k");
        assert_eq!(short_count(1_250_000), "1.2M");
        let done = |id, text: &str, summary: Option<&str>, checkpoint| Goal {
            id,
            text: text.into(),
            status: GoalStatus::Done,
            summary: summary.map(str::to_string),
            checkpoint,
            ..Goal::default()
        };
        let goals = [
            done(
                1,
                "fix login",
                Some("\n**Fixed** the `token` check.\nMore."),
                false,
            ),
            done(2, "Stop here for review", None, true),
            done(3, "add tests", None, false),
        ];
        assert_eq!(
            finished_markdown(&goals),
            "- fix login\n  Fixed the token check.\n- add tests\n"
        );
    }

    #[test]
    fn long_text_is_cut_at_a_word() {
        let text = "uno dos tres cuatro cinco";
        assert_eq!(super::cut_at_word(text, 12), "uno dos");
        assert_eq!(super::cut_at_word(text, 99), text);
        assert_eq!(super::cut_at_word("añoañoaño", 4), "añoa");
    }

    #[test]
    fn durations_read_in_words() {
        assert_eq!(elapsed(-3), "0 s");
        assert_eq!(elapsed(59), "59 s");
        assert_eq!(elapsed(60 * 12 + 5), "12 min");
        assert_eq!(elapsed(3600 * 2 + 60 * 5), "2 h 5 min");
    }
}
