//! `relay ctl`: a local socket an agent (or a script) uses to drive a running
//! Relay the way a person would, and to read back what happened. Requests run
//! on the UI thread through the same functions the widgets call, so a scripted
//! test exercises the real code paths, not a copy of them.
//!
//! Protocol: one JSON object per line in, one JSON object per line out. The
//! socket lives in Relay's runtime folder with owner-only permissions.

use crate::board::{self, CardAction};
use crate::session::{self, Incoming};
use crate::{App, hook};
use relay_core::engine::{Action, Key};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// How long a client waits for the UI thread to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Trace entries kept for `log`.
const TRACE_CAP: usize = 4000;

pub fn socket_path() -> PathBuf {
    session::runtime_dir().join("control.sock")
}

/// A request waiting for the UI thread, with where to send the answer.
pub struct Request {
    cmd: Value,
    reply: Sender<Value>,
    /// When its caller stops waiting for the answer.
    until: Instant,
}

/// What Relay did, in order: events in, actions out, ctl requests. `log`
/// returns the entries after a sequence number, so a test can wait for one.
#[derive(Default)]
pub struct Trace {
    next: u64,
    entries: VecDeque<(u64, i64, String)>,
}

impl Trace {
    pub fn push(&mut self, session: i64, what: String) {
        log::debug!("[{session}] {what}");
        self.next += 1;
        self.entries.push_back((self.next, session, what));
        if self.entries.len() > TRACE_CAP {
            self.entries.pop_front();
        }
    }

    fn after(&self, seq: u64) -> Vec<Value> {
        self.entries
            .iter()
            .filter(|(n, _, _)| *n > seq)
            .map(|(n, s, w)| json!({"seq": n, "session": s, "what": w}))
            .collect()
    }
}

/// Listens on the socket; each request is handed to the UI thread, which is
/// woken to answer it. Returns the receiving end the UI drains.
pub fn serve(ctx: eframe::egui::Context) -> Option<Receiver<Request>> {
    let path = socket_path();
    // Another Relay answering here owns the socket: leave it alone.
    if UnixStream::connect(&path).is_ok() {
        log::warn!("relay ctl: {} is in use, control is off", path.display());
        return None;
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log::warn!("relay ctl: cannot listen on {}: {e}", path.display());
            return None;
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || client_loop(stream, &tx, &ctx));
        }
    });
    Some(rx)
}

fn client_loop(stream: UnixStream, tx: &Sender<Request>, ctx: &eframe::egui::Context) {
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(cmd) => {
                let (reply, wait) = channel();
                let until = Instant::now() + REPLY_TIMEOUT;
                if tx.send(Request { cmd, reply, until }).is_err() {
                    return;
                }
                ctx.request_repaint();
                wait.recv_timeout(REPLY_TIMEOUT)
                    .unwrap_or_else(|_| json!({"error": "the UI did not answer in time"}))
            }
            Err(e) => json!({"error": format!("not JSON: {e}")}),
        };
        if writeln!(out, "{answer}").is_err() {
            return;
        }
    }
}

/// Answers every request waiting for the UI thread.
pub fn drain(app: &mut App) {
    let Some(rx) = app.control.take() else { return };
    while let Ok(req) = rx.try_recv() {
        // Its caller was told it failed and may have asked again.
        if Instant::now() >= req.until {
            continue;
        }
        let verb = req.cmd["cmd"].as_str().unwrap_or_default().to_string();
        let sid = req.cmd["session"].as_i64().unwrap_or(0);
        app.trace.push(sid, format!("ctl {}", req.cmd));
        let answer = handle(app, &verb, &req.cmd).unwrap_or_else(|e| json!({"error": e}));
        let _ = req.reply.send(answer);
    }
    app.control = Some(rx);
}

const NOT_OPEN: &str = "the session is not open";

