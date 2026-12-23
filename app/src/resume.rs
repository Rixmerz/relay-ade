//! A folder's earlier Claude conversations. When a folder joins Relay, the
//! ones it already has are offered in a picker; the chosen ones become
//! sessions, and a click on one picks it up (`claude --resume`).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use eframe::egui::{self, RichText};

use crate::App;
use crate::theme::{self, TEXT, TEXT_2};

/// How many earlier conversations a folder brings in, newest first.
const MAX_SHOWN: usize = 8;
/// Lines read from a transcript looking for its title and first prompt.
const MAX_LINES: usize = 400;
/// Session names longer than this are cut with an ellipsis.
const NAME_MAX: usize = 40;

/// A conversation Claude saved for the folder.
pub struct Past {
    pub uuid: String,
    pub prompt: String,
    /// The title Claude gave the conversation, when it named one.
    pub title: Option<String>,
    /// When the transcript last changed.
    pub modified: SystemTime,
    /// Prompts the user typed in it.
    pub prompts: usize,
}

impl Past {
    /// The sidebar name: Claude's title, else the first prompt, cut short.
    pub fn name(&self) -> String {
        let full = self.title.as_deref().unwrap_or(&self.prompt);
        if full.chars().count() <= NAME_MAX {
            return full.to_string();
        }
        let cut: String = full.chars().take(NAME_MAX - 1).collect();
        format!("{}…", cut.trim_end())
    }

    /// "2 days ago · 14 prompts", to tell conversations apart in the picker.
    pub fn detail(&self, now: SystemTime) -> String {
        let age = now.duration_since(self.modified).unwrap_or_default();
        let plural = if self.prompts == 1 { "" } else { "s" };
        format!("{} · {} prompt{plural}", ago(age.as_secs()), self.prompts)
    }
}

/// A coarse age: "just now", "5 min ago", "3 h ago", "2 days ago".
pub fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        86_400..172_800 => "yesterday".into(),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// "Earlier conversations": the folder's past conversations offered as
/// sessions. Nothing is added or launched until the user picks.
pub(crate) struct Picker {
    route: i64,
    folder: String,
    past: Vec<Past>,
    chosen: Vec<bool>,
}

#[cfg(test)]
impl Picker {
    /// A picker with made-up conversations, for UI tests and renders.
    pub fn sample(route: i64) -> Self {
        let p = |uuid: &str, title: &str, prompt: &str| Past {
            uuid: uuid.into(),
            prompt: prompt.into(),
            title: Some(title.into()),
            modified: SystemTime::now() - std::time::Duration::from_secs(2 * 86_400),
            prompts: 14,
        };
        let past = vec![
            p(
                "u1",
                "Evaluación pendiente de María Eugenia",
                "revisa mi correo",
            ),
            p(
                "u2",
                "Revsa IoT Gabriel Riquelme",
                "revsa IoT gabriel riquelme",
            ),
            p(
                "u3",
                "Entregas de evaluaciones INACAP Ñuñoa",
                "las entregas",
            ),
        ];
        Self {
            route,
            folder: "2S".into(),
            chosen: vec![false; past.len()],
            past,
        }
    }
}

/// What to do when a folder has no earlier conversations to offer.
#[derive(Clone, Copy)]
pub(crate) enum IfNone {
    Nothing,
    NewSession,
    /// The user asked for them: say so.
    Say,
}

/// A folder whose conversations a thread is reading.
pub(crate) struct Looking {
    route: i64,
    dir: PathBuf,
    if_none: IfNone,
    found: std::sync::mpsc::Receiver<Vec<Past>>,
}

