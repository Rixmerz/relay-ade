//! "Resume a conversation?": before a session's first launch, lists the Claude
//! conversations already saved for its folder so one can be picked up.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use eframe::egui::{self, RichText};

use crate::App;
use crate::theme::{self, MUTED, TEXT, TEXT_2};

/// How many past conversations the dialog offers, newest first.
const MAX_SHOWN: usize = 8;
/// Lines read from a transcript looking for its first prompt.
const MAX_LINES: usize = 400;

/// A conversation Claude saved for the folder.
pub struct Past {
    pub uuid: String,
    pub prompt: String,
    pub age: Duration,
}

pub fn asked_key(session_id: i64) -> String {
    format!("resume_asked:{session_id}")
}

/// Claude keeps a folder's transcripts under `~/.claude/projects/<slug>`,
/// where the slug is the absolute path with every other character made `-`.
fn project_dir(dir: &Path) -> Option<PathBuf> {
    let slug: String = dir
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(dirs::home_dir()?.join(".claude/projects").join(slug))
}

pub fn past_sessions(dir: &Path, skip: Option<&str>) -> Vec<Past> {
    let Some(root) = project_dir(dir) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    let mut found: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found
        .into_iter()
        .filter_map(|(when, path)| {
            let uuid = path.file_stem()?.to_string_lossy().into_owned();
            if Some(uuid.as_str()) == skip {
                return None;
            }
            let prompt = first_prompt(&path)?;
            let age = now.duration_since(when).unwrap_or_default();
            Some(Past { uuid, prompt, age })
        })
        .take(MAX_SHOWN)
        .collect()
}

/// The first thing the user typed; transcripts without one (a session that was
/// opened and left) are not worth resuming.
fn first_prompt(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    BufReader::new(file)
        .lines()
        .take(MAX_LINES)
        .map_while(Result::ok)
        .find_map(|line| prompt_of(&line))
}

fn prompt_of(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v["type"] != "user" || v["isMeta"] == true {
        return None;
    }
    let content = &v["message"]["content"];
    let text = content.as_str().map(str::to_owned).or_else(|| {
        content
            .as_array()?
            .iter()
            .find_map(|b| (b["type"] == "text").then(|| b["text"].as_str())?)
            .map(str::to_owned)
    })?;
    // Slash commands and hook output arrive wrapped in tags.
    let text = text.trim();
    (!text.is_empty() && !text.starts_with('<'))
        .then(|| text.lines().next().unwrap_or(text).to_owned())
}

fn ago(d: Duration) -> String {
    let m = d.as_secs() / 60;
    match m {
        0 => "just now".into(),
        1..60 => format!("{m} min ago"),
        60..1440 => format!("{} h ago", m / 60),
        _ => format!("{} d ago", m / 1440),
    }
}

pub fn dialog(app: &mut App, ui: &mut egui::Ui) {
    let Some((sid, past)) = &app.ui_state.resume else {
        return;
    };
    let sid = *sid;
    let mut picked: Option<Option<String>> = None;
    let mut cancel = false;
    let modal = egui::Modal::new(ui.scope_id().with("resume")).show(ui.ctx(), |ui| {
        ui.set_width(520.0);
        ui.label(
            RichText::new("Resume a conversation?")
                .font(theme::title(16.0))
                .color(TEXT()),
        );
        ui.label(RichText::new("Claude already has conversations in this folder.").color(TEXT_2()));
        ui.add_space(10.0);
        for p in past {
            let line = format!("{}  ·  {}", p.prompt, ago(p.age));
            let b = egui::Button::new(RichText::new(line).color(TEXT()))
                .truncate()
                .min_size(egui::vec2(ui.available_width(), 32.0));
            if ui.add(b).on_hover_text(&p.prompt).clicked() {
                picked = Some(Some(p.uuid.clone()));
            }
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui
                .add(theme::primary_button("Start a new conversation"))
                .clicked()
            {
                picked = Some(None);
            }
            cancel = ui.button("Cancel").clicked();
        });
        ui.label(
            RichText::new("Asked once per session.")
                .small()
                .color(MUTED()),
        );
    });
    if cancel || modal.should_close() {
        app.ui_state.resume = None;
        return;
    }
    let Some(choice) = picked else {
        return;
    };
    app.ui_state.resume = None;
    if let Some(uuid) = choice {
        let r = app.store.set_claude_id(sid, &uuid);
        if app.report(r).is_none() {
            return;
        }
    }
    let r = app.store.set_setting(&asked_key(sid), "1");
    app.report(r);
    app.open_session(ui.ctx(), sid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_skips_meta_and_tagged_lines() {
        assert_eq!(
            prompt_of(r#"{"type":"user","isMeta":true,"message":{"content":"x"}}"#),
            None
        );
        assert_eq!(
            prompt_of(
                r#"{"type":"user","message":{"content":"<command-name>/goal</command-name>"}}"#
            ),
            None
        );
        assert_eq!(
            prompt_of(r#"{"type":"user","message":{"content":[{"type":"text","text":"fix login\nmore"}]}}"#).as_deref(),
            Some("fix login")
        );
        assert_eq!(
            prompt_of(r#"{"type":"assistant","message":{"content":"hi"}}"#),
            None
        );
    }

    #[test]
    fn slug_matches_claude() {
        let d = project_dir(Path::new("/home/a/My.Proj_x")).unwrap();
        assert!(d.ends_with("-home-a-My-Proj-x"));
    }
}
