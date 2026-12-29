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
    /// Claude Code put a prompt typed mid-turn in its own queue. Claude reads
    /// it at its next step, which can be minutes away; `UserPrompt` follows.
    PromptQueued(String),
    ToolStart {
        id: String,
        name: String,
        /// What the tool works on: a file, a command's description, a pattern.
        detail: Option<String>,
    },
    /// Token usage of one API message. A message spans several lines that
    /// repeat it, so `message_id` lets the reader count it once.
    Usage {
        message_id: String,
        output: u64,
        /// Input plus cache tokens: the context the call carried.
        context: u64,
    },
    /// Claude stopped because a usage limit was hit; the text it showed.
    RateLimited(String),
    ToolEnd {
        id: String,
    },
    AssistantText(String),
    GoalStatus {
        met: bool,
        condition: String,
        reason: Option<String>,
    },
    /// A command that reached Claude inside a paste, where it is plain text:
    /// Claude reads it as a prompt and no command runs.
    PastedCommand(String),
    /// Claude Code took a `/goal`. Not a verdict: no turn ran on it yet.
    GoalSet(String),
    GoalCleared,
    /// Claude Code finished compacting the conversation (`/compact` or on its
    /// own); the context the next call carries, when the transcript says.
    Compacted(Option<u64>),
    /// A local slash command (like `/goal clear`) printed its output. These
    /// run without a turn, so no `TurnEnd` follows.
    CommandDone,
    Interrupted,
    /// A Stop hook answered that the work must go on (an unmet `/goal`, a
    /// check that failed): the `TurnEnd` that follows ends nothing.
    StopBlocked,
    /// The Stop hooks ran. The agent is idle, unless one of them blocked.
    TurnEnd,
    /// Claude Code logged how long the turn took: it is over for good, also
    /// when it gave up on a Stop hook that kept blocking.
    TurnClosed,
    /// A background task finished and Claude starts a turn about it by itself.
    Woken,
    /// Claude left a command or an agent running in the background.
    BackgroundStarted,
}

/// Where a conversation goes on: Claude Code closes a transcript with this
/// when it moves the session to the background, and writes to another one.
#[derive(Debug, PartialEq)]
pub struct Continued {
    pub id: String,
    /// When it moved. The new transcript starts with a copy of what came before.
    pub at: String,
}

pub fn continued_in(line: &str) -> Option<Continued> {
    // Most lines are long and are not this one: spare them a second parse.
    if !line.contains("\"continued-in\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "continued-in" {
        return None;
    }
    Some(Continued {
        id: v["continuedInSessionId"].as_str()?.to_string(),
        at: v["timestamp"].as_str()?.to_string(),
    })
}

/// Whether a line was written at `at` or later. Claude Code writes every time
/// in UTC with the same digits, so they compare as text.
pub fn is_since(line: &str, at: &str) -> bool {
    serde_json::from_str::<Value>(line)
        .is_ok_and(|v| v["timestamp"].as_str().is_some_and(|t| t >= at))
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
                let met = a["met"].as_bool().unwrap_or(false);
                let condition = a["condition"].as_str().unwrap_or_default().to_string();
                // A sentinel marks a goal being set (`met: false`) or cleared
                // (`met: true`). Only the evaluator's verdicts have a reason.
                match (a["sentinel"].as_bool() == Some(true), met) {
                    (true, false) => out.push(TranscriptEvent::GoalSet(condition)),
                    // The command's own "Goal cleared" follows.
                    (true, true) => {}
                    (false, _) => out.push(TranscriptEvent::GoalStatus {
                        met,
                        condition,
                        reason: a["reason"].as_str().map(str::to_string),
                    }),
                }
            }
            // A prompt typed while Claude worked and taken into the running
            // turn is recorded here, not as a user line.
            if a["type"] == "queued_command"
                && a["commandMode"] == "prompt"
                && let Some(p) = a["prompt"].as_str()
            {
                out.push(prompt_event(p));
            }
        }
        Some("queue-operation") if v["operation"] == "enqueue" => {
            // Task notifications and agent messages queue here too, in a tag.
            let p = without_paste_tags(v["content"].as_str().unwrap_or_default());
            if !p.is_empty() && !is_harness_text(&p) {
                out.push(TranscriptEvent::PromptQueued(p));
            }
        }
        Some("system") => match v["subtype"].as_str() {
            Some("stop_hook_summary") => out.push(TranscriptEvent::TurnEnd),
            Some("turn_duration") => out.push(TranscriptEvent::TurnClosed),
            Some("compact_boundary") => out.push(TranscriptEvent::Compacted(
                v["compactMetadata"]["postTokens"].as_u64(),
            )),
            // `/goal clear` sent while no goal runs is recorded here, not as a user line.
            Some("local_command") => {
                parse_user_string(v["content"].as_str().unwrap_or_default(), &mut out)
            }
            _ => {}
        },
        Some("assistant") => {
            parse_usage(&v, &mut out);
            let api_error = v["isApiErrorMessage"].as_bool() == Some(true);
            for item in v["message"]["content"].as_array().into_iter().flatten() {
                match item["type"].as_str() {
                    Some("text") => {
                        let t = item["text"].as_str().unwrap_or_default().trim();
                        if api_error && is_limit_message(t) {
                            out.push(TranscriptEvent::RateLimited(t.to_string()));
                        } else if !t.is_empty() {
                            out.push(TranscriptEvent::AssistantText(t.to_string()));
                        }
                    }
                    Some("tool_use") => {
                        out.push(TranscriptEvent::ToolStart {
                            id: item["id"].as_str().unwrap_or_default().to_string(),
                            name: item["name"].as_str().unwrap_or_default().to_string(),
                            detail: tool_detail(&item["input"]),
                        });
                        if item["input"]["run_in_background"].as_bool() == Some(true) {
                            out.push(TranscriptEvent::BackgroundStarted);
                        }
                    }
                    _ => {}
                }
            }
        }
        // The summary a compaction leaves reads as a user line; nobody typed it.
        Some("user") if v["isCompactSummary"].as_bool() == Some(true) => {}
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

