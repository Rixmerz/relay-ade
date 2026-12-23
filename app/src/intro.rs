//! "Welcome to Relay": a short introduction in steps (what it does, why it
//! works, how to stack) that ends saying stacking is already on and where to
//! turn it off.

use std::path::PathBuf;

use eframe::egui::{self, RichText};
use serde_json::{Value, json};

use crate::App;
use crate::theme::{self, MUTED, TEXT, TEXT_2};

/// Setting set once the introduction was closed, so it shows only once.
pub const SEEN: &str = "intro_seen";
/// The hook command. It is also how Relay finds its own entries again: an
/// entry is Relay's when one of its hooks runs exactly this. It does nothing
/// outside a Relay terminal, where RELAY_BIN is unset.
pub const COMMAND: &str = "if [ -n \"$RELAY_BIN\" ]; then \"$RELAY_BIN\" hook; fi";
const EVENTS: [&str; 2] = ["UserPromptSubmit", "Notification"];

#[derive(Default)]
pub struct IntroState {
    pub open: bool,
    step: usize,
    /// The outcome of the last install or remove, shown under the buttons.
    note: Option<String>,
}

pub fn settings_path() -> Option<PathBuf> {
    Some(crate::session::claude_dir()?.join("settings.json"))
}

fn is_ours(entry: &Value) -> bool {
    entry["hooks"]
        .as_array()
        .is_some_and(|hs| hs.iter().any(|h| h["command"] == COMMAND))
}

pub fn is_installed(settings: &Value) -> bool {
    EVENTS.iter().all(|e| {
        settings["hooks"][e]
            .as_array()
            .is_some_and(|a| a.iter().any(is_ours))
    })
}

/// Adds Relay's entry to each event, leaving every other hook as it was.
/// Relay no longer installs it; the tests use it to build older settings.
#[cfg(test)]
pub fn install(settings: &mut Value) {
    if !settings.is_object() {
        *settings = json!({});
    }
    let hooks = settings
        .as_object_mut()
        .map(|o| o.entry("hooks").or_insert_with(|| json!({})));
    let Some(hooks) = hooks else { return };
    if !hooks.is_object() {
        *hooks = json!({});
    }
    for e in EVENTS {
        let list = hooks
            .as_object_mut()
            .map(|o| o.entry(e).or_insert_with(|| json!([])));
        let Some(list) = list else { continue };
        if !list.is_array() {
            *list = json!([]);
        }
        if let Some(a) = list.as_array_mut()
            && !a.iter().any(is_ours)
        {
            a.push(json!({ "hooks": [{ "type": "command", "command": COMMAND }] }));
        }
    }
}

/// Takes Relay's entries out, and the lists it leaves empty.
pub fn remove(settings: &mut Value) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for e in EVENTS {
        if let Some(a) = hooks.get_mut(e).and_then(Value::as_array_mut) {
            a.retain(|entry| !is_ours(entry));
            if a.is_empty() {
                hooks.remove(e);
            }
        }
    }
    if hooks.is_empty()
        && let Some(o) = settings.as_object_mut()
    {
        o.remove("hooks");
    }
}

