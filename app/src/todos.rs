//! The user's to-do list, on the right while the chat is open: what to
//! remember across sessions. The user and the chat both write in it; it queues
//! nothing and reminds of nothing on its own.

use crate::App;
use crate::rich;
use crate::theme::{self, MUTED, TEXT};
use eframe::egui::{self, RichText};
use jiff::civil::Date;
use relay_core::engine::now_secs;
use relay_store::Todo;
use serde_json::{Value, json};

const MAX_TEXT: usize = 500;
/// Finished items the history shows, and the chat reads.
const HISTORY: i64 = 200;
const HISTORY_FOR_CHAT: i64 = 40;

#[derive(Default)]
pub struct TodoState {
    adding: String,
    /// The finished ones are shown instead of the list.
    history: bool,
    editing: Option<Edit>,
}

struct Edit {
    id: i64,
    text: String,
    /// Take the keyboard on the next frame.
    focus: bool,
}

impl TodoState {
    fn edit(&mut self, t: &Todo) {
        self.editing = Some(Edit {
            id: t.id,
            text: t.text.clone(),
            focus: true,
        });
    }
}

/// One line without control characters, or why it is not an item.
fn clean(text: &str) -> Result<String, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line: String = words
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if line.is_empty() {
        return Err("an item needs a text".into());
    }
    Ok(line.chars().take(MAX_TEXT).collect())
}

/// "" is no date.
fn parse_due(due: &str) -> Result<Option<String>, String> {
    if due.trim().is_empty() {
        return Ok(None);
    }
    let day: Date = due
        .trim()
        .parse()
        .map_err(|_| format!("{due:?} is not a day as YYYY-MM-DD"))?;
    Ok(Some(day.to_string()))
}

fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

fn day_of(secs: i64) -> Option<Date> {
    let at = jiff::Timestamp::from_second(secs).ok()?;
    Some(at.to_zoned_datetime(jiff::tz::TimeZone::system()).date())
}

/// "Today", "Yesterday", "Tomorrow", or "Mon 2 Feb".
fn day_name(day: Date, today: Date) -> String {
    if day == today {
        "Today".into()
    } else if today.yesterday().is_ok_and(|d| d == day) {
        "Yesterday".into()
    } else if today.tomorrow().is_ok_and(|d| d == day) {
        "Tomorrow".into()
    } else {
        day.strftime("%a %-d %b").to_string()
    }
}

// ---- For `relay ctl` and the chat's tools ----

fn as_json(t: &Todo) -> Value {
    json!({
        "id": t.id, "text": t.text, "session": t.session_id, "due": t.due,
        "added": day_of(t.created_at).map(|d| d.to_string()),
        "done": t.done_at.and_then(day_of).map(|d| d.to_string()),
    })
}

pub fn list(app: &App) -> Result<Value, String> {
    let open = app.store.open_todos().map_err(|e| e.to_string())?;
    let done = app.store.done_todos(HISTORY_FOR_CHAT);
    let done = done.map_err(|e| e.to_string())?;
    let all = |l: &[Todo]| l.iter().map(as_json).collect::<Vec<Value>>();
    Ok(json!({"open": all(&open), "done": all(&done)}))
}

pub fn add(app: &App, c: &Value) -> Result<Value, String> {
    let session_id = c["session"].as_i64();
    if let Some(id) = session_id
        && !matches!(app.store.session(id), Ok(Some(_)))
    {
        return Err(format!("no session {id}"));
    }
    let mut t = Todo {
        id: 0,
        text: clean(c["text"].as_str().unwrap_or_default())?,
        session_id,
        due: parse_due(c["due"].as_str().unwrap_or_default())?,
        created_at: now_secs(),
        done_at: None,
    };
    let open = app.store.open_todos().map_err(|e| e.to_string())?;
    if let Some(same) = open.iter().find(|o| o.text == t.text) {
        return Err(format!("already on the list, as {}", same.id));
    }
    t.id = app.store.add_todo(&t).map_err(|e| e.to_string())?;
    Ok(as_json(&t))
}

pub fn set(app: &App, c: &Value) -> Result<Value, String> {
    let id = c["id"].as_i64().ok_or("missing \"id\"")?;
    let found = app.store.todo(id).map_err(|e| e.to_string())?;
    let mut t = found.ok_or_else(|| format!("no item {id}"))?;
    if let Some(text) = c["text"].as_str() {
        t.text = clean(text)?;
    }
    if let Some(due) = c["due"].as_str() {
        t.due = parse_due(due)?;
    }
    if let Some(done) = c["done"].as_bool() {
        // Done twice keeps the day it was first done.
        t.done_at = done.then(|| t.done_at.unwrap_or_else(now_secs));
    }
    app.store.save_todo(&t).map_err(|e| e.to_string())?;
    Ok(as_json(&t))
}

// ---- The panel ----

