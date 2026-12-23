//! The command palette (Ctrl+Shift+P): sessions, actions, leg templates and
//! a search over every leg ever run, behind one text field. Also the "Add
//! legs" dialog, where a pasted list becomes one leg per item.

use crate::App;
use crate::theme::{self, MUTED, TEXT, TEXT_2};
use eframe::egui::{self, RichText};

/// Setting key for saved leg templates, one per line.
pub const TEMPLATES: &str = "templates";
const MAX_FOUND: usize = 8;
const MAX_ROWS: usize = 14;

#[derive(Default)]
pub struct PaletteState {
    pub open: bool,
    query: String,
    selected: usize,
    focus: bool,
    /// The "Add legs" dialog's draft, while it is open.
    pub add_legs: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
enum Command {
    OpenSession(i64),
    NewProject,
    AddLegs,
    AddReviewStop,
    Template(String),
    ToggleTheme,
    ToggleOverview,
    ToggleMilestones,
    ToggleChat,
    Intro,
    SplitWith(i64),
    CloseSplit,
    StartShift,
    EndShift,
}

struct Row {
    label: String,
    hint: String,
    command: Command,
}

/// Saved templates, in the order they were added.
pub fn templates(app: &App) -> Vec<String> {
    app.store
        .setting(TEMPLATES)
        .ok()
        .flatten()
        .map(|t| t.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn save_templates(app: &mut App, list: &[String]) {
    let r = app.store.set_setting(TEMPLATES, &list.join("\n"));
    app.report(r);
}

/// True when every word of `query` appears in `text`, case ignored.
pub fn matches(text: &str, query: &str) -> bool {
    let t = text.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| t.contains(w))
}

pub fn open(app: &mut App) {
    app.palette = PaletteState {
        open: true,
        focus: true,
        add_legs: app.palette.add_legs.take(),
        ..PaletteState::default()
    };
}

fn rows(app: &mut App) -> Vec<Row> {
    let q = app.palette.query.clone();
    let mut out = Vec::new();
    let sessions = app.all_sessions();
    let selected = app.selected;
    let live = selected.is_some_and(|s| app.is_live(s));
    for (id, name) in &sessions {
        let state = app.state(*id).label();
        out.push(Row {
            label: format!("Go to {name}"),
            hint: state.to_string(),
            command: Command::OpenSession(*id),
        });
    }
    if selected.is_some() {
        out.push(Row {
            label: "Add legs…".into(),
            hint: "Paste a list: one leg per item".into(),
            command: Command::AddLegs,
        });
        out.push(Row {
            label: "Add review stop".into(),
            hint: "Auto-pass halts there".into(),
            command: Command::AddReviewStop,
        });
        for t in templates(app) {
            out.push(Row {
                label: format!("Template: {t}"),
                hint: if stack_legs(&t).len() > 1 {
                    "Queue the stack".into()
                } else {
                    "Queue as a leg".into()
                },
                command: Command::Template(t),
            });
        }
    }
    if app.shift_since().is_some() {
        out.push(Row {
            label: "End night shift and show its report".into(),
            hint: "What finished, failed or waits on you".into(),
            command: Command::EndShift,
        });
    } else {
        out.push(Row {
            label: "Start night shift".into(),
            hint: "Open sessions run their queues; a report when you are back".into(),
            command: Command::StartShift,
        });
    }
    out.push(Row {
        label: "New project…".into(),
        hint: String::new(),
        command: Command::NewProject,
    });
    out.push(Row {
        label: "All sessions overview".into(),
        hint: "Ctrl+Shift+O".into(),
        command: Command::ToggleOverview,
    });
    out.push(Row {
        label: "Milestones".into(),
        hint: "Ctrl+Shift+M".into(),
        command: Command::ToggleMilestones,
    });
    out.push(Row {
        label: "Chat about your sessions".into(),
        hint: "Ctrl+Shift+J".into(),
        command: Command::ToggleChat,
    });
    out.push(Row {
        label: "Introduction and hook setup".into(),
        hint: "What Relay does; add or remove the hook".into(),
        command: Command::Intro,
    });
    out.push(Row {
        label: if theme::is_light() {
            "Dark theme".into()
        } else {
            "Light theme".into()
        },
        hint: String::new(),
        command: Command::ToggleTheme,
    });
    if live {
        if app.split.is_some() {
            out.push(Row {
                label: "Close split view".into(),
                hint: String::new(),
                command: Command::CloseSplit,
            });
        }
        for (id, name) in sessions.iter().filter(|(id, _)| Some(*id) != selected) {
            out.push(Row {
                label: format!("Split with {name}"),
                hint: "Two terminals side by side".into(),
                command: Command::SplitWith(*id),
            });
        }
    }
    out.retain(|r| matches(&r.label, &q));
    // Past legs matching the text, newest first: "when did I ask for X?".
    if q.trim().len() >= 2 {
        for f in app.store.search_goals(&q, MAX_FOUND).unwrap_or_default() {
            out.push(Row {
                label: f.goal.text.clone(),
                hint: format!("{} / {}", f.project, f.session),
                command: Command::OpenSession(f.session_id),
            });
        }
    }
    out.truncate(MAX_ROWS);
    out
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    add_legs_dialog(app, ctx);
    if !app.palette.open {
        return;
    }
    let rows = rows(app);
    let (up, down, enter, esc) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    let st = &mut app.palette;
    if up {
        st.selected = st.selected.saturating_sub(1);
    }
    if down {
        st.selected = (st.selected + 1).min(rows.len().saturating_sub(1));
    }
    st.selected = st.selected.min(rows.len().saturating_sub(1));
    let mut chosen = enter
        .then(|| rows.get(st.selected).map(|r| r.command.clone()))
        .flatten();
    let modal = egui::Modal::new(egui::Id::unique("command-palette"))
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(520.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut st.query)
                    .hint_text("Go to a session, run an action, or search past legs")
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut st.focus) {
                field.request_focus();
            }
            if field.changed() {
                st.selected = 0;
            }
            ui.add_space(6.0);
            if rows.is_empty() {
                ui.label(RichText::new("Nothing matches.").color(MUTED()));
            }
            for (i, r) in rows.iter().enumerate() {
                let on = i == st.selected;
                let resp = ui
                    .horizontal(|ui| {
                        let b = egui::Button::selectable(on, RichText::new(&r.label).color(TEXT()));
                        let resp = ui.add(b);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(&r.hint).small().color(TEXT_2()));
                        });
                        resp
                    })
                    .inner;
                if resp.clicked() {
                    chosen = Some(r.command.clone());
                }
                if on && (up || down) {
                    resp.scroll_to_me(None);
                }
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("↑ ↓ to move · Enter to run · Esc to close")
                    .small()
                    .color(MUTED()),
            );
        });
    if esc || modal.should_close() {
        app.palette.open = false;
    }
    if let Some(c) = chosen {
        app.palette.open = false;
        run(app, ctx, c);
    }
}

