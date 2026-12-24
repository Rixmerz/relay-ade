//! `relay chat-tools <socket>`: the tools Relay's chat gives Claude, as an MCP
//! server on stdin and stdout. It asks the running Relay through its control
//! socket, and reads the transcripts itself so the window never waits on a
//! long file.

use crate::{control, session};
use relay_core::history;
use serde_json::{Value, json};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How much of a transcript's end is read: days of work, in most sessions.
const TAIL_BYTES: u64 = 12 * 1024 * 1024;
/// Longest history given at once, in characters.
const HISTORY_MAX: usize = 14_000;
const DEFAULT_HOURS: f64 = 24.0;
const MAX_HOURS: f64 = 24.0 * 30.0;
/// How long a question waits before the chat is told to come back for it.
const ASK_WAIT: Duration = Duration::from_secs(180);
const ASK_POLL: Duration = Duration::from_millis(400);
const PROTOCOL: &str = "2025-06-18";

pub fn run(args: &[String]) -> i32 {
    let socket = args
        .first()
        .map_or_else(control::socket_path, PathBuf::from);
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(answer) = handle(&msg, &socket) else {
            continue;
        };
        if writeln!(out, "{answer}")
            .and_then(|()| out.flush())
            .is_err()
        {
            return 1;
        }
    }
    0
}