/// Whether this Relay runs on its own data folder, for tests: only there may
/// a script do what is otherwise the user's to decide.
fn is_test_instance() -> bool {
    std::env::var_os(crate::DATA_DIR_ENV).is_some()
}

/// Arguments that are always text.
const TEXT_ARGS: [&str; 6] = ["text", "name", "dir", "reason", "key", "due"];

type Answer = Result<Value, String>;

fn handle(app: &mut App, verb: &str, c: &Value) -> Answer {
    match verb {
        "state" => Ok(state(app)),
        "log" => Ok(json!({"entries": app.trace.after(c["after"].as_u64().unwrap_or(0))})),
        "add_project" => add_project(app, c),
        "open" | "select" => {
            let sid = session_arg(app, c)?;
            if verb == "open" {
                let ctx = app.egui_ctx.clone().ok_or("the window has not drawn yet")?;
                app.open_session(&ctx, sid);
            }
            app.selected = Some(sid);
            Ok(json!({"ok": true}))
        }
        "add" => {
            let sid = session_arg(app, c)?;
            let text = str_arg(c, "text")?;
            not_a_command(text)?;
            let before = app.board(sid).goals().len();
            let actions = app.board(sid).add_goal(text);
            app.apply(sid, actions);
            let goals = app.board(sid).goals();
            if goals.len() == before {
                return Err("already queued: a leg with this text waits in the queue".into());
            }
            Ok(json!({"id": goals.last().map(|g| g.id)}))
        }
        "stack" => {
            // Exactly what the hook does: a line in the session's inbox.
            let sid = session_arg(app, c)?;
            not_a_command(str_arg(c, "text")?)?;
            let line = format!("{}\n", str_arg(c, "text")?.replace('\n', " "));
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(session::inbox_path(sid))
                .map_err(|e| e.to_string())?;
            f.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
            Ok(json!({"ok": true}))
        }
        "card" => card(app, c),
        "plan" => {
            let sid = session_arg(app, c)?;
            app.plans.add(crate::plan::parse(sid, c)?);
            Ok(
                json!({"ok": true, "note": "shown to the user as a draft; nothing is queued until they approve it"}),
            )
        }
        "shift" => match str_arg(c, "do")? {
            "start" => Ok(json!({"running": app.start_shift()})),
            "end" => {
                app.end_shift();
                Ok(json!({"ok": true}))
            }
            other => Err(format!("unknown shift {other:?}; use do=start|end")),
        },
        "plan_approve" => {
            // Its gates run as shell commands: approving is the user's click.
            if !is_test_instance() {
                return Err("only the user approves a plan, in Relay's window".into());
            }
            let d = app.plans.take(0).ok_or("no plan is waiting")?;
            app.approve_plan(&d);
            Ok(json!({"ok": true}))
        }
        "autorun" => {
            let sid = session_arg(app, c)?;
            let on = c["on"].as_bool().ok_or("missing \"on\"")?;
            if on && !app.is_live(sid) {
                return Err(NOT_OPEN.into());
            }
            let actions = app.board(sid).set_autorun(on);
            app.apply(sid, actions);
            Ok(json!({"autorun": on}))
        }
        "blocked" => {
            let sid = session_arg(app, c)?;
            let why = c["reason"].as_str().unwrap_or_default();
            let holds = c["holds_queue"].as_bool().unwrap_or(false);
            let actions = app.board(sid).blocked(why, holds);
            if actions.is_empty() {
                return Err("no leg is running in this session".into());
            }
            app.apply(sid, actions);
            Ok(json!({"ok": true, "queue": if holds { "paused" } else { "goes on" }}))
        }
        "type" | "key" => terminal_input(app, verb, c),
        "screen" => {
            let sid = session_arg(app, c)?;
            let live = app.live.get(&sid).ok_or(NOT_OPEN)?;
            Ok(json!({"text": live.terminal.screen_text()}))
        }
        "chat" => {
            // It spends the user's Claude: only their own typing starts it.
            if !is_test_instance() {
                return Err("only the user writes in the chat, in Relay's window".into());
            }
            if let Some(text) = c["text"].as_str() {
                let ctx = app.egui_ctx.clone().ok_or("the window has not drawn yet")?;
                crate::chat::send(app, &ctx, text);
            }
            Ok(crate::chat::view(app))
        }
        "todos" => crate::todos::list(app),
        "todo_add" => crate::todos::add(app, c),
        "todo_set" => crate::todos::set(app, c),
        "chat_sessions" => Ok(crate::chat::sessions(app)),
        "chat_ask" => {
            // Named, never the one on screen: it types into that session.
            let sid = c["session"].as_i64().ok_or("missing \"session\"")?;
            crate::chat::ask(app, sid, str_arg(c, "text")?)
        }
        "chat_answer" => crate::chat::answer(app, c["ask"].as_u64().ok_or("missing \"ask\"")?),
        "" => Err("missing \"cmd\"".into()),
        other => Err(format!("unknown cmd {other:?}; see `relay ctl help`")),
    }
}