enum Act {
    Save(Todo),
    Delete(i64),
    Open(i64),
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let open = app.store.open_todos().unwrap_or_default();
    ui.add_space(8.0);
    header(app, ui, open.len());
    ui.add_space(6.0);
    let mut act = None;
    if app.todos.history {
        history(app, ui, &mut act);
    } else {
        add_field(app, ui);
        ui.add_space(8.0);
        if open.is_empty() {
            theme::empty_state(ui, "Nothing to do. Write it here, or ask the chat.");
        }
        items(app, ui, &open, &mut act);
    }
    match act {
        Some(Act::Save(t)) => {
            let r = app.store.save_todo(&t);
            app.report(r);
        }
        Some(Act::Delete(id)) => {
            let r = app.store.delete_todo(id);
            app.report(r);
        }
        Some(Act::Open(sid)) => app.open_session(ui.ctx(), sid),
        None => {}
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, open: usize) {
    let history = app.todos.history;
    let title = match (history, open) {
        (true, _) => "Done".to_string(),
        (false, 0) => "To do".to_string(),
        (false, n) => format!("To do · {n}"),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::title(14.0)).color(TEXT()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if history {
                "Back to the list"
            } else {
                "History"
            };
            let hint = "What you finished, by day";
            if ui.button(label).on_hover_text(hint).clicked() {
                app.todos.history = !history;
                app.todos.editing = None;
            }
        });
    });
}

fn add_field(app: &mut App, ui: &mut egui::Ui) {
    let field = theme::with_marks(ui, |ui| {
        theme::field(
            ui,
            egui::TextEdit::singleline(&mut app.todos.adding)
                .hint_text("Add something to do")
                .desired_width(f32::INFINITY),
        )
    });
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if enter && !app.todos.adding.trim().is_empty() {
        match add(app, &json!({"text": app.todos.adding})) {
            Ok(_) => app.todos.adding.clear(),
            Err(e) => app.error = Some(e),
        }
        field.request_focus();
    }
}

fn items(app: &mut App, ui: &mut egui::Ui, list: &[Todo], act: &mut Option<Act>) {
    egui::ScrollArea::vertical()
        .id_salt("todos")
        .auto_shrink(false)
        .show(ui, |ui| {
            for t in list {
                ui.push_id(t.id, |ui| item(app, ui, t, act));
                ui.add_space(8.0);
            }
        });
}

fn history(app: &mut App, ui: &mut egui::Ui, act: &mut Option<Act>) {
    let done = app.store.done_todos(HISTORY).unwrap_or_default();
    if done.is_empty() {
        theme::empty_state(ui, "What you finish shows here.");
        return;
    }
    let today = today();
    egui::ScrollArea::vertical()
        .id_salt("todos-done")
        .auto_shrink(false)
        .show(ui, |ui| {
            let mut shown = None;
            for t in &done {
                let day = t.done_at.and_then(day_of);
                if day != shown {
                    shown = day;
                    let name = day.map(|d| day_name(d, today)).unwrap_or_default();
                    ui.add_space(4.0);
                    ui.label(RichText::new(name).small().color(MUTED()));
                }
                ui.push_id(t.id, |ui| item(app, ui, t, act));
                ui.add_space(4.0);
            }
        });
}

fn item(app: &mut App, ui: &mut egui::Ui, t: &Todo, act: &mut Option<Act>) {
    ui.horizontal_top(|ui| {
        let mut done = t.done_at.is_some();
        let hint = if done {
            "Put it back on the list"
        } else {
            "Done"
        };
        let mark = theme::with_marks(ui, |ui| ui.checkbox(&mut done, ""));
        if mark.on_hover_text(hint).changed() {
            *act = Some(Act::Save(Todo {
                done_at: done.then(now_secs),
                ..t.clone()
            }));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            crate::sidebar::more_button(ui, |ui| menu(app, ui, t, act));
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                if app.todos.editing.as_ref().is_some_and(|e| e.id == t.id) {
                    edit_field(ui, &mut app.todos, t, act);
                } else {
                    ui.spacing_mut().interact_size.y = 0.0;
                    text(app, ui, t);
                    about(app, ui, t, act);
                }
            });
        });
    });
}

/// The day it is for and the session it is about.
fn about(app: &App, ui: &mut egui::Ui, t: &Todo, act: &mut Option<Act>) {
    let place = t.session_id.and_then(|id| Some((id, app.breadcrumb(id)?)));
    let due = t.due.as_ref().and_then(|d| d.parse::<Date>().ok());
    ui.horizontal_wrapped(|ui| {
        if let Some(due) = due {
            let today = today();
            let late = due < today && t.done_at.is_none();
            let name = day_name(due, today);
            let text = if late {
                format!("Late · {name}")
            } else {
                name
            };
            let near = due <= today && t.done_at.is_none();
            let color = if near { TEXT() } else { MUTED() };
            ui.label(RichText::new(text).small().color(color));
        }
        if let Some((id, (project, _, session))) = place {
            let name = RichText::new(format!("{project} / {session}"))
                .small()
                .color(MUTED());
            let link = ui.add(
                egui::Label::new(name)
                    .truncate()
                    .sense(egui::Sense::click()),
            );
            let link = link.on_hover_cursor(egui::CursorIcon::PointingHand);
            if link.on_hover_text("Open this session").clicked() {
                *act = Some(Act::Open(id));
            }
        }
    });
}