fn run(app: &mut App, ctx: &egui::Context, c: Command) {
    match c {
        Command::OpenSession(id) => {
            app.overview = false;
            app.milestones_view.open = false;
            app.open_session(ctx, id);
        }
        Command::NewProject => crate::sidebar::open_new_project(app),
        Command::AddLegs => app.palette.add_legs = Some(String::new()),
        Command::AddReviewStop => {
            if let Some(sid) = app.selected {
                app.board(sid).add_checkpoint();
                app.persist(sid);
            }
        }
        Command::Template(t) => {
            if let Some(sid) = app.selected {
                queue_template(app, sid, &t);
            }
        }
        Command::ToggleTheme => {
            let light = !theme::is_light();
            theme::set_light(ctx, light);
            let r = app
                .store
                .set_setting(crate::THEME, if light { "light" } else { "dark" });
            app.report(r);
        }
        Command::ToggleOverview => {
            app.overview = !app.overview;
            app.milestones_view.open = false;
            app.chat.open = false;
        }
        Command::ToggleChat => crate::chat::toggle(app),
        Command::Intro => crate::intro::open(app),
        Command::ToggleMilestones => {
            app.milestones_view.open = !app.milestones_view.open;
            app.overview = false;
            app.chat.open = false;
        }
        Command::SplitWith(id) => {
            if !app.is_live(id) {
                let back = app.selected;
                app.open_session(ctx, id);
                app.selected = back;
                // The session on the left is the one to come back to.
                if let Some(back) = back {
                    let r = app
                        .store
                        .set_setting(crate::LAST_SESSION, &back.to_string());
                    app.report(r);
                }
            }
            app.split = Some(id);
        }
        Command::CloseSplit => app.split = None,
        Command::StartShift => {
            if app.start_shift() == 0 {
                app.error = Some(
                    "No open session has queued legs: open the sessions to run tonight first"
                        .into(),
                );
            }
        }
        Command::EndShift => app.end_shift(),
    }
}

/// How a paste splits, before it is queued: one numbered line per leg, the
/// first few in full width and a count of the rest.
fn leg_preview(ui: &mut egui::Ui, legs: &[String]) {
    const SHOWN: usize = 6;
    if legs.len() < 2 {
        return;
    }
    ui.add_space(4.0);
    for (i, leg) in legs.iter().take(SHOWN).enumerate() {
        ui.add(
            egui::Label::new(RichText::new(format!("{}. {leg}", i + 1)).color(TEXT_2())).truncate(),
        );
    }
    if legs.len() > SHOWN {
        let more = legs.len() - SHOWN;
        ui.label(
            RichText::new(format!("and {more} more"))
                .small()
                .color(MUTED()),
        );
    }
}

