//! A folder's earlier Claude conversations. When a folder joins Relay, the
//! ones it already has show up as sessions in the sidebar, so a click picks
//! one up (`claude --resume`) instead of starting from nothing.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::App;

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
}

impl App {
    /// Adds the folder's earlier conversations that no session of it holds
    /// yet, newest first. Returns how many were added.
    pub(crate) fn import_past(&mut self, route_id: i64, dir: &Path) -> usize {
        let held: Vec<String> = self
            .store
            .sessions(route_id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| s.claude_id)
            .collect();
        let mut added = 0;
        for p in past_sessions(dir) {
            if held.contains(&p.uuid) {
                continue;
            }
            let r = self.store.add_session(route_id, &p.name(), Some(&p.uuid));
            if self.report(r).is_some() {
                added += 1;
            }
        }
        added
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

pub fn past_sessions(dir: &Path) -> Vec<Past> {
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
        .filter_map(|(_, path)| {
            let uuid = path.file_stem()?.to_string_lossy().into_owned();
            let (prompt, title) = first_prompt(&path)?;
            Some(Past {
                uuid,
                prompt,
                title,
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
        };
        assert_eq!(p(Some("Entregas INACAP")).name(), "Entregas INACAP");
        assert_eq!(p(None).name(), "revisa mi correo parece que maria eugen…");
    }

    #[test]
    fn slug_matches_claude() {
        let d = project_dir(Path::new("/home/a/My.Proj_x")).unwrap();
        assert!(d.ends_with("-home-a-My-Proj-x"));
    }
}
