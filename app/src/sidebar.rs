//! Left panel: projects (ordered) > paths > sessions.

use crate::App;
use crate::theme::{self, BATON, BRICK, DONE, LINE_FIELD, MUTED, RAISED, TEXT, TEXT_2};
use eframe::egui::{self, RichText, Sense, Stroke, vec2};
use relay_core::engine::GoalStatus;
use std::time::{Duration, Instant};

/// A delete stays armed this long, waiting for its confirming click.
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);
const ROW_H: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Project(i64),
    Route(i64),
    Session(i64),
}

#[derive(Default)]
pub struct SidebarState {
    pub(crate) new_project: Option<NewProject>,
    /// The "Session settings" dialog: the session and its draft options.
    pub(crate) settings: Option<(i64, ClaudeOptions)>,
    /// The "New session in a worktree" dialog.
    pub(crate) worktree: Option<Worktree>,
    /// "Resume a conversation?": the session and the folder's past conversations.
    pub(crate) resume: Option<(i64, Vec<crate::resume::Past>)>,
    pub armed: Option<(Target, Instant)>,
}

/// The "New project" dialog: a name and the folder its sessions run in.
#[derive(Default)]
pub(crate) struct NewProject {
    name: String,
    folder: String,
    /// The name was typed by hand, so picking a folder no longer replaces it.
    named: bool,
    focus: bool,
}

/// How a Claude session is launched, kept per session. Changes apply the
/// next time the session starts.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct ClaudeOptions {
    /// `--model`, such as `opus` or `sonnet`; empty keeps Claude's default.
    pub model: String,
    /// `--permission-mode`; empty keeps Claude's default.
    pub mode: String,
    /// Any other flags, split on whitespace.
    pub extra: String,
}

/// Permission modes offered in the dialog, with what each one means.
const MODES: [(&str, &str); 4] = [
    ("", "Default: ask before risky tools"),
    ("acceptEdits", "Accept file edits without asking"),
    ("plan", "Plan only, change nothing"),
    ("auto", "Let Claude decide what needs asking"),
];

fn options_key(session_id: i64) -> String {
    format!("claude_options:{session_id}")
}

impl ClaudeOptions {
    pub fn load(store: &relay_store::Store, session_id: i64) -> Self {
        let v: serde_json::Value = store
            .setting(&options_key(session_id))
            .ok()
            .flatten()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let get = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            model: get("model"),
            mode: get("mode"),
            extra: get("extra"),
        }
    }

    fn save(&self, store: &relay_store::Store, session_id: i64) -> relay_store::Result<()> {
        let v = serde_json::json!({"model": self.model, "mode": self.mode, "extra": self.extra});
        store.set_setting(&options_key(session_id), &v.to_string())
    }

    /// The flags these options add to `claude`.
    pub fn args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if !self.model.trim().is_empty() {
            a.extend(["--model".to_string(), self.model.trim().to_string()]);
        }
        if !self.mode.trim().is_empty() {
            a.extend([
                "--permission-mode".to_string(),
                self.mode.trim().to_string(),
            ]);
        }
        a.extend(self.extra.split_whitespace().map(str::to_string));
        a
    }
}

/// The "New session in a worktree" dialog: a branch checked out in its own
/// folder next to the repository, so parallel sessions never edit the same
/// files.
pub(crate) struct Worktree {
    project_id: i64,
    repo: String,
    branch: String,
    focus: bool,
}

#[cfg(test)]
impl Worktree {
    pub(crate) fn for_test(repo: &str, branch: &str) -> Self {
        Self {
            project_id: 1,
            repo: repo.into(),
            branch: branch.into(),
            focus: false,
        }
    }
}