fn session_arg(app: &App, c: &Value) -> Result<i64, String> {
    let sid = c["session"]
        .as_i64()
        .or(app.selected)
        .ok_or("missing \"session\"")?;
    match app.store.session(sid) {
        Ok(Some(_)) => Ok(sid),
        Ok(None) => Err(format!("no session {sid}")),
        Err(e) => Err(e.to_string()),
    }
}

fn str_arg<'a>(c: &'a Value, key: &str) -> Result<&'a str, String> {
    c[key]
        .as_str()
        .ok_or_else(|| format!("missing \"{key}\" (text)"))
}

fn add_project(app: &mut App, c: &Value) -> Answer {
    let name = str_arg(c, "name")?;
    let dir = str_arg(c, "dir")?;
    let p = app.store.add_project(name).map_err(|e| e.to_string())?;
    let r = app.store.add_route(p, dir).map_err(|e| e.to_string())?;
    // Same as the New project form: offer earlier conversations, else a
    // fresh session.
    let offered = app.offer_past(r, std::path::Path::new(dir));
    if !offered {
        app.store
            .add_session(r, "claude 1", Some(&uuid::Uuid::new_v4().to_string()))
            .map_err(|e| e.to_string())?;
    }
    let sessions: Vec<Value> = app
        .store
        .sessions(r)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|s| json!({"id": s.id, "name": s.name, "claude_id": s.claude_id}))
        .collect();
    Ok(json!({"project": p, "route": r, "offered": app.offered_past(), "sessions": sessions}))
}

fn card(app: &mut App, c: &Value) -> Answer {
    let sid = session_arg(app, c)?;
    let id = c["id"].as_i64();
    let need = || id.ok_or_else(|| "missing \"id\"".to_string());
    let action = match str_arg(c, "action")? {
        "pass" => CardAction::SendNow(need()?),
        "delete" => CardAction::Delete(need()?),
        "retry" => CardAction::Retry(need()?),
        "halt" => CardAction::Halt,
        "move" => {
            let to = c["to"].as_u64().ok_or("missing \"to\"")? as usize;
            CardAction::Move(need()?, to)
        }
        "edit" => {
            let text = str_arg(c, "text")?;
            not_a_command(text)?;
            CardAction::Edit(need()?, text.to_string())
        }
        "prompt" => CardAction::AsPrompt(need()?, true),
        "goal" => CardAction::AsPrompt(need()?, false),
        "rewind" => CardAction::Rewind(need()?),
        "again" => CardAction::Again(need()?),
        "start" => CardAction::Start(need()?),
        "done" => CardAction::MarkDone(need()?),
        "handoff" => {
            let to = c["to"]
                .as_i64()
                .ok_or("missing \"to\": the session to hand off to")?;
            CardAction::HandOff(need()?, to)
        }
        other => return Err(format!("unknown card action {other:?}")),
    };
    let passing = matches!(
        action,
        CardAction::SendNow(_) | CardAction::Again(_) | CardAction::Start(_)
    );
    if passing && !app.is_live(sid) {
        return Err(NOT_OPEN.into());
    }
    let refused = passing && app.dialog_open(sid);
    board::run_action(app, sid, action);
    if refused {
        return Err(app.error.clone().unwrap_or_default());
    }
    Ok(json!({"ok": true}))
}

