//! A session's recent conversation, short enough for a small model to read:
//! what the user asked and what Claude answered at the end of each turn,
//! without tool calls or the text in between.

use crate::transcript::{TranscriptEvent, parse_line};
use serde_json::Value;

const MAX_PROMPT: usize = 500;
const MAX_ANSWER: usize = 1200;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// When, as the transcript writes it: UTC, ISO 8601.
    pub at: String,
    pub user: bool,
    pub text: String,
}

/// `text` cut to `max` characters, with a mark when something is missing.
pub fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", text[..i].trim_end()),
        None => text.to_string(),
    }
}

/// The entries of `lines` since `since` (same format as [`Entry::at`]), the
/// newest that fit in `max` characters, oldest first.
pub fn recent<'a>(lines: impl Iterator<Item = &'a str>, since: &str, max: usize) -> Vec<Entry> {
    let mut all: Vec<Entry> = Vec::new();
    // The turn's latest text; the next prompt, or the end, makes it the answer.
    let mut last: Option<Entry> = None;
    for line in lines {
        let events = parse_line(line);
        if events.is_empty() {
            continue;
        }
        let at = serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|v| v["timestamp"].as_str().map(str::to_owned))
            .unwrap_or_default();
        if at.as_str() < since {
            continue;
        }
        for ev in events {
            match ev {
                TranscriptEvent::UserPrompt(p) if is_said(&p) => {
                    all.extend(last.take());
                    all.push(Entry {
                        at: at.clone(),
                        user: true,
                        text: clip(&p, MAX_PROMPT),
                    });
                }
                TranscriptEvent::AssistantText(t) => {
                    last = Some(Entry {
                        at: at.clone(),
                        user: false,
                        text: clip(&t, MAX_ANSWER),
                    });
                }
                _ => {}
            }
        }
    }
    all.extend(last);
    let mut room = max;
    let fits = all
        .iter()
        .rev()
        .take_while(|e| {
            let n = e.text.chars().count();
            let ok = n <= room;
            room = room.saturating_sub(n);
            ok
        })
        .count();
    all.split_off(all.len() - fits)
}

/// Whether a prompt says something about the work: a `/goal` does, other
/// commands (`/clear`, `/model`) and Claude's echo of a goal do not.
fn is_said(prompt: &str) -> bool {
    let p = prompt.trim();
    if p.is_empty() || p == "/goal clear" || p.starts_with("Goal set: ") {
        return false;
    }
    !p.starts_with('/') || p.starts_with("/goal ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(at: &str, text: &str) -> String {
        serde_json::json!({"type": "user", "timestamp": at, "message": {"content": text}})
            .to_string()
    }

    fn claude(at: &str, text: &str) -> String {
        serde_json::json!({"type": "assistant", "timestamp": at,
            "message": {"content": [{"type": "text", "text": text}]}})
        .to_string()
    }

    fn texts(lines: &[String], since: &str, max: usize) -> Vec<String> {
        recent(lines.iter().map(String::as_str), since, max)
            .into_iter()
            .map(|e| format!("{}{}", if e.user { "U:" } else { "C:" }, e.text))
            .collect()
    }

    #[test]
    fn keeps_the_prompts_and_the_last_text_of_each_turn() {
        let lines = [
            user("2026-01-01T10:00:00.000Z", "yesterday"),
            user("2026-01-02T10:00:00.000Z", "fix the login"),
            claude("2026-01-02T10:01:00.000Z", "Looking."),
            claude("2026-01-02T10:02:00.000Z", "Fixed, PR #4."),
            user(
                "2026-01-02T10:03:00.000Z",
                "<system-reminder>x</system-reminder>",
            ),
            "not json".to_string(),
            user("2026-01-02T10:04:00.000Z", "deploy it"),
            claude("2026-01-02T10:05:00.000Z", "Waiting for QA."),
        ];
        assert_eq!(
            texts(&lines, "2026-01-02", 10_000),
            [
                "U:fix the login",
                "C:Fixed, PR #4.",
                "U:deploy it",
                "C:Waiting for QA."
            ]
        );
        // The newest win when there is no room for all.
        assert_eq!(texts(&lines, "", 26), ["U:deploy it", "C:Waiting for QA."]);
        assert!(texts(&lines, "2027", 100).is_empty());
    }

    #[test]
    fn commands_are_left_out_but_goals_stay() {
        let lines = [
            "/clear",
            "/goal ship it",
            "/goal clear",
            "Goal set: ship it",
        ]
        .map(|t| user("2026-01-02T10:00:00.000Z", t));
        assert_eq!(texts(&lines, "", 1000), ["U:/goal ship it"]);
    }

    #[test]
    fn clips_by_characters() {
        assert_eq!(clip("  mañana  ", 6), "mañana");
        assert_eq!(clip("mañana es", 3), "mañ…");
    }
}