/// Turns a branch name into a folder-name suffix.
pub fn branch_slug(branch: &str) -> String {
    branch
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Where the worktree for `branch` of `repo` goes: a sibling folder named
/// "<repo>-<branch>".
pub fn worktree_path(repo: &str, branch: &str) -> std::path::PathBuf {
    let repo = std::path::Path::new(repo);
    let name = format!(
        "{}-{}",
        repo.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        branch_slug(branch)
    );
    repo.parent().unwrap_or(repo).join(name)
}

/// Runs `git worktree add -b <branch> <path>` in `repo`; git's own message on
/// failure.
fn add_worktree(repo: &str, branch: &str, path: &std::path::Path) -> Result<(), String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "add", "-b", branch.trim()])
        .arg(path)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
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
    let b = egui::Button::new(RichText::new("Confirm delete").color(theme::CANVAS()))
        .fill(BRICK())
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
    let button = egui::Button::new(RichText::new("⋯").color(MUTED())).frame_when_inactive(false);
    let (resp, _) = egui::containers::menu::MenuButton::from_button(button).ui(ui, add);
    resp.on_hover_text("Actions");
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Projects")
                .font(theme::title(14.0))
                .color(TEXT()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let plus =
                egui::Button::new(RichText::new("+").color(TEXT_2())).frame_when_inactive(false);
            more_button(ui, |ui| {
                let key = crate::REOPEN;
                let mut on = app.store.setting(key).ok().flatten().as_deref() == Some("1");
                let toggle =
                    theme::with_marks(ui, |ui| ui.checkbox(&mut on, "Reopen sessions on start"))
                        .on_hover_text("Relaunch the sessions that were running when Relay closed");
                if toggle.changed() {
                    let r = app.store.set_setting(key, if on { "1" } else { "0" });
                    app.report(r);
                }
                let mut light = theme::is_light();
                if theme::with_marks(ui, |ui| ui.checkbox(&mut light, "Light theme")).changed() {
                    theme::set_light(ui.ctx(), light);
                    let r = app
                        .store
                        .set_setting(crate::THEME, if light { "light" } else { "dark" });
                    app.report(r);
                }
            });
            if ui.add(plus).on_hover_text("New project").clicked() {
                open_new_project(app);
            }
        });
    });
    new_project_field(app, ui);
    settings_dialog(app, ui);
    worktree_dialog(app, ui);
    crate::resume::dialog(app, ui);
    ui.add_space(4.0);
    let projects = app.store.projects().unwrap_or_default();
    if projects.is_empty() {
        theme::empty_state(ui, "No projects yet.");
        ui.vertical_centered(|ui| {
            if ui.add(theme::primary_button("New project")).clicked() {
                open_new_project(app);
            }
        });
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

pub(crate) fn open_new_project(app: &mut App) {
    app.ui_state.new_project = Some(NewProject {
        focus: true,
        ..Default::default()
    });
}

/// The folder's last component, used as the project name until one is typed.
fn folder_name(folder: &str) -> String {
    std::path::Path::new(folder.trim())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Expands a leading `~` so typed paths work like in a shell.
fn expand_home(folder: &str) -> std::path::PathBuf {
    let f = folder.trim();
    match (f.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
        _ => std::path::PathBuf::from(f),
    }
}

/// The "New project" dialog. Creating it adds the project, its folder and a
/// first Claude session, then opens that session.
fn new_project_field(app: &mut App, ui: &mut egui::Ui) {
    let Some(form) = app.ui_state.new_project.as_mut() else {
        return;
    };
    let mut create = false;
    let mut cancel = false;
    let modal = egui::Modal::new(ui.scope_id().with("new-project"))
        .frame(theme::dialog_frame())
        .show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new("New project")
                    .font(theme::title(16.0))
                    .color(TEXT()),
            );
            ui.add_space(12.0);
            ui.label(RichText::new("Folder").color(TEXT_2()));
            ui.horizontal(|ui| {
                let path = ui.add(
                    egui::TextEdit::singleline(&mut form.folder)
                        .hint_text("~/code/my-app")
                        .desired_width(320.0),
                );
                if std::mem::take(&mut form.focus) {
                    path.request_focus();
                }
                if ui.button("Browse…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    form.folder = dir.to_string_lossy().into_owned();
                }
            });
            if !form.named {
                form.name = folder_name(&form.folder);
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Name").color(TEXT_2()));
            let name = ui.add(
                egui::TextEdit::singleline(&mut form.name)
                    .hint_text("Taken from the folder")
                    .desired_width(f32::INFINITY),
            );
            if name.changed() {
                form.named = true;
            }
            let dir = expand_home(&form.folder);
            let valid_dir = dir.is_dir();
            let problem = if form.folder.trim().is_empty() {
                "Pick the folder Claude will work in."
            } else if !valid_dir {
                "That folder does not exist."
            } else if form.name.trim().is_empty() {
                "Give the project a name."
            } else {
                ""
            };
            ui.add_space(6.0);
            ui.label(RichText::new(problem).small().color(MUTED()));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let ok = problem.is_empty();
                create = ui
                    .add_enabled(ok, theme::primary_button("Create project"))
                    .clicked()
                    || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                cancel = ui.button("Cancel").clicked();
            });
        });
    if modal.should_close() {
        cancel = true;
    }
    if create {
        let form = app.ui_state.new_project.take().unwrap_or_default();
        create_project(app, ui.ctx(), form.name.trim(), &expand_home(&form.folder));
    } else if cancel {
        app.ui_state.new_project = None;
    }
}