/// Offers the conversations found since the last frame.
pub(crate) fn take_found(app: &mut App, ctx: &egui::Context) {
    use std::sync::mpsc::TryRecvError;
    for l in std::mem::take(&mut app.ui_state.looking) {
        let past = match l.found.try_recv() {
            Err(TryRecvError::Empty) => {
                app.ui_state.looking.push(l);
                continue;
            }
            Ok(past) => past,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        if app.offer(l.route, &l.dir, past) {
            continue;
        }
        match l.if_none {
            IfNone::Nothing => {}
            IfNone::NewSession => app.new_claude_session(ctx, l.route),
            IfNone::Say => {
                app.error = Some("No other Claude conversations saved for this folder.".into());
            }
        }
    }
}

impl App {
    /// The conversations sessions of this folder already hold.
    fn held_ids(&self, route_id: i64) -> Vec<String> {
        self.store
            .sessions(route_id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| s.claude_id)
            .collect()
    }

    /// Reads the folder's earlier conversations on a thread, since they can
    /// be hundreds of megabytes, and offers them when done (`take_found`).
    pub(crate) fn look_for_past(
        &mut self,
        ctx: &egui::Context,
        route: i64,
        dir: &Path,
        if_none: IfNone,
    ) {
        let (tx, found) = std::sync::mpsc::channel();
        let (held, ctx, folder) = (self.held_ids(route), ctx.clone(), dir.to_path_buf());
        std::thread::spawn(move || {
            if tx.send(past_sessions(&folder, &held)).is_ok() {
                ctx.request_repaint();
            }
        });
        self.ui_state.looking.push(Looking {
            route,
            dir: dir.to_path_buf(),
            if_none,
            found,
        });
    }

    /// Opens the picker when the folder has earlier conversations not in
    /// Relay yet. Returns whether it opened.
    pub(crate) fn offer_past(&mut self, route_id: i64, dir: &Path) -> bool {
        let past = past_sessions(dir, &self.held_ids(route_id));
        self.offer(route_id, dir, past)
    }

    fn offer(&mut self, route_id: i64, dir: &Path, past: Vec<Past>) -> bool {
        if past.is_empty() {
            return false;
        }
        let folder = dir
            .file_name()
            .map_or_else(|| dir.to_string_lossy(), |n| n.to_string_lossy())
            .into_owned();
        self.ui_state.past = Some(Picker {
            route: route_id,
            folder,
            chosen: vec![false; past.len()],
            past,
        });
        true
    }

    /// The names of the conversations the open picker offers (for relay ctl).
    pub(crate) fn offered_past(&self) -> Vec<String> {
        self.ui_state
            .past
            .as_ref()
            .map(|p| p.past.iter().map(Past::name).collect())
            .unwrap_or_default()
    }

    /// Adds the picked conversations as sessions, in the order shown.
    pub(crate) fn add_picked(&mut self, route_id: i64, picked: &[&Past]) {
        for p in picked {
            let r = self.store.add_session(route_id, &p.name(), Some(&p.uuid));
            self.report(r);
        }
    }

    /// A fresh Claude session in the folder, launched at once.
    pub(crate) fn new_claude_session(&mut self, ctx: &egui::Context, route_id: i64) {
        let n = self.store.sessions(route_id).map_or(0, |v| v.len()) + 1;
        let uuid = uuid::Uuid::new_v4().to_string();
        let r = self
            .store
            .add_session(route_id, &format!("claude {n}"), Some(&uuid));
        if let Some(sid) = self.report(r) {
            self.open_session(ctx, sid);
        }
    }
}

/// The picker dialog: one checkbox per conversation, newest first. It has no
/// Enter shortcut, so the key that confirmed the folder cannot answer it.
pub fn picker(app: &mut App, ui: &mut egui::Ui) {
    let Some(p) = app.ui_state.past.as_mut() else {
        return;
    };
    let (mut add, mut fresh, mut close) = (false, false, false);
    let modal = egui::Modal::new(ui.scope_id().with("earlier"))
        .frame(theme::dialog_frame())
        .show(ui.ctx(), |ui| {
            ui.set_width(520.0);
            ui.label(
                RichText::new(format!("Earlier conversations in {}", p.folder))
                    .font(theme::title(17.0))
                    .color(TEXT()),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Claude worked here before. Tick the ones to keep as sessions; none launches until you click it.",
                )
                .color(TEXT_2()),
            );
            ui.add_space(12.0);
            let now = SystemTime::now();
            for (past, on) in p.past.iter().zip(p.chosen.iter_mut()) {
                ui.horizontal(|ui| {
                    theme::with_marks(ui, |ui| ui.checkbox(on, past.name()))
                        .on_hover_text(&past.prompt);
                    ui.label(RichText::new(past.detail(now)).color(TEXT_2()));
                });
            }
            ui.add_space(14.0);
            let n = p.chosen.iter().filter(|c| **c).count();
            ui.horizontal(|ui| {
                let label = match n {
                    0 | 1 => "Add conversation".to_string(),
                    n => format!("Add {n} conversations"),
                };
                add = ui
                    .add_enabled(n > 0, theme::primary_button(&label))
                    .clicked();
                fresh = ui.button("Start a new session").clicked();
                close = ui.button("Close").clicked();
            });
        });
    let Some(p) = app.ui_state.past.take() else {
        return;
    };
    if add {
        let picked: Vec<&Past> = p
            .past
            .iter()
            .zip(&p.chosen)
            .filter_map(|(past, on)| on.then_some(past))
            .collect();
        app.add_picked(p.route, &picked);
    } else if fresh {
        app.new_claude_session(ui.ctx(), p.route);
    } else if !(close || modal.should_close()) {
        app.ui_state.past = Some(p);
    }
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

/// The newest conversations of `dir`, without the `held` ones.
pub fn past_sessions(dir: &Path, held: &[String]) -> Vec<Past> {
    let Some(root) = project_dir(dir) else {
        return Vec::new();
    };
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
        .filter_map(|(modified, path)| {
            let uuid = path.file_stem()?.to_string_lossy().into_owned();
            if held.contains(&uuid) {
                return None;
            }
            let (prompt, title) = first_prompt(&path)?;
            Some(Past {
                uuid,
                prompt,
                title,
                modified,
                prompts: count_prompts(&path),
            })
        })
        .take(MAX_SHOWN)
        .collect()
}

/// The first thing the user typed, and Claude's title for the conversation
/// if it gave one; transcripts without a prompt (a session that was opened
/// and left) are not worth resuming.
fn first_prompt(path: &Path) -> Option<(String, Option<String>)> {
    let file = std::fs::File::open(path).ok()?;
    let (mut prompt, mut title) = (None, None);
    for line in BufReader::new(file)
        .lines()
        .take(MAX_LINES)
        .map_while(Result::ok)
    {
        if title.is_none() {
            title = title_of(&line);
        }
        if prompt.is_none() {
            prompt = prompt_of(&line).map(|(p, _)| p);
        }
        if prompt.is_some() && title.is_some() {
            break;
        }
    }
    Some((prompt?, title))
}

/// Prompts typed in a transcript. Only lines that look like user turns are
/// parsed, so a long transcript costs one pass of string search.
fn count_prompts(path: &Path) -> usize {
    let Ok(file) = std::fs::File::open(path) else {
        return 0;
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|l| l.contains("\"type\":\"user\""))
        .filter(|l| prompt_of(l).is_some())
        .count()
}

fn title_of(line: &str) -> Option<String> {
    if !line.contains("\"ai-title\"") {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let t = v["aiTitle"].as_str()?.trim();
    (v["type"] == "ai-title" && !t.is_empty()).then(|| t.to_string())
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
    fn a_conversation_is_named_by_its_title() {
        assert_eq!(
            title_of(r#"{"type":"ai-title","aiTitle":"Entregas INACAP","sessionId":"x"}"#)
                .as_deref(),
            Some("Entregas INACAP")
        );
        let p = |title: Option<&str>| Past {
            uuid: "u".into(),
            prompt: "revisa mi correo parece que maria eugenia nos comento de una evaluacion"
                .into(),
            title: title.map(Into::into),
            modified: SystemTime::UNIX_EPOCH,
            prompts: 1,
        };
        assert_eq!(p(Some("Entregas INACAP")).name(), "Entregas INACAP");
        assert_eq!(p(None).name(), "revisa mi correo parece que maria eugen…");
    }

    #[test]
    fn ages_read_coarsely() {
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(300), "5 min ago");
        assert_eq!(ago(7200), "2 h ago");
        assert_eq!(ago(90_000), "yesterday");
        assert_eq!(ago(3 * 86_400), "3 days ago");
    }

    #[test]
    fn slug_matches_claude() {
        let d = project_dir(Path::new("/home/a/My.Proj_x")).unwrap();
        assert!(d.ends_with("-home-a-My-Proj-x"));
    }
}
