//! Left panel: projects (ordered) > paths > sessions.

use crate::App;
use crate::theme::{self, BATON, BRICK, DONE, LINE_FIELD, MUTED, RAISED, TEXT, TEXT_2, WAITING};
use eframe::egui::{self, RichText, Sense, Stroke, vec2};
use relay_core::engine::{GoalStatus, Stop};
use std::collections::HashSet;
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
    /// "Earlier conversations": the picker of a folder's past conversations.
    pub(crate) past: Option<crate::resume::Picker>,
    pub armed: Option<(Target, Instant)>,
    /// A project whose name is being edited in place, and the draft.
    pub(crate) renaming: Option<(i64, String)>,
    /// The folder dialog the user has open.
    pub(crate) picking: Option<Picking>,
    /// Folders whose earlier conversations are being read.
    pub(crate) looking: Vec<crate::resume::Looking>,
    /// Text typed in the sidebar's filter; empty shows everything.
    pub(crate) filter: String,
    /// Ctrl+Shift+K asked for the filter: show it and focus it.
    pub(crate) focus_filter: bool,
    /// The filter stays shown while it has focus, at any sidebar size.
    filter_open: bool,
    /// Dates read from the transcripts, for the sessions to fold.
    pub(crate) dates: crate::quiet::Dates,
}

/// The filter field appears once the sidebar holds this many sessions.
const FILTER_FROM: usize = 6;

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

/// Models offered in the dialog, by the short names `claude --model` takes.
const MODELS: [(&str, &str); 4] = [
    ("", "Claude's default"),
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
];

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

/// A row's "⋯" that shows only while the pointer or the focus is on the row (or
/// a menu is open), so a list of projects and folders is not a column of dots.
/// `row_hovered` must come from the whole row's Ui: the right-aligned Ui this
/// draws in is empty while the button is hidden, so it never holds the pointer.
fn row_more_button(
    ui: &mut egui::Ui,
    row_hovered: bool,
    name: &egui::Response,
    add: impl FnOnce(&mut egui::Ui),
) {
    let menu_open = egui::Popup::is_any_open(ui.ctx());
    // Whether the name or the button had the focus in the last frame: Tab goes
    // from one to the other only if the button is still there to take it.
    let id = ui.scope_id().with("row-focus");
    let focused = name.has_focus();
    let was = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let on_button =
        (row_hovered || menu_open || focused || was) && more_button(ui, add).has_focus();
    ui.data_mut(|d| d.insert_temp(id, focused || on_button));
    if focused {
        let ring = Stroke::new(2.0, BATON());
        let around = name.rect.expand(2.0);
        ui.painter()
            .rect_stroke(around, theme::R_CONTROL, ring, egui::StrokeKind::Outside);
    }
}

/// Whether the pointer is anywhere on a row, its empty right side included:
/// the row's Ui so far spans only the name, so `ui_contains_pointer` missed
/// the spot where the "⋯" appears.
fn row_hovered(ui: &egui::Ui) -> bool {
    let full = ui.max_rect();
    let drawn = ui.min_rect();
    let row = egui::Rect::from_x_y_ranges(full.x_range(), drawn.y_range());
    ui.rect_contains_pointer(row)
}

pub fn more_button(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let dots = RichText::new("⋯").color(MUTED());
    menu_button(ui, dots, egui::PopupCloseBehavior::CloseOnClick, add).on_hover_text("Actions")
}

/// The app's settings, by name. The menu stays open while its toggles and buttons are
/// used (checking for an update, then installing it), and closes on a click
/// outside it or Escape.
fn settings_button(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let name = RichText::new("Settings").small().color(TEXT_2());
    menu_button(ui, name, egui::PopupCloseBehavior::CloseOnClickOutside, add)
        .on_hover_text("For every session: theme, notifications, updates and more");
}

fn menu_button(
    ui: &mut egui::Ui,
    text: RichText,
    close: egui::PopupCloseBehavior,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    // Frameless until hovered, so rows show names rather than button boxes.
    let button = egui::Button::new(text).frame_when_inactive(false);
    let config = egui::containers::menu::MenuConfig::new().close_behavior(close);
    let (resp, _) = egui::containers::menu::MenuButton::from_button(button)
        .config(config)
        .ui(ui, add);
    resp
}