/// The reply to one message; notifications get none.
fn handle(msg: &Value, socket: &Path) -> Option<Value> {
    let id = msg.get("id").filter(|v| !v.is_null())?;
    let params = &msg["params"];
    let result = match msg["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "relay", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => tools(),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let (text, failed) = match call(socket, name, &params["arguments"]) {
                Ok(t) => (t, false),
                Err(e) => (e, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        other => {
            let error = json!({"code": -32601, "message": format!("unknown method {other}")});
            return Some(json!({"jsonrpc": "2.0", "id": id, "error": error}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn tools() -> Value {
    let session = json!({"type": "integer", "description": "The session's id, from `sessions`"});
    json!({"tools": [
        {
            "name": "sessions",
            "description": "Every session in Relay: project, folder and name, state, whether it is open and on the user's screen, the running leg (a leg is a queued task), queued legs, what finished in the last 24 hours, and when it last had activity. Cheap; call it first.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "session_history",
            "description": "What the user asked a session and what it answered at the end of each turn, oldest first. Works for closed sessions too.",
            "inputSchema": {"type": "object", "required": ["session"], "properties": {
                "session": session,
                "hours": {"type": "number", "description": "How far back to read; 24 by default, up to 720"},
            }},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "ask_sessions",
            "description": "Asks the same question to one or more open sessions and waits for their answers. It interrupts them: use it when the history does not settle the question.",
            "inputSchema": {"type": "object", "required": ["sessions", "question"], "properties": {
                "sessions": {"type": "array", "items": session, "minItems": 1, "maxItems": 6},
                "question": {"type": "string", "description": "One precise question, in the user's language"},
            }},
        },
        {
            "name": "get_answer",
            "description": "Waits again for a question that `ask_sessions` left without an answer.",
            "inputSchema": {"type": "object", "required": ["ask"], "properties": {
                "ask": {"type": "integer"},
            }},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "todos",
            "description": "The user's to-do list: what is open, and what was done lately with its date.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "add_todo",
            "description": "Adds one item to the user's to-do list, shown beside the chat. Only when the user asks for it or agrees.",
            "inputSchema": {"type": "object", "required": ["text"], "properties": {
                "text": {"type": "string", "description": "One short task in the user's language, with its link as [text](https://...) if it has one"},
                "session": {"type": "integer", "description": "The id of the session it is about; give it whenever there is one"},
                "due": {"type": "string", "description": "A day as YYYY-MM-DD, only if the user gave one"},
            }},
        },
        {
            "name": "update_todo",
            "description": "Changes an item of the user's to-do list, or marks it done or open again.",
            "inputSchema": {"type": "object", "required": ["id"], "properties": {
                "id": {"type": "integer"},
                "done": {"type": "boolean"},
                "text": {"type": "string"},
                "due": {"type": "string", "description": "A day as YYYY-MM-DD; empty for no date"},
            }},
        },
    ]})
}

fn call(socket: &Path, name: &str, args: &Value) -> Result<String, String> {
    match name {
        "sessions" => sessions(socket),
        "session_history" => {
            let id = args["session"].as_i64().ok_or("missing \"session\"")?;
            let hours = args["hours"].as_f64().unwrap_or(DEFAULT_HOURS);
            session_history(socket, id, hours.clamp(0.1, MAX_HOURS))
        }
        "ask_sessions" => {
            let question = args["question"].as_str().ok_or("missing \"question\"")?;
            let ids: Vec<i64> = args["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_i64)
                .collect();
            if ids.is_empty() {
                return Err("missing \"sessions\": a list of ids".into());
            }
            Ok(ask(socket, &ids, question))
        }
        "get_answer" => {
            let id = args["ask"].as_u64().ok_or("missing \"ask\"")?;
            Ok(wait(socket, id, Instant::now() + ASK_WAIT))
        }
        "todos" => relay(socket, "todos", &json!({})),
        "add_todo" => relay(socket, "todo_add", args),
        "update_todo" => relay(socket, "todo_set", args),
        other => Err(format!("unknown tool {other}")),
    }
}

/// A control command with the tool's own arguments.
fn relay(socket: &Path, cmd: &str, args: &Value) -> Result<String, String> {
    let mut request = args.clone();
    match request.as_object_mut() {
        Some(map) => map.insert("cmd".into(), json!(cmd)),
        None => return Err("the arguments must be an object".into()),
    };
    control::request(socket, &request).map(|v| v.to_string())
}

fn list(socket: &Path) -> Result<Vec<Value>, String> {
    let mut v = control::request(socket, &json!({"cmd": "chat_sessions"}))?;
    match v["sessions"].take() {
        Value::Array(list) => Ok(list),
        _ => Err("Relay did not list its sessions".into()),
    }
}

fn transcript(session: &Value) -> Option<PathBuf> {
    session::find_transcript(session["claude_id"].as_str()?)
}

fn sessions(socket: &Path) -> Result<String, String> {
    let mut list = list(socket)?;
    for s in &mut list {
        let active = transcript(s)
            .and_then(|p| p.metadata().ok()?.modified().ok())
            .and_then(|t| jiff::Timestamp::try_from(t).ok());
        s["last_activity"] = active.map_or(Value::Null, |t| json!(local(t)));
        if let Some(map) = s.as_object_mut() {
            map.remove("claude_id");
        }
    }
    Ok(json!({"now": local(jiff::Timestamp::now()), "sessions": list}).to_string())
}

/// "Wed 2026-01-07 15:04", in the user's time zone.
fn local(t: jiff::Timestamp) -> String {
    t.to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%a %Y-%m-%d %H:%M")
        .to_string()
}

fn session_history(socket: &Path, id: i64, hours: f64) -> Result<String, String> {
    let list = list(socket)?;
    let s = list
        .iter()
        .find(|s| s["id"].as_i64() == Some(id))
        .ok_or_else(|| format!("no session {id}"))?;
    let Some(path) = transcript(s) else {
        return Ok("This session has no conversation yet.".into());
    };
    let text = read_tail(&path, TAIL_BYTES).map_err(|e| format!("cannot read it: {e}"))?;
    let since = jiff::Timestamp::now() - jiff::SignedDuration::from_secs((hours * 3600.0) as i64);
    // As transcripts write it, so the two compare as text.
    let since = since.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    let entries = history::recent(text.lines(), &since, HISTORY_MAX);
    if entries.is_empty() {
        return Ok(format!("Nothing was said in the last {hours} hours."));
    }
    let lines: Vec<String> = entries
        .iter()
        .map(|e| {
            let at = e.at.parse().map_or_else(|_| e.at.clone(), local);
            let who = if e.user { "User" } else { "Claude" };
            format!("[{at}] {who}: {}", e.text)
        })
        .collect();
    Ok(lines.join("\n\n"))
}

/// The end of a file, from the first whole line within `max` bytes.
fn read_tail(path: &Path, max: u64) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let start = f.metadata()?.len().saturating_sub(max);
    f.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if start == 0 {
        return Ok(text);
    }
    Ok(text
        .split_once('\n')
        .map_or_else(String::new, |(_, rest)| rest.to_string()))
}

/// Asks every session first, then waits for all of them together.
fn ask(socket: &Path, ids: &[i64], question: &str) -> String {
    let until = Instant::now() + ASK_WAIT;
    let asked: Vec<(i64, Result<u64, String>)> = ids
        .iter()
        .map(|id| {
            let request = json!({"cmd": "chat_ask", "session": id, "text": question});
            let sent = control::request(socket, &request)
                .and_then(|v| v["ask"].as_u64().ok_or_else(|| "no answer number".into()));
            (*id, sent)
        })
        .collect();
    let answers: Vec<String> = asked
        .into_iter()
        .map(|(id, sent)| match sent {
            Ok(n) => format!("Session {id}: {}", wait(socket, n, until)),
            Err(e) => format!("Session {id} was not asked: {e}"),
        })
        .collect();
    answers.join("\n\n")
}

fn wait(socket: &Path, id: u64, until: Instant) -> String {
    loop {
        match control::request(socket, &json!({"cmd": "chat_answer", "ask": id})) {
            Err(e) => return format!("no answer: {e}"),
            Ok(v) if v["state"] == "answered" => {
                return v["text"].as_str().unwrap_or_default().to_string();
            }
            Ok(v) if v["state"] == "failed" => {
                return format!("no answer: {}", v["text"].as_str().unwrap_or_default());
            }
            Ok(_) if Instant::now() >= until => {
                return format!(
                    "still working, no answer yet. Tell the user, or call get_answer with ask={id} to wait more."
                );
            }
            Ok(_) => std::thread::sleep(ASK_POLL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(msg: Value) -> Option<Value> {
        handle(&msg, Path::new("/nonexistent/relay.sock"))
    }

    #[test]
    fn speaks_enough_mcp_for_claude() {
        let init = json!({"id": 0, "method": "initialize", "params": {"protocolVersion": "x"}});
        assert_eq!(reply(init).unwrap()["result"]["protocolVersion"], "x");
        assert_eq!(reply(json!({"method": "notifications/initialized"})), None);
        let list = reply(json!({"id": 1, "method": "tools/list"})).unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "sessions",
                "session_history",
                "ask_sessions",
                "get_answer",
                "todos",
                "add_todo",
                "update_todo"
            ]
        );
        let unknown = reply(json!({"id": 2, "method": "resources/list"})).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn a_tool_that_fails_says_why() {
        for (name, args) in [
            ("sessions", json!({})),
            ("session_history", json!({})),
            ("ask_sessions", json!({"question": "x", "sessions": []})),
            ("get_answer", json!({})),
            ("rm", json!({})),
        ] {
            let msg = json!({"id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": args}});
            let r = &reply(msg).unwrap()["result"];
            assert_eq!(r["isError"], true, "{name}");
            assert_ne!(r["content"][0]["text"], "", "{name}");
        }
    }

    #[test]
    fn a_tail_starts_at_a_whole_line() {
        let file = std::env::temp_dir().join(format!("relay-tail-{}", std::process::id()));
        std::fs::write(&file, "first\nsecond\nthird\n").unwrap();
        assert_eq!(read_tail(&file, 1000).unwrap(), "first\nsecond\nthird\n");
        assert_eq!(read_tail(&file, 9).unwrap(), "third\n");
        let _ = std::fs::remove_file(&file);
    }
}