fn parse_usage(v: &Value, out: &mut Vec<TranscriptEvent>) {
    let m = &v["message"];
    let u = &m["usage"];
    let (Some(id), Some(output)) = (m["id"].as_str(), u["output_tokens"].as_u64()) else {
        return;
    };
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    out.push(TranscriptEvent::Usage {
        message_id: id.to_string(),
        output,
        context: n("input_tokens")
            + n("cache_creation_input_tokens")
            + n("cache_read_input_tokens"),
    });
}

fn is_limit_message(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    t.contains("limit") && (t.contains("usage") || t.contains("reset") || t.contains("hit your"))
}

/// The most telling input field of a tool call: a file's whole path, or the
/// first line of anything else, cut short.
fn tool_detail(input: &Value) -> Option<String> {
    let file = ["file_path", "notebook_path"]
        .iter()
        .find_map(|k| input[*k].as_str())
        .map(str::trim)
        .filter(|p| !p.is_empty());
    if let Some(path) = file {
        return Some(path.to_string());
    }
    let raw = ["description", "pattern", "url", "command"]
        .iter()
        .find_map(|k| input[*k].as_str())?;
    let line = raw.lines().next().unwrap_or_default().trim();
    if line.is_empty() {
        return None;
    }
    Some(match line.char_indices().nth(80) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_string(),
    })
}

/// When a usage limit resets, as its message says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reset {
    /// Month and day, which weekly limits name; `None` is the next time the
    /// clock shows `minute`.
    pub date: Option<(u8, u8)>,
    /// Minute of the day.
    pub minute: u32,
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// The reset time in a usage limit message, such as "resets 3pm", "reset at
/// 15:00" or "resets Oct 6, 3:30pm". `None` when it names no time.
pub fn parse_reset(msg: &str) -> Option<Reset> {
    let lower = msg.to_ascii_lowercase();
    let after = &lower[lower.find("reset")?..];
    let mut words = after
        .split(|c: char| c.is_whitespace() || ",()".contains(c))
        .filter(|w| !w.is_empty())
        .skip(1)
        .peekable();
    let mut date = None;
    while let Some(w) = words.next() {
        let month = w
            .get(..3)
            .and_then(|m| MONTHS.iter().position(|n| *n == m))
            .filter(|_| w.chars().all(|c| c.is_ascii_alphabetic()));
        if let Some(month) = month {
            let day = words
                .next()?
                .trim_end_matches(|c: char| !c.is_ascii_digit())
                .parse()
                .ok()?;
            date = Some((u8::try_from(month + 1).ok()?, day));
        } else if w.starts_with(|c: char| c.is_ascii_digit()) {
            // "3 pm" and "3pm" are both written.
            let half = words.peek().copied().unwrap_or_default();
            return Some(Reset {
                date,
                minute: minute_of(w, half)?,
            });
        }
    }
    None
}

/// The minute of the day of "3pm", "3:30pm", "15:00", or "3" before "pm".
fn minute_of(clock: &str, next: &str) -> Option<u32> {
    let end = clock
        .find(|c: char| !(c.is_ascii_digit() || c == ':'))
        .unwrap_or(clock.len());
    let (time, half) = clock.split_at(end);
    let half = if half.is_empty() { next } else { half };
    let mut parts = time.split(':');
    let mut hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next().map_or(Some(0), |m| m.parse().ok())?;
    if half.starts_with("pm") && hour < 12 {
        hour += 12;
    } else if half.starts_with("am") && hour == 12 {
        hour = 0;
    }
    (hour <= 23 && minute <= 59).then_some(hour * 60 + minute)
}