/// Every theme, and a way to bring in another.
fn theme_menu(app: &mut App, ui: &mut egui::Ui) {
    let current = crate::themes::current(&app.store);
    let mut imported = false;
    for t in crate::themes::list(&app.store) {
        let on = t.key == current;
        imported |= on && t.imported;
        if theme::with_marks(ui, |ui| ui.radio(on, &t.name)).clicked() {
            app.use_theme(ui.ctx(), &t.key);
        }
    }
    ui.separator();
    let hint = "A base16 scheme: a .yaml file with the colors base00 to base0F";
    if ui.button("Import a theme…").on_hover_text(hint).clicked() {
        pick_folder(app, ui.ctx(), PickFor::Theme);
    }
    if imported && ui.button("Remove this theme").clicked() {
        app.use_theme(ui.ctx(), crate::themes::DEFAULT);
        let r = crate::themes::remove(&app.store, &current);
        app.report(r);
    }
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
            settings_button(ui, |ui| {
                let key = crate::REOPEN;
                let mut on = app.store.setting(key).ok().flatten().as_deref() == Some("1");
                let toggle =
                    theme::with_marks(ui, |ui| ui.checkbox(&mut on, "Reopen the last session on start"))
                        .on_hover_text("Relaunch the session you were in when Relay closed; the others wait for a click");
                if toggle.changed() {
                    let r = app.store.set_setting(key, if on { "1" } else { "0" });
                    app.report(r);
                }
                let mut stacking = app.stacking_on();
                let toggle = theme::with_marks(ui, |ui| {
                    ui.checkbox(&mut stacking, "Stack prompts typed while Claude works")
                })
                .on_hover_text(
                    "On: what you type in Claude's prompt during a turn joins the queue. \
                     Off: it reaches Claude as typed. Applies to every session at once.",
                );
                if toggle.changed() {
                    app.set_stacking(stacking);
                }
                let mut quiet = app.notify_needs_only();
                let toggle = theme::with_marks(ui, |ui| {
                    ui.checkbox(&mut quiet, "Notify only when Claude needs you")
                })
                .on_hover_text("Finished legs stay silent; a permission or a question still notifies");
                if toggle.changed() {
                    let r = app
                        .store
                        .set_setting(crate::NOTIFY_NEEDS_ONLY, if quiet { "1" } else { "0" });
                    app.report(r);
                }
                let mut compact = app.compact_above().is_some();
                let toggle = theme::with_marks(ui, |ui| {
                    ui.checkbox(&mut compact, "Compact between legs")
                })
                .on_hover_text(format!(
                    "Before the next leg, when the context passed {}k tokens, Relay sends /compact \
                     keeping what that leg needs, and waits for it to finish",
                    app.compact_above()
                        .unwrap_or(relay_core::engine::COMPACT_ABOVE)
                        / 1000
                ));
                if toggle.changed() {
                    app.set_compact(compact);
                }
                let mut stock = app.take_stock_after().is_some();
                let toggle = theme::with_marks(ui, |ui| {
                    ui.checkbox(&mut stock, "Take stock of long legs")
                })
                .on_hover_text(format!(
                    "After {} hours of work on one leg, Relay asks Claude to stop at a safe point and \
                     tell you what is done and what is missing. If the leg goes on without being met, \
                     the queue waits for you.",
                    relay_core::engine::TAKE_STOCK_AFTER / 3600
                ));
                if toggle.changed() {
                    app.set_take_stock(stock);
                }
                let mut phone = app.phone_enabled();
                let toggle = theme::with_marks(ui, |ui| ui.checkbox(&mut phone, "Phone page"))
                    .on_hover_text(
                        "A web page with each queue and a Pass now button. It listens on this computer only \
                         (127.0.0.1) and needs its secret link; reach it from a phone through a tunnel \
                         such as Tailscale or SSH. Turning it off stops it at once.",
                    );
                if toggle.changed() {
                    let r = app.store.set_setting(crate::phone::ENABLED, if phone { "1" } else { "0" });
                    app.report(r);
                    if phone {
                        app.start_phone();
                    } else {
                        crate::phone::ON.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                if phone
                    && let Some(link) = app.phone_addr.clone()
                    && ui.button("Copy the phone link").on_hover_text(&link).clicked()
                {
                    ui.ctx().copy_text(link);
                }
                ui.menu_button("Theme", |ui| theme_menu(app, ui));
                ui.separator();
                crate::quiet::menu(app, ui);
                ui.separator();
                crate::update::menu_row(app, ui);
            });
            if ui.add(plus).on_hover_text("New project").clicked() {
                open_new_project(app);
            }
        });
    });
    new_project_field(app, ui);
    crate::resume::picker(app, ui);
    settings_dialog(app, ui);
    ui.add_space(4.0);
    let projects = app.store.projects().unwrap_or_default();
    if projects.is_empty() {
        theme::empty_state(
            ui,
            "No projects yet. A project is a folder Claude works in.",
        );
        ui.vertical_centered(|ui| {
            if ui.add(egui::Button::new("New project")).clicked() {
                open_new_project(app);
            }
        });
        return;
    }
    filter_field(app, ui);
    let q = app.ui_state.filter.trim().to_string();
    let projects: Vec<_> = projects
        .into_iter()
        .filter(|p| q.is_empty() || project_matches(app, p, &q))
        .collect();
    if projects.is_empty() {
        theme::empty_state(ui, "No project or session matches.");
        return;
    }
    // A search looks everywhere, folded or not.
    let quiet = if q.is_empty() {
        crate::quiet::sessions(app)
    } else {
        HashSet::new()
    };
    // A project folds whole once all its sessions do.
    let (resting, projects): (Vec<_>, Vec<_>) = projects.into_iter().partition(|p| {
        let ids = session_ids_of_project(app, p.id);
        !ids.is_empty() && ids.iter().all(|id| quiet.contains(id))
    });
    let (projects, active) =
        active_first(projects, |p| project_active(app, p.id), |p| p.name.clone());
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            project_list(app, ui, &projects, active, &quiet);
            if !resting.is_empty() {
                if !projects.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                }
                ui.add_space(6.0);
                crate::quiet::group(ui, resting.len(), projects.is_empty(), |ui| {
                    // Folded already: inside, nothing folds again.
                    project_list(app, ui, &resting, 0, &HashSet::new());
                });
            }
            // Room under the last session, so it does not sit on the
            // window's edge when scrolled to the end.
            ui.add_space(16.0);
        });
}