/// Joins the legs of a stack template; a template is one line in the store.
const STACK_SEP: &str = " → ";

/// The legs a template queues: one, or several for a stack.
fn stack_legs(t: &str) -> Vec<String> {
    t.split(STACK_SEP)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

fn queue_template(app: &mut App, sid: i64, t: &str) {
    for leg in stack_legs(t) {
        let actions = app.board(sid).add_goal(&leg);
        app.apply(sid, actions);
    }
}

/// "Add legs": a text area where each list item becomes a leg, plus the saved
/// templates, which can be queued or removed.
fn add_legs_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(sid) = app.selected else {
        app.palette.add_legs = None;
        return;
    };
    let Some(mut draft) = app.palette.add_legs.take() else {
        return;
    };
    let mut list = templates(app);
    let legs = relay_core::engine::split_goals(&draft);
    let (mut add, mut save, mut close, mut queue, mut remove) = (false, false, false, None, None);
    let mut save_stack = false;
    let modal = egui::Modal::new(egui::Id::unique("add-legs"))
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(
                RichText::new("Add legs")
                    .font(theme::title(16.0))
                    .color(TEXT()),
            );
            ui.add_space(6.0);
            let hint = ui.label(
                RichText::new("One leg, or a list (- item, 1. item): one leg per item.")
                    .small()
                    .color(TEXT_2()),
            );
            let edit = ui
                .add(
                    egui::TextEdit::multiline(&mut draft)
                        .desired_rows(6)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(hint.id);
            if !edit.has_focus() && draft.is_empty() {
                edit.request_focus();
            }
            ui.add_space(4.0);
            let n = legs.len();
            let what = match n {
                0 => "Nothing to add yet.".to_string(),
                1 => "Adds 1 leg.".to_string(),
                n => format!("Adds {n} legs."),
            };
            ui.label(RichText::new(what).small().color(MUTED()));
            leg_preview(ui, &legs);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                add = ui
                    .add_enabled(n > 0, theme::primary_button("Add to queue"))
                    .clicked();
                save = ui
                    .add_enabled(n > 0, egui::Button::new("Save as templates"))
                    .on_hover_text("Keep these legs to queue again from here or the palette")
                    .clicked();
                save_stack = ui
                    .add_enabled(n > 1, egui::Button::new("Save as one stack"))
                    .on_hover_text("One template that queues all these legs in order")
                    .clicked();
                close = ui.button("Close").clicked();
            });
            if !list.is_empty() {
                ui.add_space(10.0);
                ui.separator();
                ui.label(RichText::new("Templates").color(TEXT_2()));
                for (i, t) in list.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("✕")
                            .on_hover_text("Remove template")
                            .clicked()
                        {
                            remove = Some(i);
                        }
                        let hint = if stack_legs(t).len() > 1 {
                            "Queue these legs in order"
                        } else {
                            "Queue as a leg"
                        };
                        if ui.button(t).on_hover_text(hint).clicked() {
                            queue = Some(t.clone());
                        }
                    });
                }
            }
        });
    if add {
        for leg in &legs {
            let actions = app.board(sid).add_goal(leg);
            app.apply(sid, actions);
        }
        return;
    }
    if save {
        for leg in &legs {
            if !list.contains(leg) {
                list.push(leg.clone());
            }
        }
        save_templates(app, &list);
    }
    if save_stack {
        let t = legs.join(STACK_SEP);
        if !list.contains(&t) {
            list.push(t);
        }
        save_templates(app, &list);
    }
    if let Some(i) = remove {
        list.remove(i);
        save_templates(app, &list);
    }
    if let Some(t) = queue {
        queue_template(app, sid, &t);
    }
    if !(close || modal.should_close()) {
        app.palette.add_legs = Some(draft);
    }
}

#[cfg(test)]
mod tests {
    use super::{matches, stack_legs};

    #[test]
    fn a_stack_template_queues_its_legs_in_order() {
        assert_eq!(
            stack_legs("run tests → fix → commit"),
            ["run tests", "fix", "commit"]
        );
        assert_eq!(stack_legs("one leg"), ["one leg"]);
    }

    #[test]
    fn every_word_must_appear() {
        assert!(matches("Go to relay / claude 1", "rel cla"));
        assert!(matches("Template: run the tests", ""));
        assert!(!matches("Go to relay", "relay shell"));
    }
}