/// "Session settings": model, permission mode and extra flags for `claude`.
fn settings_dialog(app: &mut App, ui: &mut egui::Ui) {
    let Some((sid, opts)) = app.ui_state.settings.as_mut() else {
        return;
    };
    let sid = *sid;
    let (mut save, mut cancel) = (false, false);
    let modal = egui::Modal::new(ui.scope_id().with("session-settings"))
        .frame(theme::dialog_frame())
        .show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new("Session settings")
                    .font(theme::title(16.0))
                    .color(TEXT()),
            );
            ui.label(
                RichText::new("Used the next time this session starts.")
                    .small()
                    .color(TEXT_2()),
            );
            ui.add_space(10.0);
            let l = ui.label(RichText::new("Model").color(TEXT_2()));
            ui.add(
                egui::TextEdit::singleline(&mut opts.model)
                    .hint_text("Claude's default (e.g. opus, sonnet)")
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(l.id);
            ui.add_space(8.0);
            ui.label(RichText::new("Permissions").color(TEXT_2()));
            for (mode, what) in MODES {
                theme::with_marks(ui, |ui| {
                    ui.radio_value(&mut opts.mode, mode.to_string(), what)
                });
            }
            ui.add_space(8.0);
            let l = ui.label(RichText::new("Extra flags").color(TEXT_2()));
            ui.add(
                egui::TextEdit::singleline(&mut opts.extra)
                    .hint_text("--add-dir ../shared")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(l.id);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                save = ui.add(theme::primary_button("Save")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if save {
        if let Some((_, opts)) = app.ui_state.settings.take() {
            let r = opts.save(&app.store, sid);
            app.report(r);
        }
    } else if cancel || modal.should_close() {
        app.ui_state.settings = None;
    }
}

/// "New session in a worktree": asks for a branch, creates the worktree,
/// adds it as a folder of the project with a Claude session, and opens it.
fn worktree_dialog(app: &mut App, ui: &mut egui::Ui) {
    let Some(form) = app.ui_state.worktree.as_mut() else {
        return;
    };
    let (mut create, mut cancel) = (false, false);
    let path = worktree_path(&form.repo, &form.branch);
    let modal = egui::Modal::new(ui.scope_id().with("worktree"))
        .frame(theme::dialog_frame())
        .show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            ui.label(
                RichText::new("New session in a worktree")
                    .font(theme::title(16.0))
                    .color(TEXT()),
            );
            ui.add_space(10.0);
            let l = ui.label(RichText::new("New branch").color(TEXT_2()));
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut form.branch)
                        .hint_text("feature/login")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(l.id);
            if std::mem::take(&mut form.focus) {
                field.request_focus();
            }
            let ok = !branch_slug(&form.branch).is_empty() && !path.exists();
            let note = if branch_slug(&form.branch).is_empty() {
                "Name the branch this session works on.".to_string()
            } else if path.exists() {
                format!("{} already exists.", path.display())
            } else {
                format!("Checked out in {}", path.display())
            };
            ui.add_space(4.0);
            ui.label(RichText::new(note).small().color(MUTED()));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                create = ui
                    .add_enabled(ok, theme::primary_button("Create"))
                    .clicked()
                    || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                cancel = ui.button("Cancel").clicked();
            });
        });
    if cancel || modal.should_close() {
        app.ui_state.worktree = None;
        return;
    }
    if !create {
        return;
    }
    let Some(form) = app.ui_state.worktree.take() else {
        return;
    };
    if let Err(e) = add_worktree(&form.repo, &form.branch, &path) {
        app.report::<()>(Err(e));
        return;
    }
    let session = app
        .store
        .add_route(form.project_id, &path.to_string_lossy())
        .and_then(|r| {
            let uuid = uuid::Uuid::new_v4().to_string();
            app.store
                .add_session(r, &format!("claude · {}", form.branch.trim()), Some(&uuid))
        });
    if let Some(sid) = app.report(session) {
        app.open_session(ui.ctx(), sid);
    }
}