fn project_list(
    app: &mut App,
    ui: &mut egui::Ui,
    projects: &[relay_store::Project],
    active: usize,
    quiet: &HashSet<i64>,
) {
    for (i, p) in projects.iter().enumerate() {
        // Projects part by a rule and space, not by boxes or color.
        if i > 0 {
            ui.add_space(6.0);
            ui.separator();
        }
        ui.add_space(6.0);
        // Ids follow the project, not its place: an open menu stays on its
        // own row when a session starts or ends and rows move.
        ui.push_id(("project", p.id), |ui| {
            project_row(app, ui, projects, i, active);
            routes(app, ui, p.id, quiet);
        });
    }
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

/// What a folder being picked is for.
#[derive(Clone, Copy)]
enum PickFor {
    NewProject,
    /// Another folder of this project.
    Route(i64),
    /// A theme file, not a folder.
    Theme,
}

/// A folder dialog on screen.
pub(crate) struct Picking {
    what: PickFor,
    answer: std::sync::mpsc::Receiver<Option<std::path::PathBuf>>,
}

/// Opens the system's folder or file dialog; `take_picked` hears the answer. It stays
/// open for as long as the user likes, and the queues must run meanwhile.
fn pick_folder(app: &mut App, ctx: &egui::Context, what: PickFor) {
    if app.ui_state.picking.is_some() {
        return;
    }
    let (tx, answer) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    let ask = move || {
        let dialog = rfd::FileDialog::new();
        let picked = match what {
            PickFor::Theme => dialog
                .add_filter("base16 theme", &["yaml", "yml"])
                .pick_file(),
            PickFor::NewProject | PickFor::Route(_) => dialog.pick_folder(),
        };
        if tx.send(picked).is_ok() {
            ctx.request_repaint();
        }
    };
    // macOS shows dialogs from the main thread only.
    if cfg!(target_os = "macos") {
        ask();
    } else {
        std::thread::spawn(ask);
    }
    app.ui_state.picking = Some(Picking { what, answer });
}

/// Uses the folder the user picked, once the dialog closed.
pub(crate) fn take_picked(app: &mut App, ctx: &egui::Context) {
    use std::sync::mpsc::TryRecvError;
    let Some(p) = &app.ui_state.picking else {
        return;
    };
    let what = p.what;
    let picked = match p.answer.try_recv() {
        Err(TryRecvError::Empty) => return,
        Ok(dir) => dir,
        Err(TryRecvError::Disconnected) => None,
    };
    app.ui_state.picking = None;
    let Some(dir) = picked else { return };
    match what {
        PickFor::NewProject => {
            if let Some(form) = app.ui_state.new_project.as_mut() {
                form.folder = dir.to_string_lossy().into_owned();
            }
        }
        PickFor::Theme => {
            let r = crate::themes::import(&app.store, &dir);
            if let Some(key) = app.report(r) {
                app.use_theme(ctx, &key);
            }
        }
        PickFor::Route(project) => {
            let r = app.store.add_route(project, &dir.to_string_lossy());
            if let Some(route) = app.report(r) {
                app.look_for_past(ctx, route, &dir, crate::resume::IfNone::Nothing);
            }
        }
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
    let mut browse = false;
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
                let path = theme::field(
                    ui,
                    egui::TextEdit::singleline(&mut form.folder)
                        .hint_text("~/code/my-app")
                        .desired_width(320.0),
                );
                if std::mem::take(&mut form.focus) {
                    path.request_focus();
                }
                browse = ui.button("Browse…").clicked();
            });
            if !form.named {
                form.name = folder_name(&form.folder);
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Name").color(TEXT_2()));
            let name = theme::field(
                ui,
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
    if browse {
        pick_folder(app, ui.ctx(), PickFor::NewProject);
    }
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
            ui.horizontal_wrapped(|ui| {
                for (model, name) in MODELS {
                    if ui
                        .selectable_label(opts.model.trim() == model, name)
                        .clicked()
                    {
                        opts.model = model.to_string();
                    }
                }
            });
            theme::field(
                ui,
                egui::TextEdit::singleline(&mut opts.model)
                    .hint_text("Or a model's full name")
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(l.id);
            let one_word = opts.model.split_whitespace().count() <= 1;
            if !one_word {
                ui.label(
                    RichText::new("A model's name has no spaces.")
                        .small()
                        .color(BRICK()),
                );
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Permissions").color(TEXT_2()));
            for (mode, what) in MODES {
                theme::with_marks(ui, |ui| {
                    ui.radio_value(&mut opts.mode, mode.to_string(), what)
                });
            }
            ui.add_space(8.0);
            let l = ui.label(RichText::new("Extra flags").color(TEXT_2()));
            theme::field(
                ui,
                egui::TextEdit::singleline(&mut opts.extra)
                    .hint_text("--add-dir ../shared")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(l.id);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                save = ui
                    .add_enabled(one_word, theme::primary_button("Save"))
                    .clicked();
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

fn create_project(app: &mut App, ctx: &egui::Context, name: &str, dir: &std::path::Path) {
    let route = app
        .store
        .add_project(name)
        .and_then(|p| app.store.add_route(p, &dir.to_string_lossy()));
    let Some(route) = app.report(route) else {
        return;
    };
    // A folder Claude already worked in offers those conversations to pick
    // from; only an untouched folder starts a fresh session right away.
    app.look_for_past(ctx, route, dir, crate::resume::IfNone::NewSession);
}

/// Puts the active items first, by name; the rest keep their saved order
/// below. Also returns how many are active.
fn active_first<T>(
    items: Vec<T>,
    active: impl Fn(&T) -> bool,
    name: impl Fn(&T) -> String,
) -> (Vec<T>, usize) {
    let (mut top, rest): (Vec<T>, Vec<T>) = items.into_iter().partition(active);
    top.sort_by_cached_key(|x| name(x).to_lowercase());
    let n = top.len();
    top.extend(rest);
    (top, n)
}

/// Whether any session of the project has its terminal running.
fn project_active(app: &App, project_id: i64) -> bool {
    app.store
        .routes(project_id)
        .unwrap_or_default()
        .iter()
        .any(|r| route_active(app, r.id))
}

fn route_active(app: &App, route_id: i64) -> bool {
    app.store
        .sessions(route_id)
        .unwrap_or_default()
        .iter()
        .any(|s| app.is_live(s.id))
}

/// Swaps two projects in the saved order, where active ones keep their place.
fn swap_projects(app: &mut App, a: i64, b: i64) {
    let mut ids: Vec<i64> = app
        .store
        .projects()
        .unwrap_or_default()
        .iter()
        .map(|p| p.id)
        .collect();
    let at = |id| ids.iter().position(|x| *x == id);
    if let (Some(a), Some(b)) = (at(a), at(b)) {
        ids.swap(a, b);
        let r = app.store.reorder_projects(&ids);
        app.report(r);
    }
}

/// `projects` is the list as shown; its first `active` ones have a running
/// session and are placed by name, so only the ones below them can be moved.
fn project_row(
    app: &mut App,
    ui: &mut egui::Ui,
    projects: &[relay_store::Project],
    i: usize,
    active: usize,
) {
    let p = &projects[i];
    let target = Target::Project(p.id);
    let routes = app.store.routes(p.id).unwrap_or_default();
    let single = (routes.len() == 1).then(|| routes[0].clone());
    ui.horizontal(|ui| {
        if rename_field(app, ui, p.id) {
            return;
        }
        let name = ui
            .add(
                egui::Label::new(
                    RichText::new(&p.name)
                        .font(theme::title(14.0))
                        .color(TEXT()),
                )
                .sense(egui::Sense::click()),
            )
            .on_hover_text(match &single {
                Some(r) => format!("{}\nDouble-click to rename", r.path),
                None => "Double-click to rename".to_string(),
            });
        if name.double_clicked() {
            app.ui_state.renaming = Some((p.id, p.name.clone()));
        }
        let hovered = row_hovered(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if confirm_delete(ui, &mut app.ui_state.armed, target) {
                for sid in session_ids_of_project(app, p.id) {
                    app.close_session(sid);
                }
                let r = app.store.delete_project(p.id);
                app.report(r);
                app.forget_deleted();
                return;
            }
            if is_armed(&app.ui_state.armed, target) {
                return;
            }
            row_more_button(ui, hovered, &name, |ui| {
                if let Some(r) = &single {
                    folder_items(app, ui, r);
                    ui.separator();
                }
                if ui.button("Rename…").clicked() {
                    app.ui_state.renaming = Some((p.id, p.name.clone()));
                }
                if ui.button("Add folder…").clicked() {
                    pick_folder(app, ui.ctx(), PickFor::Route(p.id));
                }
                // With a filter on, the neighbours in the full list are hidden.
                let all = app.ui_state.filter.trim().is_empty();
                let up = ui
                    .add_enabled(all && i > active, egui::Button::new("Move up"))
                    .clicked();
                let down = ui
                    .add_enabled(
                        all && i >= active && i + 1 < projects.len(),
                        egui::Button::new("Move down"),
                    )
                    .clicked();
                if up || down {
                    let j = if up { i - 1 } else { i + 1 };
                    swap_projects(app, p.id, projects[j].id);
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

/// The in-place name editor of the project being renamed. Enter or leaving
/// the field saves a non-blank name; Esc keeps the old one. Returns whether
/// it took the row.
fn rename_field(app: &mut App, ui: &mut egui::Ui, project_id: i64) -> bool {
    let Some((id, draft)) = app.ui_state.renaming.as_mut() else {
        return false;
    };
    if *id != project_id {
        return false;
    }
    let field = theme::field(
        ui,
        egui::TextEdit::singleline(draft)
            .font(theme::title(13.0))
            .hint_text("Project name")
            .desired_width(f32::INFINITY),
    );
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Project name"));
    if !field.has_focus() && !field.lost_focus() {
        field.request_focus();
    }
    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
    if esc {
        app.ui_state.renaming = None;
    } else if field.lost_focus() {
        let name = draft.trim().to_string();
        app.ui_state.renaming = None;
        if !name.is_empty() {
            let r = app.store.rename_project(project_id, &name);
            app.report(r);
        }
    }
    true
}

/// The filter field, shown once the sidebar is long enough to need it.
/// Ctrl+Shift+P searches the same sessions from anywhere.
fn filter_field(app: &mut App, ui: &mut egui::Ui) {
    let total = app.all_sessions().len();
    let asked = app.ui_state.focus_filter;
    let small = total < FILTER_FROM && app.ui_state.filter.is_empty();
    if small && !asked && !app.ui_state.filter_open {
        return;
    }
    let field = theme::field(
        ui,
        egui::TextEdit::singleline(&mut app.ui_state.filter)
            .hint_text("Filter projects and sessions (Ctrl+Shift+K)")
            .desired_width(f32::INFINITY),
    );
    if asked {
        field.request_focus();
        app.ui_state.focus_filter = false;
        app.ui_state.filter_open = true;
    } else if !field.has_focus() {
        app.ui_state.filter_open = false;
    }
    ui.add_space(4.0);
}

/// A project stays when its name or one of its sessions' names matches.
fn project_matches(app: &App, p: &relay_store::Project, q: &str) -> bool {
    crate::palette::matches(&p.name, q)
        || app
            .store
            .routes(p.id)
            .unwrap_or_default()
            .iter()
            .flat_map(|r| app.store.sessions(r.id).unwrap_or_default())
            .any(|s| crate::palette::matches(&s.name, q))
}

fn session_ids_of_project(app: &App, project_id: i64) -> Vec<i64> {
    let routes = app.store.routes(project_id).unwrap_or_default();
    routes
        .iter()
        .flat_map(|r| app.store.sessions(r.id).unwrap_or_default())
        .map(|s| s.id)
        .collect()
}

fn routes(app: &mut App, ui: &mut egui::Ui, project_id: i64, quiet: &HashSet<i64>) {
    let routes = app.store.routes(project_id).unwrap_or_default();
    if routes.is_empty() {
        ui.label(
            RichText::new("No folders yet. Use ⋯ to add one.")
                .small()
                .color(MUTED()),
        );
    }
    // One folder needs no row of its own: the project name stands for it.
    let single = routes.len() == 1;
    let (routes, _) = active_first(
        routes,
        |r| route_active(app, r.id),
        |r| folder_name(&r.path),
    );
    for r in routes {
        if !single {
            ui.push_id(("route", r.id), |ui| route_row(app, ui, &r));
        }
        let q = app.ui_state.filter.trim().to_string();
        let whole = q.is_empty() || crate::palette::matches(&project_name(app, project_id), &q);
        let sessions = app.store.sessions(r.id).unwrap_or_default();
        let (sessions, _) = active_first(sessions, |s| app.is_live(s.id), |s| s.name.clone());
        let shown = sessions
            .into_iter()
            .filter(|s| whole || crate::palette::matches(&s.name, &q));
        let (resting, used): (Vec<_>, Vec<_>) = shown.partition(|s| quiet.contains(&s.id));
        let rows = |app: &mut App, ui: &mut egui::Ui, list: &[relay_store::Session]| {
            for s in list {
                ui.push_id(("session", s.id), |ui| session_row(app, ui, s));
            }
        };
        rows(app, ui, &used);
        if !resting.is_empty() {
            ui.push_id(("resting", r.id), |ui| {
                crate::quiet::group(ui, resting.len(), false, |ui| rows(app, ui, &resting));
            });
        }
    }
}

fn project_name(app: &App, project_id: i64) -> String {
    app.store
        .projects()
        .unwrap_or_default()
        .into_iter()
        .find(|p| p.id == project_id)
        .map(|p| p.name)
        .unwrap_or_default()
}

/// Adds a Claude session to a folder; a click on it launches it.
pub(crate) fn new_claude_session(app: &mut App, route: i64) {
    let n = app.store.sessions(route).map(|v| v.len()).unwrap_or(0) + 1;
    let uuid = uuid::Uuid::new_v4().to_string();
    let name = format!("claude {n}");
    let r = app.store.add_session(route, &name, Some(&uuid));
    app.report(r);
}

/// What a folder's menu offers besides removing it; a project with one
/// folder shows these in its own menu, since its folder has no row.
fn folder_items(app: &mut App, ui: &mut egui::Ui, r: &relay_store::Route) {
    if ui.button("New Claude session").clicked() {
        new_claude_session(app, r.id);
    }
    if ui.button("New shell").clicked() {
        let res = app.store.add_session(r.id, "shell", None);
        app.report(res);
    }
    if ui
        .button("Earlier conversations…")
        .on_hover_text("Claude conversations saved for this folder, as sessions to resume")
        .clicked()
    {
        app.look_for_past(
            ui.ctx(),
            r.id,
            std::path::Path::new(&r.path),
            crate::resume::IfNone::Say,
        );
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
        let name = egui::Label::new(RichText::new(name).monospace().color(TEXT_2()));
        let name = ui
            .add(name.sense(Sense::focusable_noninteractive()))
            .on_hover_text(&r.path);
        let hovered = row_hovered(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if confirm_delete(ui, &mut app.ui_state.armed, target) {
                for s in app.store.sessions(r.id).unwrap_or_default() {
                    app.close_session(s.id);
                }
                let res = app.store.delete_route(r.id);
                app.report(res);
                app.forget_deleted();
                return;
            }
            if is_armed(&app.ui_state.armed, target) {
                return;
            }
            row_more_button(ui, hovered, &name, |ui| {
                folder_items(app, ui, r);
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
    let red = app.board(s.id).held_by_red().is_some();
    let review = app.board(s.id).stop() == Some(Stop::Review);
    let checked = all_met(app.board(s.id).goals());
    let selected = app.selected == Some(s.id);
    let armed = is_armed(&app.ui_state.armed, target);

    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let painter = ui.painter_at(rect);
    let menu_id = resp.id.with("menu-open");
    let menu_open = ui.data(|d| d.get_temp::<bool>(menu_id)).unwrap_or(false);
    let pointed = ui.rect_contains_pointer(rect) || resp.has_focus() || menu_open;
    if selected || pointed {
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
    // The status keeps its place; a long name is cut with "…" before it.
    // While the row is pointed at, its "⋯" takes the room at the end.
    let dots_w = if pointed && !armed { 32.0 } else { 0.0 };
    let end = rect.right() - 10.0 - dots_w;
    let mut name_right = end;
    if let Some((text, color)) =
        row_status(state, (red, review), checked, (finished, total)).filter(|_| !armed)
    {
        let r = painter.text(
            egui::pos2(end, cy),
            egui::Align2::RIGHT_CENTER,
            text,
            egui::FontId::monospace(12.0),
            color,
        );
        name_right = r.left() - 8.0;
    }
    let left = rect.left() + 30.0;
    let mut job = egui::text::LayoutJob::single_section(
        s.name.clone(),
        egui::TextFormat::simple(
            egui::FontId::proportional(14.0),
            if selected { TEXT() } else { TEXT_2() },
        ),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((name_right - left).max(0.0));
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let top = cy - galley.size().y / 2.0;
    painter.galley(egui::pos2(left, top), galley, TEXT());
    let mut hover = state.label().to_string();
    if red {
        hover.push_str(" · the tests fail");
    } else if review {
        hover.push_str(" · stopped for your review");
    }
    if total > 0 {
        hover.push_str(&format!(" · {finished} of {total} legs done"));
    }
    if !live {
        hover.push_str(" · click to launch");
    }
    // The row is painted by hand: without this a screen reader finds no name.
    let spoken = format!("{}: {hover}", s.name);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, spoken.as_str())
    });
    let resp = resp.on_hover_text(hover);
    // Launching moves the row up, so a double click's second press lands on
    // another session: it must not launch that one too.
    if resp.clicked() && !resp.double_clicked() {
        app.open_session(ui.ctx(), s.id);
    }
    resp.context_menu(|ui| session_menu(app, ui, s));
    if dots_w > 0.0 {
        let builder = egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(6.0, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center));
        let dots = more_button(&mut ui.new_child(builder), |ui| session_menu(app, ui, s));
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&dots));
        let kept = open || dots.has_focus();
        ui.data_mut(|d| d.insert_temp(menu_id, kept));
    }
    if armed {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(6.0, 3.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        if confirm_delete(&mut child, &mut app.ui_state.armed, target) {
            app.close_session(s.id);
            let res = app.store.delete_session(s.id);
            app.report(res);
            if app.selected == Some(s.id) {
                app.selected = None;
            }
            app.forget_deleted();
        }
    }
}

/// What a session's "⋯" and a right click on its row offer.
fn session_menu(app: &mut App, ui: &mut egui::Ui, s: &relay_store::Session) {
    let live = app.is_live(s.id);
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
    crate::quiet::menu_item(app, ui, s.id);
    ui.separator();
    if ui
        .button(RichText::new("Delete session").color(BRICK()))
        .clicked()
    {
        arm(&mut app.ui_state.armed, Target::Session(s.id));
    }
}

/// The words at the right of a session row, so its state reads without
/// opening it: what needs the user first, then work in progress, then a
/// finished queue; otherwise the leg count.
fn row_status(
    state: crate::SessionState,
    (red, review): (bool, bool),
    checked: bool,
    (finished, total): (usize, usize),
) -> Option<(String, egui::Color32)> {
    use crate::SessionState as S;
    let count = if total > 0 {
        format!(" {finished}/{total}")
    } else {
        String::new()
    };
    match state {
        S::NeedsYou => Some(("needs you".into(), WAITING())),
        _ if red => Some(("tests fail".into(), BRICK())),
        _ if review => Some(("review".into(), TEXT())),
        S::Limited => Some(("limit".into(), MUTED())),
        S::Working => Some((format!("working{count}"), TEXT_2())),
        _ if total > 0 && finished == total => {
            let color = if checked { DONE() } else { MUTED() };
            Some((format!("done{count}"), color))
        }
        _ if total > 0 => Some((count.trim_start().to_string(), MUTED())),
        _ => None,
    }
}

/// Whether a check marked every leg met.
fn all_met(goals: &[relay_core::engine::Goal]) -> bool {
    let mut legs = goals.iter().filter(|g| !g.checkpoint);
    legs.all(|g| g.outcome == Some(relay_core::engine::Outcome::Met))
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
            painter.circle_filled(c, 3.5, MUTED());
        }
        S::Working => {
            painter.circle_filled(c, 4.0, BATON());
        }
        S::Limited => {
            painter.circle_stroke(c, 4.0, Stroke::new(1.5, LINE_FIELD()));
            painter.line_segment([c + vec2(0.0, -2.0), c], Stroke::new(1.5, LINE_FIELD()));
        }
        S::NeedsYou => {
            painter.circle_filled(c, 6.0, WAITING());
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
    fn rows_say_what_each_session_is_doing() {
        use crate::SessionState as S;
        let text = |s, f, t| row_status(s, (false, false), true, (f, t)).map(|(w, _)| w);
        assert_eq!(text(S::NeedsYou, 1, 3).as_deref(), Some("needs you"));
        assert_eq!(text(S::Working, 1, 3).as_deref(), Some("working 1/3"));
        assert_eq!(text(S::Working, 0, 0).as_deref(), Some("working"));
        assert_eq!(text(S::Idle, 3, 3).as_deref(), Some("done 3/3"));
        assert_eq!(text(S::Idle, 1, 3).as_deref(), Some("1/3"));
        assert_eq!(text(S::Stopped, 0, 0), None);
        let held = |stops| row_status(S::Idle, stops, true, (1, 2)).unwrap().0;
        assert_eq!(held((true, false)), "tests fail");
        assert_eq!(held((false, true)), "review");
        let done = |checked| {
            row_status(S::Idle, (false, false), checked, (2, 2))
                .unwrap()
                .1
        };
        assert_eq!((done(true), done(false)), (DONE(), MUTED()));
    }

    #[test]
    fn active_items_go_first_by_name_and_the_rest_keep_their_order() {
        let items = vec!["zeta", "Beta", "yak", "alpha", "ant"];
        let live = ["Beta", "alpha", "yak"];
        let (shown, n) = active_first(items, |x| live.contains(x), |x| x.to_string());
        assert_eq!(shown, ["alpha", "Beta", "yak", "zeta", "ant"]);
        assert_eq!(n, 3);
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
}