/// In a real Relay, `type` and `key` reach a prompt and nothing else: control
/// characters are keys (one of them changes the permission mode), a leading
/// `!` runs a shell command without Claude's permission check, and arrows
/// recall one from the history.
fn only_text(verb: &str, c: &Value) -> Result<(), String> {
    if verb == "key" {
        return match str_arg(c, "key")? {
            "up" | "down" => Err("arrows are the user's outside a test instance".into()),
            _ => Ok(()),
        };
    }
    let text = str_arg(c, "text")?;
    if text.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err("text only: control characters are the user's keys".into());
    }
    if c["enter"] == false && text.contains('\n') {
        return Err("a line end would press Enter; leave out enter=false".into());
    }
    not_a_command(text)
}

/// Text that Claude Code would run in a shell instead of reading.
fn not_a_command(text: &str) -> Result<(), String> {
    if text.trim_start().starts_with('!') && !is_test_instance() {
        return Err("text starting with `!` is a shell command, which only the user runs".into());
    }
    Ok(())
}

fn terminal_input(app: &mut App, verb: &str, c: &Value) -> Answer {
    let sid = session_arg(app, c)?;
    // An agent must not answer the permission prompts meant for the user.
    // Esc and Ctrl+C only turn one down.
    let turns_down = matches!(c["key"].as_str(), Some("esc" | "ctrl-c"));
    if !turns_down && !is_test_instance() && app.is_live(sid) && app.dialog_open(sid) {
        return Err("Claude waits for the user's answer in this session".into());
    }
    if !is_test_instance() {
        only_text(verb, c)?;
    }
    let live = app.live.get(&sid).ok_or(NOT_OPEN)?;
    let actions = if verb == "type" {
        let text = str_arg(c, "text")?;
        if c["enter"].as_bool().unwrap_or(true) {
            vec![Action::Send(text.to_string())]
        } else {
            live.input.raw(text.as_bytes());
            Vec::new()
        }
    } else {
        match str_arg(c, "key")? {
            "esc" => vec![Action::Key(Key::Esc)],
            "enter" => {
                live.input.raw(b"\r");
                Vec::new()
            }
            "ctrl-c" => {
                live.input.raw(&[0x03]);
                Vec::new()
            }
            "ctrl-u" => {
                live.input.raw(&[0x15]);
                Vec::new()
            }
            // Arrows pick an option in Claude's dialogs (folder trust, permissions).
            "up" | "down" => {
                let arrow: &[u8] = if c["key"] == "up" {
                    b"\x1b[A"
                } else {
                    b"\x1b[B"
                };
                live.input.raw(arrow);
                Vec::new()
            }
            other => return Err(format!("unknown key {other:?}")),
        }
    };
    // Typed like a person: no Relay mark, so the hook judges it as the user's.
    live.input.actions(actions);
    Ok(json!({"ok": true}))
}

fn state(app: &mut App) -> Value {
    let mut sessions = Vec::new();
    let projects = app.store.projects().unwrap_or_default();
    for p in projects {
        for r in app.store.routes(p.id).unwrap_or_default() {
            for s in app.store.sessions(r.id).unwrap_or_default() {
                sessions.push(session_state(app, &p.name, &r.path, &s));
            }
        }
    }
    json!({
        "selected": app.selected,
        "window_focused": app.window_focused,
        "error": app.error,
        "sessions": sessions,
    })
}