/// Minutes from `now` (minute of the local day) until the clock shows
/// `minute` again, plus one of margin.
pub fn minutes_until(minute: u32, now: u32) -> u32 {
    (minute + 1440 - now % 1440) % 1440 + 1
}

/// The prompt as it was sent: Claude Code wraps a long paste in
/// `<pasted_content id="..">` lines, in the transcript and in hook payloads.
pub fn without_paste_tags(prompt: &str) -> String {
    if !prompt.contains("<pasted_content id=") {
        return prompt.to_string();
    }
    let is_tag = |l: &str| {
        let l = l.trim();
        (l.starts_with("<pasted_content id=") || l.starts_with("</pasted_content id="))
            && l.ends_with('>')
    };
    let kept: Vec<&str> = prompt.lines().filter(|l| !is_tag(l)).collect();
    kept.join("\n").trim().to_string()
}

fn prompt_event(raw: &str) -> TranscriptEvent {
    let text = without_paste_tags(raw);
    if raw.trim_start().starts_with("<pasted_content id=") && text.starts_with('/') {
        TranscriptEvent::PastedCommand(text)
    } else {
        TranscriptEvent::UserPrompt(text)
    }
}

fn parse_user_string(s: &str, out: &mut Vec<TranscriptEvent>) {
    let raw = s;
    let s = without_paste_tags(s);
    let s = s.as_str();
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
    } else if s.starts_with("<local-command-stderr>") {
        // A failed command (such as "Error during compaction") is over too.
        out.push(TranscriptEvent::CommandDone);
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
    } else if s.starts_with("Stop hook feedback:") {
        out.push(TranscriptEvent::StopBlocked);
    } else if s.starts_with("<task-notification>") {
        out.push(TranscriptEvent::Woken);
    } else if is_harness_text(s) || s.starts_with("A session-scoped Stop hook") {
        // Task notifications, hook feedback and other harness-injected text.
    } else {
        out.push(prompt_event(raw));
    }
}

