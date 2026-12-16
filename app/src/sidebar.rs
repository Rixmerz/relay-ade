//! Left panel: projects (ordered) > paths > sessions.

use crate::App;
use crate::theme::{self, AMBER, BRICK, LINE_FIELD, MUTED, RAISED, SAGE, TEXT, TEXT_2};
use eframe::egui::{self, RichText, Sense, Stroke, vec2};
use relay_core::engine::GoalStatus;
use std::time::{Duration, Instant};

/// A delete stays armed this long, waiting for its confirming click.
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);
const ROW_H: f32 = 28.0;
const MAX_TICKS: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Project(i64),
    Route(i64),
    Session(i64),
    Goal(i64),
}

#[derive(Default)]
pub struct SidebarState {
    new_project: Option<String>,
    pub armed: Option<(Target, Instant)>,
}

/// Arms a delete (first step); the row then shows [`confirm_delete`].
pub fn arm(armed: &mut Option<(Target, Instant)>, target: Target) {
    *armed = Some((target, Instant::now()));
}

/// Shows "Confirm delete" while `target` is armed. True on the confirming click.
pub fn confirm_delete(
    ui: &mut egui::Ui,
    armed: &mut Option<(Target, Instant)>,
    target: Target,
) -> bool {
    if armed.is_some_and(|(_, at)| at.elapsed() > CONFIRM_WINDOW) {
        *armed = None;
    }
    if !armed.is_some_and(|(t, _)| t == target) {
        return false;
    }
    let b = egui::Button::new(RichText::new("Confirm delete").color(theme::CANVAS))
        .fill(BRICK)
        .small();
    if ui.add(b).clicked() {
        *armed = None;
        return true;
    }
    false
}

pub fn is_armed(armed: &Option<(Target, Instant)>, target: Target) -> bool {
    armed.is_some_and(|(t, at)| t == target && at.elapsed() <= CONFIRM_WINDOW)
}

pub fn more_button(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    // Frameless until hovered, so rows show names rather than button boxes.
    let button = egui::Button::new(RichText::new("⋯").color(MUTED)).frame_when_inactive(false);
    let (resp, _) = egui::containers::menu::MenuButton::from_button(button).ui(ui, add);
    resp.on_hover_text("Actions");
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Projects")
                .font(theme::title(14.0))
                .color(TEXT),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let plus =
                egui::Button::new(RichText::new("+").color(TEXT_2)).frame_when_inactive(false);
            if ui.add(plus).on_hover_text("New project").clicked() {
                app.ui_state.new_project = Some(String::new());
            }
        });
    });
    new_project_field(app, ui);
    ui.add_space(4.0);
    let projects = app.store.projects().unwrap_or_default();
    if projects.is_empty() && app.ui_state.new_project.is_none() {
        theme::empty_state(ui, "Add a project with +");
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            for i in 0..projects.len() {
                ui.add_space(8.0);
                project_row(app, ui, &projects, i);
                routes(app, ui, projects[i].id);
            }
        });
}

fn new_project_field(app: &mut App, ui: &mut egui::Ui) {
    let Some(name) = app.ui_state.new_project.as_mut() else {
        return;
    };
    let r = ui.add(
        egui::TextEdit::singleline(name)
            .hint_text("Project name, Enter to add")
            .desired_width(f32::INFINITY),
    );
    r.request_focus();
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.ui_state.new_project = None;
    } else if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        let name = app.ui_state.new_project.take().unwrap_or_default();
        if !name.trim().is_empty() {
            let res = app.store.add_project(name.trim());
            app.report(res);
        }
    }
}

fn project_row(app: &mut App, ui: &mut egui::Ui, projects: &[relay_store::Project], i: usize) {
    let p = &projects[i];
    let target = Target::Project(p.id);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(&p.name)
                .font(theme::title(13.0))
                .color(TEXT_2),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if confirm_delete(ui, &mut app.ui_state.armed, target) {
                for sid in session_ids_of_project(app, p.id) {
                    app.close_session(sid);
                }
                let r = app.store.delete_project(p.id);
                app.report(r);
                return;
            }
            if is_armed(&app.ui_state.armed, target) {
                return;
            }
            more_button(ui, |ui| {
                if ui.button("Add folder…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    let r = app.store.add_route(p.id, &dir.to_string_lossy());
                    app.report(r);
                }
                let mut ids: Vec<i64> = projects.iter().map(|x| x.id).collect();
                let up = ui
                    .add_enabled(i > 0, egui::Button::new("Move up"))
                    .clicked();
                let down = ui
                    .add_enabled(i + 1 < ids.len(), egui::Button::new("Move down"))
                    .clicked();
                if up || down {
                    let j = if up { i - 1 } else { i + 1 };
                    ids.swap(i, j);
                    let r = app.store.reorder_projects(&ids);
                    app.report(r);
                }
                ui.separator();
                if ui
                    .button(RichText::new("Delete project").color(BRICK))
                    .clicked()
                {
                    arm(&mut app.ui_state.armed, target);
                }
            });
        });
    });
}

fn session_ids_of_project(app: &App, project_id: i64) -> Vec<i64> {
    let routes = app.store.routes(project_id).unwrap_or_default();
    routes
        .iter()
        .flat_map(|r| app.store.sessions(r.id).unwrap_or_default())
        .map(|s| s.id)
        .collect()
}