fn create_project(app: &mut App, ctx: &egui::Context, name: &str, dir: &std::path::Path) {
    let session = app.store.add_project(name).and_then(|p| {
        let r = app.store.add_route(p, &dir.to_string_lossy())?;
        let uuid = uuid::Uuid::new_v4().to_string();
        app.store.add_session(r, "claude 1", Some(&uuid))
    });
    if let Some(sid) = app.report(session) {
        app.open_session(ctx, sid);
    }
}

fn project_row(app: &mut App, ui: &mut egui::Ui, projects: &[relay_store::Project], i: usize) {
    let p = &projects[i];
    let target = Target::Project(p.id);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(&p.name)
                .font(theme::title(13.0))
                .color(TEXT_2()),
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
                    .button(RichText::new("Delete project").color(BRICK()))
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
                .color(MUTED()),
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
        ui.label(RichText::new(name).monospace().color(TEXT_2()))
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
                let is_repo = std::path::Path::new(&r.path).join(".git").exists();
                let wt = ui
                    .add_enabled(is_repo, egui::Button::new("New session in a worktree…"))
                    .on_hover_text("A new branch in its own folder, so parallel sessions never edit the same files")
                    .on_disabled_hover_text("This folder is not the root of a git repository");
                if wt.clicked() {
                    app.ui_state.worktree = Some(Worktree {
                        project_id: r.project_id,
                        repo: r.path.clone(),
                        branch: String::new(),
                        focus: true,
                    });
                }
                ui.separator();
                if ui
                    .button(RichText::new("Remove folder").color(BRICK()))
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
    let state = app.state(s.id);
    let (finished, total) = leg_counts(app.board(s.id).goals());
    let selected = app.selected == Some(s.id);
    let armed = is_armed(&app.ui_state.armed, target);

    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let painter = ui.painter_at(rect);
    if selected || resp.hovered() {
        painter.rect_filled(rect, theme::R_CONTROL, RAISED());
    }
    if selected {
        let spine = egui::Rect::from_min_size(rect.min, vec2(theme::SPINE, rect.height()));
        painter.rect_filled(spine, 1.0, BATON());
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            theme::R_CONTROL,
            Stroke::new(2.0, BATON()),
            egui::StrokeKind::Inside,
        );
    }
    let cy = rect.center().y;
    paint_state(&painter, egui::pos2(rect.left() + 18.0, cy), state);
    painter.text(
        egui::pos2(rect.left() + 30.0, cy),
        egui::Align2::LEFT_CENTER,
        &s.name,
        egui::FontId::proportional(14.0),
        if selected { TEXT() } else { TEXT_2() },
    );
    if !armed && total > 0 {
        painter.text(
            egui::pos2(rect.right() - 10.0, cy),
            egui::Align2::RIGHT_CENTER,
            format!("{finished}/{total}"),
            egui::FontId::monospace(12.0),
            MUTED(),
        );
    }
    let mut hover = state.label().to_string();
    if total > 0 {
        hover.push_str(&format!(" · {finished} of {total} legs finished"));
    }
    if !live {
        hover.push_str(" · click to launch");
    }
    let resp = resp.on_hover_text(hover);
    if resp.clicked() {
        app.open_session(ui.ctx(), s.id);
    }
    resp.context_menu(|ui| {
        if s.claude_id.is_some() && ui.button("Session settings…").clicked() {
            app.ui_state.settings = Some((s.id, ClaudeOptions::load(&app.store, s.id)));
        }
        let beside = app
            .selected
            .is_some_and(|sel| sel != s.id && app.is_live(sel));
        if beside
            && ui
                .button("Open beside")
                .on_hover_text("Two terminals side by side")
                .clicked()
        {
            if !live {
                let back = app.selected;
                app.open_session(ui.ctx(), s.id);
                app.selected = back;
            }
            app.split = Some(s.id);
        }
        if ui
            .add_enabled(live, egui::Button::new("Stop terminal"))
            .clicked()
        {
            app.close_session(s.id);
        }
        ui.separator();
        if ui
            .button(RichText::new("Delete session").color(BRICK()))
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

/// Finished and total legs, review stops left out.
pub fn leg_counts(goals: &[relay_core::engine::Goal]) -> (usize, usize) {
    let legs = goals.iter().filter(|g| !g.checkpoint);
    let total = legs.clone().count();
    let finished = legs.filter(|g| g.status == GoalStatus::Done).count();
    (finished, total)
}

/// A session's state as a small mark: a ring when stopped, a dot when idle or
/// working, and a "!" badge when Claude waits for the user, so the state
/// never rests on color alone.
pub fn paint_state(painter: &egui::Painter, c: egui::Pos2, state: crate::SessionState) {
    use crate::SessionState as S;
    match state {
        S::Stopped => {
            painter.circle_stroke(c, 3.5, Stroke::new(1.0, LINE_FIELD()));
        }
        S::Idle => {
            painter.circle_filled(c, 3.5, DONE());
        }
        S::Working => {
            painter.circle_filled(c, 4.0, BATON());
        }
        S::Limited => {
            painter.circle_stroke(c, 4.0, Stroke::new(1.5, LINE_FIELD()));
            painter.line_segment([c + vec2(0.0, -2.0), c], Stroke::new(1.5, LINE_FIELD()));
        }
        S::NeedsYou => {
            painter.circle_filled(c, 6.0, BATON());
            painter.text(
                c,
                egui::Align2::CENTER_CENTER,
                "!",
                egui::FontId::proportional(10.0),
                theme::CANVAS(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktrees_go_next_to_the_repo_with_a_safe_name() {
        assert_eq!(branch_slug(" feature/log in "), "feature-log-in");
        assert_eq!(
            worktree_path("/code/app", "feature/login"),
            std::path::PathBuf::from("/code/app-feature-login")
        );
    }

    #[test]
    fn options_become_claude_flags() {
        let o = ClaudeOptions {
            model: "opus".into(),
            mode: "plan".into(),
            extra: " --add-dir  ../x ".into(),
        };
        assert_eq!(
            o.args(),
            [
                "--model",
                "opus",
                "--permission-mode",
                "plan",
                "--add-dir",
                "../x"
            ]
        );
        assert!(ClaudeOptions::default().args().is_empty());
        let store = relay_store::Store::in_memory().unwrap();
        o.save(&store, 7).unwrap();
        assert_eq!(ClaudeOptions::load(&store, 7), o);
    }

    #[test]
    fn a_worktree_is_created_on_a_new_branch() {
        let dir = std::env::temp_dir().join(format!("relay-wt-{}", std::process::id()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ]);
        let path = worktree_path(&repo.to_string_lossy(), "feat/a");
        add_worktree(&repo.to_string_lossy(), "feat/a", &path).unwrap();
        assert!(path.join(".git").exists());
        // The same branch again fails with git's own message.
        let again = add_worktree(&repo.to_string_lossy(), "feat/a", &dir.join("other"));
        assert!(again.unwrap_err().contains("feat/a"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