fn session_state(app: &mut App, project: &str, path: &str, s: &relay_store::Session) -> Value {
    let live = app.is_live(s.id);
    let needs_you = app.needs_you.get(&s.id).cloned();
    let inbox = session::inbox_path(s.id);
    let flags = json!({
        "busy": hook::busy_flag(&inbox).exists(),
        "sent_marks": std::fs::read_dir(hook::sent_marks(&inbox)).map_or(0, Iterator::count),
    });
    let b = app.board(s.id);
    let goals: Vec<Value> = b
        .goals()
        .iter()
        .map(|g| {
            json!({
                "id": g.id, "text": g.text, "status": format!("{:?}", g.status),
                "stacked": g.stacked, "checkpoint": g.checkpoint, "outcome": g.outcome,
                "reason": g.reason, "summary": g.summary,
            })
        })
        .collect();
    json!({
        "id": s.id, "name": s.name, "project": project, "path": path,
        "claude_id": s.claude_id, "live": live, "needs_you": needs_you,
        "busy": b.is_busy(), "autorun": b.autorun,
        "plain": b.plain_leg().map(|(t, seen)| json!({"text": t, "seen": seen})),
        "activity": b.activity().map(|(n, d)| json!({"tool": n, "detail": d})),
        "rate_limited": b.rate_limited(),
        "held_by_red": b.held_by_red().map(|g| &g.text),
        "hook_files": flags, "goals": goals,
    })
}

/// One line for the trace about an event a session sent the UI.
pub fn describe(ev: &Incoming) -> String {
    match ev {
        Incoming::Transcript(t) => format!("event {t:?}"),
        Incoming::Stacked(t) => format!("stacked {t:?}"),
        Incoming::Conversation(id) => format!("conversation is now {id}"),
        Incoming::NeedsYou(m) => format!("needs you {m:?}"),
        Incoming::Gate(g) => format!("gate milestone={} {:?}", g.milestone, g.out),
    }
}

const HELP: &str = r#"relay ctl: drive a running Relay and read what it did.

  relay ctl [--socket PATH] <cmd> [key=value ...]
  relay ctl [--socket PATH] --json '<request>'

Commands (session defaults to the selected one):
  state                                 sessions, legs, flags, activity
  log after=N                           trace entries after sequence N
  add_project name=N dir=PATH           a project with one Claude session
  open session=N | select session=N
  add session=N text=T                  a leg added in Relay
  stack session=N text=T                a leg as the hook writes it
  card session=N action=pass|start|delete|retry|halt|move|edit|prompt|goal|rewind|handoff|again|done id=N [to=N] [text=T]
  autorun session=N on=true|false
  blocked session=N reason=T [holds_queue=true]
                                        only the user can unblock the running leg:
                                        set it aside now; holds_queue stops the legs after it
  type session=N text=T [enter=false]   typed into the terminal like a person
                                       (text only: no control characters, no `!`)
  key session=N key=esc|enter|ctrl-c|ctrl-u (up|down in a test instance)
  screen session=N                      the terminal's visible text
  --json '{"cmd":"plan","goal":G,"milestones":[{"name":N,"gate":CMD,"legs":[...]}]}'
                                        propose a plan; the user approves it
  plan_approve                          approve the oldest waiting plan (test instances only)
  chat [text=T]                         write in the chat and read it (test instances only)
  chat_ask session=N text=Q             a question typed without queueing it; returns its number
  chat_answer ask=N                     its answer: waiting, answered or failed
  todos | todo_add text=T [session=N] [due=2026-01-31] | todo_set id=N [done=true] [text=T] [due=D]
                                        the user's to-do list, shown beside the chat
  shift do=start|end                    night shift; end shows its report

Inside a Relay session, session defaults to that session.

Run a test instance apart from your own with RELAY_DATA_DIR and
RELAY_RUNTIME_DIR, and point --socket at its runtime folder."#;

