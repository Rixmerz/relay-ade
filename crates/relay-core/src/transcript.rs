//! Parses Claude Code transcript lines (JSONL) into the few events relay cares about.
//!
//! The transcript is the source of truth for goal completion: the `/goal` evaluator
//! writes a `goal_status` attachment ~2s after the `Stop` hook runs, so hook timing
//! alone cannot tell whether a goal was met.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptEvent {
    /// A prompt typed by the user (or by relay) was accepted.
    UserPrompt(String),
    ToolStart {
        id: String,
        name: String,
    },
    ToolEnd {
        id: String,
    },
    AssistantText(String),
    GoalStatus {
        met: bool,
        condition: String,
        reason: Option<String>,
    },
    GoalCleared,
    /// A local slash command (like `/goal clear`) printed its output. These
    /// run without a turn, so no `TurnEnd` follows.
    CommandDone,
    Interrupted,
    /// The turn is over and every Stop hook ran: the agent is idle.
    TurnEnd,
}

pub fn parse_line(line: &str) -> Vec<TranscriptEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    // Subagent lines live in their own files, but guard anyway.
    if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return Vec::new();
    }
    let mut out = Vec::new();
    match v.get("type").and_then(Value::as_str) {
        Some("attachment") => {
            let a = &v["attachment"];
            if a["type"] == "goal_status" {
                out.push(TranscriptEvent::GoalStatus {
                    met: a["met"].as_bool().unwrap_or(false),
                    condition: a["condition"].as_str().unwrap_or_default().to_string(),
                    reason: a["reason"].as_str().map(str::to_string),
                });
            }
        }
        Some("system") => match v["subtype"].as_str() {
            Some("stop_hook_summary") => out.push(TranscriptEvent::TurnEnd),
            // `/goal clear` sent while no goal runs is recorded here, not as a user line.
            Some("local_command") => {
                parse_user_string(v["content"].as_str().unwrap_or_default(), &mut out)
            }
            _ => {}
        },
        Some("assistant") => {
            for item in v["message"]["content"].as_array().into_iter().flatten() {
                match item["type"].as_str() {
                    Some("text") => {
                        let t = item["text"].as_str().unwrap_or_default().trim();
                        if !t.is_empty() {
                            out.push(TranscriptEvent::AssistantText(t.to_string()));
                        }
                    }
                    Some("tool_use") => out.push(TranscriptEvent::ToolStart {
                        id: item["id"].as_str().unwrap_or_default().to_string(),
                        name: item["name"].as_str().unwrap_or_default().to_string(),
                    }),
                    _ => {}
                }
            }
        }
        Some("user") => match &v["message"]["content"] {
            Value::String(s) => parse_user_string(s, &mut out),
            Value::Array(items) => {
                for item in items {
                    match item["type"].as_str() {
                        Some("tool_result") => out.push(TranscriptEvent::ToolEnd {
                            id: item["tool_use_id"].as_str().unwrap_or_default().to_string(),
                        }),
                        Some("text") => {
                            parse_user_string(item["text"].as_str().unwrap_or_default(), &mut out)
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        },
        _ => {}
    }
    out
}

fn parse_user_string(s: &str, out: &mut Vec<TranscriptEvent>) {
    if s.starts_with("[Request interrupted by user") {
        out.push(TranscriptEvent::Interrupted);
    } else if let Some(rest) = s.strip_prefix("<local-command-stdout>") {
        // "Goal set" starts a turn; any other output ends the command.
        if rest.starts_with("Goal cleared") {
            out.push(TranscriptEvent::GoalCleared);
        }
        if !rest.starts_with("Goal set") {
            out.push(TranscriptEvent::CommandDone);
        }
    } else if s.starts_with("<command-name>") {
        // Slash commands are recorded as markup; rebuild "/cmd args".
        let name = between(s, "<command-name>", "</command-name>").unwrap_or_default();
        let args = between(s, "<command-args>", "</command-args>").unwrap_or_default();
        let p = if args.is_empty() {
            name.to_string()
        } else {
            format!("{name} {args}")
        };
        out.push(TranscriptEvent::UserPrompt(p));
    } else if s.starts_with('<')
        || s.starts_with("Stop hook feedback:")
        || s.starts_with("A session-scoped Stop hook")
    {
        // Task notifications, hook feedback and other harness-injected text.
    } else {
        out.push(TranscriptEvent::UserPrompt(s.to_string()));
    }
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let start = s.find(a)? + a.len();
    let end = s[start..].find(b)? + start;
    Some(s[start..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptEvent as E;

    #[test]
    fn goal_status_met() {
        let l = r#"{"type":"attachment","attachment":{"type":"goal_status","met":true,"condition":"do x","reason":"did x"}}"#;
        assert_eq!(
            parse_line(l),
            vec![E::GoalStatus {
                met: true,
                condition: "do x".into(),
                reason: Some("did x".into())
            }]
        );
    }

    #[test]
    fn tool_lifecycle_and_text() {
        let a = r#"{"type":"assistant","message":{"content":[{"type":"thinking"},{"type":"text","text":" hi "},{"type":"tool_use","id":"t1","name":"Bash"}]}}"#;
        assert_eq!(
            parse_line(a),
            vec![
                E::AssistantText("hi".into()),
                E::ToolStart {
                    id: "t1".into(),
                    name: "Bash".into()
                }
            ]
        );
        let u =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1"}]}}"#;
        assert_eq!(parse_line(u), vec![E::ToolEnd { id: "t1".into() }]);
    }

    #[test]
    fn slash_command_and_interrupt_and_turn_end() {
        let c = r#"{"type":"user","message":{"content":"<command-name>/goal</command-name>\n<command-message>goal</command-message>\n<command-args>ship it</command-args>"}}"#;
        assert_eq!(parse_line(c), vec![E::UserPrompt("/goal ship it".into())]);
        let i = r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        assert_eq!(parse_line(i), vec![E::Interrupted]);
        let s = r#"{"type":"system","subtype":"stop_hook_summary"}"#;
        assert_eq!(parse_line(s), vec![E::TurnEnd]);
        let g = r#"{"type":"user","message":{"content":"<local-command-stdout>Goal cleared: x</local-command-stdout>"}}"#;
        assert_eq!(parse_line(g), vec![E::GoalCleared, E::CommandDone]);
    }

    #[test]
    fn ignores_harness_text_and_garbage() {
        assert!(parse_line("not json").is_empty());
        let f = r#"{"type":"user","message":{"content":"Stop hook feedback: [x]: no"}}"#;
        assert!(parse_line(f).is_empty());
        let side = r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"x"}]}}"#;
        assert!(parse_line(side).is_empty());
    }
}