/// The text; a click on it, but not on its links, starts changing it.
fn text(app: &mut App, ui: &mut egui::Ui, t: &Todo) {
    let builder = egui::UiBuilder::new().sense(egui::Sense::click());
    let resp = ui
        .scope_builder(builder, |ui| {
            // Selecting would take the click.
            ui.style_mut().interaction.selectable_labels = false;
            ui.set_min_width(ui.available_width());
            rich::line(ui, &t.text, false);
        })
        .response
        .on_hover_cursor(egui::CursorIcon::Text)
        .on_hover_text("Click to edit or delete");
    if resp.clicked() {
        app.todos.edit(t);
    }
}

/// The text being changed. Enter or Save keeps it, Esc leaves it as it was.
fn edit_field(ui: &mut egui::Ui, st: &mut TodoState, t: &Todo, act: &mut Option<Act>) {
    let Some(edit) = &mut st.editing else { return };
    let hint = RichText::new("Editing · Enter saves, Esc cancels");
    let hint = ui.label(hint.small().color(MUTED()));
    let field = theme::field(
        ui,
        egui::TextEdit::multiline(&mut edit.text)
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .return_key(None),
    );
    let field = field.labelled_by(hint.id);
    if std::mem::take(&mut edit.focus) {
        field.request_focus();
    }
    let key = |k| ui.input(|i| i.key_pressed(k));
    let enter = field.has_focus() && key(egui::Key::Enter);
    let mut close = key(egui::Key::Escape);
    let new = clean(&edit.text);
    ui.horizontal(|ui| {
        let save = ui.add_enabled(new.is_ok(), theme::primary_button("Save"));
        if let Ok(text) = new
            && (save.clicked() || enter)
        {
            *act = Some(Act::Save(Todo { text, ..t.clone() }));
            close = true;
        }
        if ui.button("Cancel").clicked() {
            close = true;
        }
        let delete = RichText::new("Delete").color(theme::BRICK());
        if ui.button(delete).clicked() {
            *act = Some(Act::Delete(t.id));
            close = true;
        }
    });
    if close {
        st.editing = None;
    }
}

fn menu(app: &mut App, ui: &mut egui::Ui, t: &Todo, act: &mut Option<Act>) {
    if t.done_at.is_none() {
        if ui.button("Edit").clicked() {
            app.todos.edit(t);
        }
        ui.separator();
        let today = today();
        let week = today.checked_add(jiff::Span::new().days(7));
        let days = [
            ("For today", Some(today)),
            ("For tomorrow", today.tomorrow().ok()),
            ("In a week", week.ok()),
            ("No date", None),
        ];
        for (label, day) in days {
            if ui.button(label).clicked() {
                let due = day.map(|d| d.to_string());
                *act = Some(Act::Save(Todo { due, ..t.clone() }));
            }
        }
        ui.separator();
    }
    if ui
        .button(RichText::new("Delete").color(theme::BRICK()))
        .clicked()
    {
        *act = Some(Act::Delete(t.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chat_adds_changes_and_finishes_items() {
        let app = App::new(relay_store::Store::in_memory().unwrap());
        let t = add(
            &app,
            &json!({"text": " approve\nthe  pipeline ", "due": "2026-01-31"}),
        );
        let id = t.unwrap()["id"].clone();
        let v = list(&app).unwrap();
        assert_eq!(v["open"][0]["text"], "approve the pipeline");
        assert_eq!(v["open"][0]["due"], "2026-01-31");
        for wrong in [
            json!({"text": "approve the pipeline"}),
            json!({"text": " "}),
            json!({"text": "x", "due": "tomorrow"}),
            json!({"text": "x", "session": 9}),
        ] {
            assert!(add(&app, &wrong).is_err(), "{wrong}");
        }
        set(&app, &json!({"id": id, "due": "", "done": true})).unwrap();
        let v = list(&app).unwrap();
        assert_eq!(v["open"], json!([]));
        assert!(v["done"][0]["done"].is_string() && v["done"][0]["due"].is_null());
        set(&app, &json!({"id": id, "done": false})).unwrap();
        assert_eq!(list(&app).unwrap()["done"], json!([]));
        assert!(set(&app, &json!({"id": 99, "done": true})).is_err());
    }

    #[test]
    fn days_near_today_go_by_name() {
        let day = |s: &str| s.parse::<Date>().unwrap();
        let today = day("2026-01-31");
        for (d, name) in [
            ("2026-01-31", "Today"),
            ("2026-01-30", "Yesterday"),
            ("2026-02-01", "Tomorrow"),
            ("2026-02-02", "Mon 2 Feb"),
        ] {
            assert_eq!(day_name(day(d), today), name);
        }
    }
}