/// Text Claude Code or a plugin put in the conversation, inside a tag such as
/// `<system-reminder>`. A prompt may well start with `<div>` or `<3`.
fn is_harness_text(s: &str) -> bool {
    if s.starts_with("[hk] ") {
        return true;
    }
    let Some(rest) = s.strip_prefix('<') else {
        return false;
    };
    let name = rest
        .find(|c: char| !(c.is_ascii_lowercase() || c == '-'))
        .map_or(rest, |end| &rest[..end]);
    (name.contains('-') || name == "wake") && rest[name.len()..].starts_with(['>', ' '])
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
                    name: "Bash".into(),
                    detail: None,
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
    fn usage_tool_detail_and_limit() {
        let a = r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":2,"cache_creation_input_tokens":10,"cache_read_input_tokens":100,"output_tokens":7},"content":[{"type":"tool_use","id":"t","name":"Edit","input":{"file_path":"/a/b.rs","old_string":"x"}}]}}"#;
        assert_eq!(
            parse_line(a),
            vec![
                E::Usage {
                    message_id: "m1".into(),
                    output: 7,
                    context: 112
                },
                E::ToolStart {
                    id: "t".into(),
                    name: "Edit".into(),
                    detail: Some("/a/b.rs".into())
                }
            ]
        );
        let l = r#"{"type":"assistant","isApiErrorMessage":true,"message":{"content":[{"type":"text","text":"You've hit your limit · resets 3pm"}]}}"#;
        assert_eq!(
            parse_line(l),
            vec![E::RateLimited("You've hit your limit · resets 3pm".into())]
        );
    }

    #[test]
    fn reset_time_in_limit_messages() {
        let at = |h: u32, m: u32| h * 60 + m;
        let clock = |minute| Some(Reset { date: None, minute });
        let cases = [
            ("You've hit your limit · resets 3pm", clock(at(15, 0))),
            ("resets 3:30pm (America/Santiago)", clock(at(15, 30))),
            ("limit reached, reset at 15:00", clock(at(15, 0))),
            ("resets 3 pm", clock(at(15, 0))),
            ("resets 12am", clock(0)),
            ("usage limit reached", None),
            ("resets 99pm", None),
        ];
        for (msg, want) in cases {
            assert_eq!(parse_reset(msg), want, "{msg}");
        }
        // Weekly limits name the day; "Oct 6" is not six o'clock.
        for msg in ["resets Oct 6, 3pm (UTC)", "resets October 6 at 15:00"] {
            let want = Reset {
                date: Some((10, 6)),
                minute: at(15, 0),
            };
            assert_eq!(parse_reset(msg), Some(want), "{msg}");
        }
        assert_eq!(minutes_until(at(15, 0), at(14, 0)), 61);
        assert_eq!(minutes_until(at(15, 0), at(16, 0)), 23 * 60 + 1);
        assert_eq!(minutes_until(0, at(23, 0)), 61);
    }

    #[test]
    fn a_command_inside_a_paste_is_not_a_command() {
        let text = "\n<pasted_content id=\"1\">\n/goal long\n</pasted_content id=\"1\">\n";
        let line = serde_json::json!({"type":"user","message":{"content":text}}).to_string();
        assert_eq!(
            parse_line(&line),
            [TranscriptEvent::PastedCommand("/goal long".into())]
        );
    }

    #[test]
    fn a_prompt_may_start_with_a_tag_of_its_own() {
        let ask = |t: &str| {
            parse_line(&serde_json::json!({"type":"user","message":{"content":t}}).to_string())
        };
        for t in ["<div> does not close", "<3 this, ship it", "<"] {
            assert_eq!(ask(t), [TranscriptEvent::UserPrompt(t.into())]);
        }
        for t in ["<system-reminder>x", "<agent-message from=\"a\">x"] {
            assert!(ask(t).is_empty(), "{t}");
        }
    }

    #[test]
    fn ignores_harness_text_and_garbage() {
        assert!(parse_line("not json").is_empty());
        let f = r#"{"type":"user","message":{"content":"Stop hook feedback: [x]: no"}}"#;
        assert_eq!(parse_line(f), [TranscriptEvent::StopBlocked], "no prompt");
        let side = r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"x"}]}}"#;
        assert!(parse_line(side).is_empty());
    }

    #[test]
    fn a_prompt_claude_queued_is_reported_and_a_notification_is_not() {
        let q = r#"{"type":"queue-operation","operation":"enqueue","content":"fix the footer"}"#;
        assert_eq!(
            parse_line(q),
            vec![TranscriptEvent::PromptQueued("fix the footer".into())]
        );
        for other in [
            r#"{"type":"queue-operation","operation":"enqueue","content":"<task-notification>\nx"}"#,
            r#"{"type":"queue-operation","operation":"enqueue"}"#,
            r#"{"type":"queue-operation","operation":"remove","content":"fix the footer"}"#,
        ] {
            assert!(parse_line(other).is_empty(), "{other}");
        }
    }

    #[test]
    fn a_long_paste_reads_as_the_text_that_was_sent() {
        let wrapped =
            r#"<pasted_content id=\"85d7\">\nline 1\n\nline 2\n</pasted_content id=\"85d7\">"#;
        let sent = "line 1\n\nline 2".to_string();
        let user =
            format!(r#"{{"type":"user","message":{{"role":"user","content":"{wrapped}"}}}}"#);
        assert_eq!(
            parse_line(&user),
            vec![TranscriptEvent::UserPrompt(sent.clone())]
        );
        let queued =
            format!(r#"{{"type":"queue-operation","operation":"enqueue","content":"{wrapped}"}}"#);
        assert_eq!(
            parse_line(&queued),
            vec![TranscriptEvent::PromptQueued(sent)]
        );
    }

    #[test]
    fn a_compaction_and_its_command_read_as_compacted_then_done() {
        let b = r#"{"type":"system","subtype":"compact_boundary","content":"Conversation compacted","compactMetadata":{"trigger":"manual","preTokens":156439,"postTokens":24989}}"#;
        assert_eq!(parse_line(b), vec![E::Compacted(Some(24989))]);
        let summary = r#"{"type":"user","message":{"role":"user","content":"This session is being continued from a previous conversation."},"isVisibleInTranscriptOnly":true,"isCompactSummary":true}"#;
        assert!(
            parse_line(summary).is_empty(),
            "the summary is not a prompt"
        );
        let ok = r#"{"type":"user","message":{"role":"user","content":"<local-command-stdout>\u001b[2mCompacted (ctrl+o to see full summary)\u001b[22m</local-command-stdout>"}}"#;
        assert_eq!(parse_line(ok), vec![E::CommandDone]);
        let failed = r#"{"type":"user","message":{"role":"user","content":"<local-command-stderr>Error during compaction: API Error</local-command-stderr>"}}"#;
        assert_eq!(parse_line(failed), vec![E::CommandDone]);
    }

    #[test]
    fn a_prompt_taken_mid_turn_reads_as_a_user_prompt() {
        let line = r#"{"type":"attachment","isSidechain":false,"attachment":{"type":"queued_command","prompt":"Reply with ping","commandMode":"prompt","humanTurn":true}}"#;
        assert_eq!(
            parse_line(line),
            vec![TranscriptEvent::UserPrompt("Reply with ping".into())]
        );
    }
}