/// Inside a Relay session, a request without "session" means that session.
fn with_own_session(mut request: Value) -> Value {
    let own = std::env::var("RELAY_SESSION_ID")
        .ok()
        .and_then(|v| v.parse::<i64>().ok());
    if let (Some(id), Some(map)) = (own, request.as_object_mut()) {
        map.entry("session").or_insert(json!(id));
    }
    request
}

/// Sends one request to the Relay at `socket` and returns its answer; an
/// answer that says "error" is an `Err`.
pub fn request(socket: &std::path::Path, request: &Value) -> Result<Value, String> {
    let line = exchange(socket, request)?;
    let answer: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    match answer["error"].as_str() {
        Some(e) => Err(e.to_string()),
        None => Ok(answer),
    }
}

/// One JSON line each way.
fn exchange(socket: &std::path::Path, request: &Value) -> Result<String, String> {
    let mut stream = UnixStream::connect(socket)
        .map_err(|e| format!("no Relay at {}: {e}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(REPLY_TIMEOUT + Duration::from_secs(2)));
    writeln!(stream, "{request}").map_err(|_| "cannot send the request")?;
    let mut line = String::new();
    match BufReader::new(stream).read_line(&mut line) {
        Ok(n) if n > 0 => Ok(line),
        _ => Err("no answer".into()),
    }
}

/// The `relay ctl` client. Returns the process exit code.
pub fn client(args: &[String]) -> i32 {
    let mut socket = socket_path();
    let mut rest = args;
    if let [flag, path, tail @ ..] = rest
        && flag == "--socket"
    {
        socket = PathBuf::from(path);
        rest = tail;
    }
    let request = match rest {
        [] => {
            println!("{HELP}");
            return 0;
        }
        [h, ..] if h == "help" || h == "--help" || h == "-h" => {
            println!("{HELP}");
            return 0;
        }
        [flag, raw] if flag == "--json" => match serde_json::from_str::<Value>(raw) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("relay ctl: not JSON: {e}");
                return 2;
            }
        },
        [cmd, pairs @ ..] => {
            let mut req = serde_json::Map::new();
            req.insert("cmd".into(), json!(cmd));
            for p in pairs {
                let Some((k, v)) = p.split_once('=') else {
                    eprintln!("relay ctl: expected key=value, got {p:?}");
                    return 2;
                };
                // Numbers and booleans as such, except where text is meant:
                // a leg may be just "2024".
                let val = serde_json::from_str::<Value>(v)
                    .ok()
                    .filter(|x| x.is_number() || x.is_boolean())
                    .filter(|_| !TEXT_ARGS.contains(&k))
                    .unwrap_or_else(|| json!(v));
                req.insert(k.into(), val);
            }
            Value::Object(req)
        }
    };
    let request = with_own_session(request);
    let line = match exchange(&socket, &request) {
        Ok(line) => line,
        Err(e) => {
            eprintln!("relay ctl: {e}");
            return 1;
        }
    };
    let answer: Value = serde_json::from_str(&line).unwrap_or(json!({"raw": line}));
    println!("{}", serde_json::to_string_pretty(&answer).unwrap_or(line));
    i32::from(answer.get("error").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_relay_types_prompts_and_nothing_else() {
        let typed = |v: Value| only_text("type", &v);
        assert!(typed(json!({"text": "fix the footer"})).is_ok());
        assert!(typed(json!({"text": "two\nlines"})).is_ok());
        assert!(typed(json!({"text": "wait!", "enter": false})).is_ok());
        for v in [
            json!({"text": "\u{1b}[Z"}),
            json!({"text": "\u{9b}Z"}),
            json!({"text": "a\rb"}),
            json!({"text": "a\nb", "enter": false}),
            json!({"text": "!ls"}),
            json!({"text": " !", "enter": false}),
        ] {
            assert!(typed(v.clone()).is_err(), "{v}");
        }
        let key = |k: &str| only_text("key", &json!({"key": k}));
        assert!(key("esc").is_ok() && key("enter").is_ok());
        assert!(key("up").is_err() && key("down").is_err());
    }
}
