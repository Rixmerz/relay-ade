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
    pub branch: Option<String>,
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
            let (prompt, branch) = first_prompt(&path)?;
            let age = now.duration_since(when).unwrap_or_default();
            Some(Past {
                uuid,
                prompt,
                branch,
                age,
            })
        })
        .take(MAX_SHOWN)
        .collect()
}

/// The first thing the user typed; transcripts without one (a session that was
/// opened and left) are not worth resuming.
fn first_prompt(path: &Path) -> Option<(String, Option<String>)> {
    let file = std::fs::File::open(path).ok()?;
    BufReader::new(file)
        .lines()
        .take(MAX_LINES)
        .map_while(Result::ok)
        .find_map(|line| prompt_of(&line))
}

fn prompt_of(line: &str) -> Option<(String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let branch = v["gitBranch"]
        .as_str()
        .filter(|b| !b.is_empty() && *b != "HEAD")
        .map(str::to_owned);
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
    clean(&text).map(|t| (t, branch))
}

/// The prompt's first readable line. Slash commands and hook output arrive
/// wrapped in tags, plugin notices are not something the user typed, and
/// pasted-image markers say nothing about the conversation.
fn clean(text: &str) -> Option<String> {
    let text = text.trim();
    if text.starts_with('<') || text.contains("plugin sent a message") {
        return None;
    }
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("[Image #") {
        out.push_str(&rest[..i]);
        rest = rest[i..].find(']').map_or("", |j| &rest[i + j + 1..]);
    }
    out.push_str(rest);
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!out.is_empty()).then_some(out)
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

/// Under a minute since Claude last wrote it: probably open in a terminal now.
const ACTIVE: Duration = Duration::from_secs(60);

/// One conversation as a two-line row: the prompt, then age and branch.
fn row(ui: &mut egui::Ui, p: &Past) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 48.0), egui::Sense::click());
    let resp = resp.on_hover_text(&p.prompt);
    let fill = if resp.hovered() || resp.has_focus() {
        theme::SELECTED()
    } else {
        theme::SURFACE()
    };
    let painter = ui.painter();
    painter.rect_filled(rect, theme::R_CONTROL, fill);
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            theme::R_CONTROL,
            egui::Stroke::new(1.0, theme::BATON()),
            egui::StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(egui::vec2(12.0, 7.0));
    let title = ui.fonts_mut(|f| {
        f.layout(
            p.prompt.clone(),
            egui::FontId::proportional(14.0),
            TEXT(),
            f32::INFINITY,
        )
    });
    let title = elide(ui, &p.prompt, inner.width(), title);
    painter.galley(inner.left_top(), title, TEXT());
    let active = p.age < ACTIVE;
    let mut meta = if active {
        "active now".to_string()
    } else {
        ago(p.age)
    };
    if let Some(b) = &p.branch {
        meta.push_str(&format!("  ·  {b}"));
    }
    let color = if active { theme::BATON() } else { MUTED() };
    painter.text(
        inner.left_bottom(),
        egui::Align2::LEFT_BOTTOM,
        meta,
        egui::FontId::proportional(12.0),
        color,
    );
    resp
}

/// Cuts a title that does not fit, ending it with an ellipsis.
fn elide(
    ui: &egui::Ui,
    text: &str,
    width: f32,
    full: std::sync::Arc<egui::Galley>,
) -> std::sync::Arc<egui::Galley> {
    if full.size().x <= width {
        return full;
    }
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(egui::FontId::proportional(14.0), TEXT()),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    ui.fonts_mut(|f| f.layout_job(job))
}

pub fn dialog(app: &mut App, ui: &mut egui::Ui) {
    let Some((sid, past)) = &app.ui_state.resume else {
        return;
    };
    let sid = *sid;
    let mut picked: Option<Option<String>> = None;
    let mut cancel = false;
    let modal = egui::Modal::new(ui.scope_id().with("resume"))
        .frame(theme::dialog_frame())
        .show(ui.ctx(), |ui| {
            ui.set_width(520.0);
            ui.label(RichText::new("Resume a conversation?").font(theme::title(17.0)).color(TEXT()));
            ui.add_space(2.0);
            ui.label(RichText::new("Claude has worked in this folder before. Pick one to continue it.").color(TEXT_2()));
            ui.add_space(14.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            for p in past {
                if row(ui, p).clicked() {
                    picked = Some(Some(p.uuid.clone()));
                }
            }
            if past.iter().any(|p| p.age < ACTIVE) {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("\u{26A0} \"active now\" is likely open in another terminal; resuming it twice mixes both.")
                        .small()
                        .color(TEXT_2()),
                );
            }
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if ui.add(theme::primary_button("Start new")).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    picked = Some(None);
                }
                cancel = ui.button("Not now").clicked();
            });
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

/// Shows the dialog with made-up conversations, for the render test.
#[cfg(test)]
pub fn sample(sid: i64) -> (i64, Vec<Past>) {
    let p = |prompt: &str, branch: Option<&str>, secs| Past {
        uuid: prompt.into(),
        prompt: prompt.into(),
        branch: branch.map(Into::into),
        age: Duration::from_secs(secs),
    };
    (
        sid,
        vec![
            p(
                "fix the login redirect after the session expires",
                Some("main"),
                20,
            ),
            p(
                "add a dark theme toggle to settings, keep the current tokens and make sure both modes pass contrast",
                Some("feature/theme"),
                7200,
            ),
            p("clone the pascal repo from gh", None, 12 * 86400),
        ],
    )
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
            prompt_of(
                r#"{"type":"user","gitBranch":"main","message":{"content":[{"type":"text","text":"fix login\nmore"}]}}"#
            ),
            Some(("fix login".into(), Some("main".into())))
        );
        assert_eq!(clean("The locks plugin sent a message: x"), None);
        assert_eq!(
            clean("see [Image #1] and [Image #2] now").as_deref(),
            Some("see and now")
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