fn read_settings() -> Result<Value, String> {
    let path = settings_path().ok_or("no home folder")?;
    match std::fs::read_to_string(&path) {
        Ok(t) if t.trim().is_empty() => Ok(json!({})),
        Ok(t) => serde_json::from_str(&t)
            .map_err(|e| format!("{} is not valid JSON ({e}); left untouched", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Whether the hook is in Claude's global settings now.
pub fn installed_globally() -> bool {
    read_settings().is_ok_and(|s| is_installed(&s))
}

/// Rewrites the settings with `change`, after a one-time backup of the file
/// as it was before Relay first touched it.
fn edit_settings(change: fn(&mut Value)) -> Result<(), String> {
    let path = settings_path().ok_or("no home folder")?;
    let mut s = read_settings()?;
    if !s.is_object() {
        return Err(format!(
            "{} is not a JSON object; left untouched",
            path.display()
        ));
    }
    change(&mut s);
    // Dotfiles are often links: replace the file and not the link.
    let path = path.canonicalize().unwrap_or(path);
    let backup = path.with_extension("json.relay-backup");
    if path.exists() && !backup.exists() {
        std::fs::copy(&path, &backup).map_err(|e| format!("backup failed: {e}"))?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?;
    // Write beside it and rename, so Claude never reads a half-written file.
    let tmp = path.with_extension("json.relay-tmp");
    std::fs::write(&tmp, text + "\n").map_err(|e| e.to_string())?;
    // The file can hold keys: keep it as private as it was.
    if let Ok(m) = path.metadata() {
        std::fs::set_permissions(&tmp, m.permissions()).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

pub fn open(app: &mut App) {
    app.intro = IntroState {
        open: true,
        ..Default::default()
    };
}

struct Step {
    title: &'static str,
    lines: &'static [&'static str],
}

const STEPS: [Step; 3] = [
    Step {
        title: "Queue goals, Claude runs them one leg at a time",
        lines: &[
            "Each session keeps a queue of legs. Relay sends the next one to Claude as /goal and waits until it is met.",
            "After the last leg it sends /goal clear, so the session never waits forever.",
            "Milestones group legs into steps; a step's gate runs the project's check in the background once its legs are done.",
        ],
    },
    Step {
        title: "Why it works",
        lines: &[
            "Claude's own /goal evaluator decides when a leg is done, not Relay and not a second agent.",
            "Relay reads Claude's transcript, so it knows the moment a leg is met and hands over the next.",
            "Gates never hold the queue: a failure only adds one fix leg at the end.",
        ],
    },
    Step {
        title: "How to stack",
        lines: &[
            "Type in Claude's prompt while it works: the text joins the queue instead of interrupting.",
            "Or start a line with >> at any time. A pasted list becomes one leg per item.",
            "Turn on Auto-pass and Relay hands over each leg on its own.",
        ],
    },
];

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.intro.open {
        return;
    }
    let last = STEPS.len();
    let step = app.intro.step.min(last);
    let mut close = false;
    let mut next = None;
    let mut change: Option<fn(&mut Value)> = None;
    let installed = installed_globally();
    let modal = egui::Modal::new(egui::Id::unique("relay-intro"))
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(
                RichText::new(format!("Welcome to Relay · {} of {}", step + 1, last + 1))
                    .small()
                    .color(TEXT_2()),
            );
            ui.add_space(4.0);
            if let Some(s) = STEPS.get(step) {
                ui.label(
                    RichText::new(s.title)
                        .font(theme::title(17.0))
                        .color(TEXT()),
                );
                ui.add_space(8.0);
                for l in s.lines {
                    ui.label(RichText::new(format!("•  {l}")).color(TEXT()));
                    ui.add_space(2.0);
                }
            } else {
                setup(ui, installed, &app.intro.note, &mut change);
            }
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if step < last {
                    if ui.add(theme::primary_button("Next")).clicked() {
                        next = Some(step + 1);
                    }
                } else if ui.add(theme::primary_button("Done")).clicked() {
                    close = true;
                }
                if step > 0 && ui.button("Back").clicked() {
                    next = Some(step - 1);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if step < last && ui.button("Skip").clicked() {
                        close = true;
                    }
                });
            });
        });
    if let Some(f) = change {
        app.intro.note = Some(match edit_settings(f) {
            Ok(()) if installed_globally() => "Added to ~/.claude/settings.json.".into(),
            Ok(()) => "Removed from ~/.claude/settings.json.".into(),
            Err(e) => e,
        });
    }
    if let Some(n) = next {
        app.intro.step = n;
    }
    if close || modal.should_close() {
        app.intro.open = false;
        let r = app.store.set_setting(SEEN, "1");
        app.report(r);
    }
}

fn setup(
    ui: &mut egui::Ui,
    installed: bool,
    note: &Option<String>,
    change: &mut Option<fn(&mut Value)>,
) {
    ui.label(
        RichText::new("Stacking is already on")
            .font(theme::title(17.0))
            .color(TEXT()),
    );
    ui.add_space(8.0);
    for l in [
        "Every session you open in Relay comes with the stacking hook. There is nothing to set up.",
        "To turn it off, untick \"Stack prompts typed while Claude works\" in the ⋯ menu beside Projects.",
    ] {
        ui.label(RichText::new(format!("•  {l}")).color(TEXT()));
        ui.add_space(2.0);
    }
    // Earlier versions offered to copy the hook into Claude's global
    // settings; whoever did keeps a way to take it out.
    if installed {
        ui.add_space(10.0);
        ui.label(
            RichText::new("An older copy of the hook is in ~/.claude/settings.json; Relay no longer needs it.")
                .small()
                .color(TEXT_2()),
        );
        if ui.button("Remove it from Claude's settings").clicked() {
            *change = Some(remove);
        }
    }
    if let Some(n) = note {
        ui.add_space(6.0);
        ui.label(RichText::new(n).small().color(MUTED()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_keeps_other_hooks_and_remove_restores_them() {
        let original = json!({
            "model": "opus",
            "hooks": { "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "scan" }] }],
                       "Notification": [{ "hooks": [{ "type": "command", "command": "notify-send hi" }] }] }
        });
        let mut s = original.clone();
        install(&mut s);
        assert!(is_installed(&s));
        assert_eq!(s["hooks"]["Notification"].as_array().unwrap().len(), 2);
        install(&mut s);
        assert_eq!(
            s["hooks"]["UserPromptSubmit"].as_array().unwrap().len(),
            1,
            "installing twice adds nothing"
        );
        remove(&mut s);
        assert!(!is_installed(&s));
        assert_eq!(s, original);
    }

    #[test]
    fn install_into_empty_and_remove_leaves_no_hooks_key() {
        let mut s = json!({});
        install(&mut s);
        assert!(is_installed(&s));
        remove(&mut s);
        assert_eq!(s, json!({}));
    }

    #[test]
    fn the_bundled_plugin_runs_the_same_command() {
        let plugin: Value =
            serde_json::from_str(include_str!("../../plugin/relay/hooks/hooks.json")).unwrap();
        assert!(is_installed(&plugin));
    }
}