fn routes(app: &mut App, ui: &mut egui::Ui, project_id: i64) {
    let routes = app.store.routes(project_id).unwrap_or_default();
    if routes.is_empty() {
        ui.label(
            RichText::new("No folders yet. Use ⋯ to add one.")
                .small()
                .color(MUTED),
        );
    }
    for r in routes {
        route_row(app, ui, &r);
        for s in app.store.sessions(r.id).unwrap_or_default() {
            session_row(app, ui, &s);
        }
    }
}

fn route_row(app: &mut App, ui: &mut egui::Ui, r: &relay_store::Route) {
    let target = Target::Route(r.id);
    let name = std::path::Path::new(&r.path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or(r.path.clone());
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new(name).monospace().color(TEXT_2))
            .on_hover_text(&r.path);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if confirm_delete(ui, &mut app.ui_state.armed, target) {
                for s in app.store.sessions(r.id).unwrap_or_default() {
                    app.close_session(s.id);
                }
                let res = app.store.delete_route(r.id);
                app.report(res);
                return;
            }
            if is_armed(&app.ui_state.armed, target) {
                return;
            }
            more_button(ui, |ui| {
                if ui.button("New Claude session").clicked() {
                    let n = app.store.sessions(r.id).map(|v| v.len()).unwrap_or(0) + 1;
                    let uuid = uuid::Uuid::new_v4().to_string();
                    let res = app
                        .store
                        .add_session(r.id, &format!("claude {n}"), Some(&uuid));
                    app.report(res);
                }
                if ui.button("New shell").clicked() {
                    let res = app.store.add_session(r.id, "shell", None);
                    app.report(res);
                }
                ui.separator();
                if ui
                    .button(RichText::new("Remove folder").color(BRICK))
                    .clicked()
                {
                    arm(&mut app.ui_state.armed, target);
                }
            });
        });
    });
}

fn session_row(app: &mut App, ui: &mut egui::Ui, s: &relay_store::Session) {
    let target = Target::Session(s.id);
    let live = app.is_live(s.id);
    let open = app
        .board(s.id)
        .goals()
        .iter()
        .filter(|g| g.status != GoalStatus::Done)
        .count();
    let selected = app.selected == Some(s.id);
    let armed = is_armed(&app.ui_state.armed, target);

    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let painter = ui.painter_at(rect);
    if selected || resp.hovered() {
        painter.rect_filled(rect, theme::R_CONTROL, RAISED);
    }
    if selected {
        let spine = egui::Rect::from_min_size(rect.min, vec2(theme::SPINE, rect.height()));
        painter.rect_filled(spine, 1.0, AMBER);
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            theme::R_CONTROL,
            Stroke::new(2.0, AMBER),
            egui::StrokeKind::Inside,
        );
    }
    let cy = rect.center().y;
    let dot = egui::pos2(rect.left() + 18.0, cy);
    if live {
        painter.circle_filled(dot, 3.5, SAGE);
    } else {
        painter.circle_stroke(dot, 3.5, Stroke::new(1.0, LINE_FIELD));
    }
    painter.text(
        egui::pos2(rect.left() + 30.0, cy),
        egui::Align2::LEFT_CENTER,
        &s.name,
        egui::FontId::proportional(14.0),
        if selected { TEXT } else { TEXT_2 },
    );
    if !armed {
        paint_ticks(&painter, egui::pos2(rect.right() - 10.0, cy), open);
    }
    let hover = match (live, open) {
        (true, 0) => "Live".to_string(),
        (true, n) => format!("Live · {n} open goals"),
        (false, 0) => "Stopped · click to launch".to_string(),
        (false, n) => format!("Stopped · {n} open goals · click to launch"),
    };
    let resp = resp.on_hover_text(hover);
    if resp.clicked() {
        app.open_session(ui.ctx(), s.id);
    }
    resp.context_menu(|ui| {
        if ui
            .add_enabled(live, egui::Button::new("Stop terminal"))
            .clicked()
        {
            app.close_session(s.id);
        }
        ui.separator();
        if ui
            .button(RichText::new("Delete session").color(BRICK))
            .clicked()
        {
            arm(&mut app.ui_state.armed, target);
        }
    });
    if armed {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(6.0, 3.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        if confirm_delete(&mut child, &mut app.ui_state.armed, target) {
            app.close_session(s.id);
            if app.selected == Some(s.id) {
                app.selected = None;
            }
            let res = app.store.delete_session(s.id);
            app.report(res);
        }
    }
}

/// The stack motif: open goals as a pile of short bars, right-aligned at `right`.
fn paint_ticks(painter: &egui::Painter, right: egui::Pos2, n: usize) {
    if n == 0 {
        return;
    }
    let shown = n.min(MAX_TICKS);
    let w = 12.0;
    let gap = 3.0;
    let top = right.y - (shown as f32 * gap) / 2.0;
    for i in 0..shown {
        let y = top + i as f32 * gap;
        let x0 = right.x - w - i as f32;
        painter.line_segment(
            [egui::pos2(x0, y), egui::pos2(x0 + w, y)],
            Stroke::new(1.5, MUTED),
        );
    }
    if n > MAX_TICKS {
        painter.text(
            egui::pos2(right.x - w - 10.0, right.y),
            egui::Align2::RIGHT_CENTER,
            n.to_string(),
            egui::FontId::proportional(12.0),
            MUTED,
        );
    }
}
