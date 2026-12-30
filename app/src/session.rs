//! Glue between a live terminal and the goal engine: a transcript tailer thread
//! and an action runner that types into the PTY.

use crate::term::{PtyWriter, paste_bytes, plain_text};
use relay_core::engine::{Action, Key};
use relay_core::transcript::{TranscriptEvent, continued_in, is_since, parse_line};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(250);
/// Pause between typing a prompt and pressing Enter, so the TUI does not take
/// the Enter as part of a paste.
const ENTER_DELAY: Duration = Duration::from_millis(150);

pub enum Incoming {
    Transcript(TranscriptEvent),
    /// A goal typed as `>> text` in Claude's input, diverted by `relay hook`.
    Stacked(String),
    /// Claude waits for the user: a permission prompt or a question.
    NeedsYou(String),
    /// The terminal moved to another conversation (`/clear`, `/resume`).
    Conversation(String),
    /// A milestone gate finished on its worker thread.
    Gate(crate::milestones::GateResult),
}

pub struct SessionEvent {
    pub session_id: i64,
    pub event: Incoming,
}

/// Per-session file `relay hook` appends stacked goals to.
pub fn inbox_path(session_id: i64) -> PathBuf {
    runtime_dir().join(format!("inbox-{session_id}"))
}

/// Overrides Relay's runtime folder (inboxes, flags, control socket), so a
/// test instance's session 1 never shares files with the user's session 1.
pub const RUNTIME_DIR_ENV: &str = "RELAY_RUNTIME_DIR";

pub fn runtime_dir() -> PathBuf {
    let dir = std::env::var_os(RUNTIME_DIR_ENV).map_or_else(default_runtime_dir, PathBuf::from);
    // Prompts and the control socket live here: only the user may read them.
    let made =
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700)
            .create(&dir);
    if let Err(e) = made {
        log::warn!("cannot create {}: {e}", dir.display());
    }
    dir
}

/// The user's own runtime folder. Without one, Linux falls back to the cache
/// folder and not to /tmp, where another user could own `relay` first; macOS
/// gives every user a private temp folder.
#[cfg(not(test))]
fn default_runtime_dir() -> PathBuf {
    let fallback = || {
        if cfg!(target_os = "macos") {
            std::env::temp_dir()
        } else {
            dirs::cache_dir().unwrap_or_else(std::env::temp_dir)
        }
    };
    dirs::runtime_dir().unwrap_or_else(fallback).join("relay")
}

/// Tests must never reach the running Relay: their sessions are also numbered
/// 1 and 2, and opening one deletes that session's inbox. Each test has its
/// own thread, so each gets its own folder.
#[cfg(test)]
fn default_runtime_dir() -> PathBuf {
    std::env::temp_dir()
        .join(format!("relay-tests-{}", std::process::id()))
        .join(format!("{:?}", std::thread::current().id()))
}

/// Reads complete new lines of `path` past `offset`, keeping a partial line.
/// Bytes and not text: a read can end inside a character.
fn read_new_lines(path: &PathBuf, offset: &mut u64, pending: &mut Vec<u8>) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    // A file that shrank was written anew.
    if f.metadata().is_ok_and(|m| m.len() < *offset) {
        *offset = 0;
        pending.clear();
    }
    if f.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let Ok(n) = f.read_to_end(pending) else {
        return Vec::new();
    };
    *offset += n as u64;
    let complete = pending
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let lines: Vec<u8> = pending.drain(..complete).collect();
    String::from_utf8_lossy(&lines)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Claude Code's own folder: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(dirs::home_dir()?.join(".claude")))
}

/// Finds `~/.claude/projects/<any>/<uuid>.jsonl`. Claude mangles the cwd into
/// the folder name; searching avoids depending on that mangling.
pub fn find_transcript(uuid: &str) -> Option<PathBuf> {
    let root = claude_dir()?.join("projects");
    let name = format!("{uuid}.jsonl");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|d| d.path().join(&name))
        .find(|p| p.is_file())
}

/// What a transcript says happened from `since` on (Unix seconds), with the
/// second of each event. A line without a time takes the one before it.
pub fn events_since(path: &std::path::Path, since: i64) -> Vec<(i64, TranscriptEvent)> {
    let text = std::fs::read(path).unwrap_or_default();
    let mut at = 0;
    let mut out = Vec::new();
    for line in String::from_utf8_lossy(&text).lines() {
        let time = serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|v| v["timestamp"].as_str()?.parse::<jiff::Timestamp>().ok());
        at = time.map_or(at, |t| t.as_second());
        if at >= since {
            out.extend(parse_line(line).into_iter().map(|e| (at, e)));
        }
    }
    out
}

/// What a tailer follows: one session's transcript and inbox.
pub struct Tail {
    pub session_id: i64,
    /// The Claude conversation, whose id names its transcript.
    pub uuid: String,
    pub inbox: PathBuf,
    /// The terminal's process, to tell its hooks from a nested Claude's.
    pub pid: u32,
}

/// Tails the session transcript from its current end (history is ignored, so a
/// resumed session does not replay old goals) and forwards parsed events.
pub fn spawn_tailer(
    tail: Tail,
    tx: Sender<SessionEvent>,
    ctx: eframe::egui::Context,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let Tail {
            session_id,
            mut uuid,
            inbox,
            pid,
        } = tail;
        let mut offset: u64 = find_transcript(&uuid)
            .and_then(|p| p.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let mut path: Option<PathBuf> = None;
        let mut pending = Vec::new();
        // Set while reading the copy a continued conversation starts with.
        let mut copied_until: Option<String> = None;
        let (mut inbox_offset, mut inbox_pending) = (0u64, Vec::new());
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(POLL);
            let mut events = Vec::new();
            for line in read_new_lines(&inbox, &mut inbox_offset, &mut inbox_pending) {
                if let Some(msg) = line.strip_prefix(crate::hook::NEEDS_MARK) {
                    events.push(Incoming::NeedsYou(msg.to_string()));
                } else if let Some(at) = line.strip_prefix(crate::hook::CONVERSATION_MARK) {
                    let moved = crate::hook::Conversation::parse(at)
                        .filter(|c| c.id != uuid && c.is_from(pid));
                    if let Some(c) = moved {
                        uuid = c.id;
                        path = Some(c.transcript);
                        offset = c.length;
                        pending.clear();
                        copied_until = None;
                        events.push(Incoming::Conversation(uuid.clone()));
                    }
                } else {
                    events.push(Incoming::Stacked(line));
                }
            }
            if path.is_none() {
                path = find_transcript(&uuid);
            }
            if let Some(p) = path.clone() {
                for line in read_new_lines(&p, &mut offset, &mut pending) {
                    if let Some(at) = &copied_until {
                        if !is_since(&line, at) {
                            continue;
                        }
                        copied_until = None;
                    }
                    if let Some(next) = continued_in(&line) {
                        // Without this Relay waits for ever on the old file,
                        // with the session busy and every prompt stacked.
                        path = Some(p.with_file_name(format!("{}.jsonl", next.id)))
                            .filter(|p| p.is_file());
                        uuid = next.id;
                        copied_until = Some(next.at);
                        offset = 0;
                        pending.clear();
                        events.push(Incoming::Conversation(uuid.clone()));
                        break;
                    }
                    events.extend(parse_line(&line).into_iter().map(Incoming::Transcript));
                }
            }
            let mut sent = false;
            for event in events {
                sent |= tx.send(SessionEvent { session_id, event }).is_ok();
            }
            if sent {
                ctx.request_repaint();
            }
        }
    });
}

/// One input job for a terminal: engine actions (with their waits) or raw
/// bytes such as Ctrl+U.
enum Job {
    /// With its place in the order the jobs were queued.
    Actions(u64, Vec<Action>),
    /// Empty Claude's input box.
    Clear,
    /// Enter for this prompt, left in the input box, if it is still there.
    Enter(String),
    Raw(Vec<u8>),
}

/// Writes to one terminal strictly in order on its own thread. Separate
/// threads per write let a Ctrl+U land inside a `/goal` being typed (between
/// its text and its Enter), wiping it and leaving the leg running forever.
pub struct InputQueue {
    jobs: std::sync::mpsc::Sender<Job>,
    /// Actions not carried out because a dialog had taken the input box's
    /// place: whoever queued them must hold them until it is back.
    refused: Arc<Mutex<Vec<Action>>>,
    queued: AtomicU64,
    /// A prompt that must not be typed any more, in jobs up to this one.
    cancelled: Arc<Mutex<Option<(u64, String)>>>,
}

impl InputQueue {
    /// `screen` reads the terminal's visible text, to see Claude's input box.
    pub fn new(writer: PtyWriter, screen: impl Fn() -> String + Send + 'static) -> Self {
        let (jobs, rx) = std::sync::mpsc::channel::<Job>();
        let refused = Arc::new(Mutex::new(Vec::new()));
        let give_back = refused.clone();
        let cancelled = Arc::new(Mutex::new(None::<(u64, String)>));
        let stopped = cancelled.clone();
        // Ends when the queue (its session) is dropped.
        thread::spawn(move || {
            for job in rx {
                match job {
                    Job::Actions(n, actions) => {
                        let write = |b: &[u8]| writer.write(b);
                        let dropped = |text: &str| {
                            stopped
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .as_ref()
                                .is_some_and(|(upto, t)| n <= *upto && t == text)
                        };
                        let left = run_now(&write, &screen, &dropped, actions);
                        give_back
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .extend(left);
                    }
                    Job::Enter(text) => {
                        if box_holds(&screen(), &text) {
                            writer.write(b"\r");
                        }
                    }
                    // The text Claude put back is the prompt just queued: clear at once.
                    Job::Clear => clear_box(&|b: &[u8]| writer.write(b), &screen, false),
                    Job::Raw(bytes) => writer.write(&bytes),
                }
            }
        });
        Self {
            jobs,
            refused,
            queued: AtomicU64::new(0),
            cancelled,
        }
    }

    /// Keeps `prompt` from being typed if a job already queued still would.
    pub fn cancel(&self, prompt: &str) {
        let upto = self.queued.load(Ordering::Relaxed);
        *self
            .cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((upto, prompt.to_string()));
    }

    /// Takes the actions a dialog kept from being typed.
    pub fn take_refused(&self) -> Vec<Action> {
        std::mem::take(&mut *self.refused.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn enter(&self, text: &str) {
        let _ = self.jobs.send(Job::Enter(text.to_string()));
    }

    pub fn actions(&self, actions: Vec<Action>) {
        if !actions.is_empty() {
            let n = self.queued.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = self.jobs.send(Job::Actions(n, actions));
        }
    }

    pub fn clear(&self) {
        let _ = self.jobs.send(Job::Clear);
    }

    pub fn raw(&self, bytes: &[u8]) {
        let _ = self.jobs.send(Job::Raw(bytes.to_vec()));
    }
}

/// Ctrl+U: empties the line in Claude's input box.
const CLEAR_LINE: u8 = 0x15;

/// Most Ctrl+U presses spent emptying the input box.
const CLEAR_MAX: usize = 40;
/// Between presses: a burst of control keys reads as a paste, and Claude
/// Code then keeps them as text ("Removed 40 invisible characters").
const CLEAR_GAP: Duration = Duration::from_millis(25);

/// How long a prompt waits for the user to finish what they are typing in
/// Claude's input box before Relay clears it.
const DRAFT_WAIT: Duration = Duration::from_secs(10);
const DRAFT_POLL: Duration = Duration::from_millis(250);

/// Empties Claude's input box one visual line at a time (each Ctrl+U clears
/// one line of a wrapped prompt), stopping once the screen shows it empty.
/// Text there may be the user's draft: it gets a moment to be sent first, and
/// Claude Code keeps what is cleared for Ctrl+Y.
fn clear_box(write: &impl Fn(&[u8]), screen: &impl Fn() -> String, draft_wait: bool) {
    let has_text = || input_box(&screen()).is_some_and(|t| !t.is_empty());
    let start = std::time::Instant::now();
    while draft_wait && has_text() && start.elapsed() < DRAFT_WAIT {
        thread::sleep(DRAFT_POLL);
    }
    for _ in 0..CLEAR_MAX {
        if input_box(&screen()).is_none_or(|t| t.is_empty()) {
            return;
        }
        write(&[CLEAR_LINE]);
        thread::sleep(CLEAR_GAP);
    }
}

/// Longest piece typed at once. Claude Code takes more than about 800
/// characters arriving together for a paste, and a `/goal` in a paste is not a
/// command: it runs as a plain prompt that no evaluator checks. A plain prompt
/// comes out cut in two, since a macOS terminal hands over 1024 bytes at a time.
const PIECE: usize = 400;
/// Between pieces, for Claude to read each on its own.
const PIECE_GAP: Duration = Duration::from_millis(60);

fn type_line(write: &impl Fn(&[u8]), line: &str) {
    let mut rest = line;
    while let Some((at, _)) = rest.char_indices().nth(PIECE) {
        let (piece, more) = rest.split_at(at);
        write(piece.as_bytes());
        thread::sleep(PIECE_GAP);
        rest = more;
    }
    write(rest.as_bytes());
}

/// Carries the actions out in order. A dialog can open at any moment, while a
/// draft is waited for or right after the text is typed, and Enter would then
/// pick its default answer, such as allowing a command: nothing is typed
/// without the input box on screen. A prompt `dropped` names is skipped.
/// Returns the actions left undone.
fn run_now(
    write: &impl Fn(&[u8]),
    screen: &impl Fn() -> String,
    dropped: &impl Fn(&str) -> bool,
    actions: Vec<Action>,
) -> Vec<Action> {
    let mut actions = actions.into_iter();
    while let Some(a) = actions.next() {
        match a {
            Action::Send(text) if dropped(&text) => {}
            Action::Send(text) => {
                // Leftover text in the input box would be glued to the prompt:
                // "y e/goal ..." no longer starts with `/`, so the hook stacks it and
                // the leg never runs. Claude Code keeps cleared text for Ctrl+Y.
                clear_box(write, screen, true);
                // That can take a while, and the user may have pressed Stop.
                if dropped(&text) {
                    continue;
                }
                if input_box(&screen()).is_none() {
                    return std::iter::once(Action::Send(text)).chain(actions).collect();
                }
                if text.contains('\n') {
                    // Bracketed paste keeps newlines from submitting early.
                    write(&paste_bytes(&text, true));
                } else {
                    type_line(write, &plain_text(&text));
                }
                thread::sleep(ENTER_DELAY);
                // The text waits in the box; Relay presses Enter for it once
                // the dialog is gone (see `resend_stuck`).
                let now = screen();
                if input_box(&now).is_none() && !box_holds(&now, &text) {
                    return actions.collect();
                }
                write(b"\r");
            }
            Action::Key(Key::CtrlB) => write(&[0x02]),
            Action::Key(Key::Esc) => write(&[0x1b]),
            Action::WaitMs(ms) => thread::sleep(Duration::from_millis(ms)),
        }
    }
    Vec::new()
}

/// The text in Claude's input box on a screen dump: the lines between the
/// last two horizontal rules, the first starting with the `❯` prompt. `None`
/// when no input box shows (a dialog is open).
pub fn input_box(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let rules: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("\u{2500}\u{2500}\u{2500}"))
        .map(|(i, _)| i)
        .collect();
    let [.., top, bottom] = rules[..] else {
        return None;
    };
    let body = &lines[top + 1..bottom];
    let first = body.first()?.strip_prefix("\u{276f}")?;
    let rest = body[1..].iter().map(|l| l.trim());
    let text: Vec<&str> = std::iter::once(first.trim()).chain(rest).collect();
    Some(text.join(" ").trim().to_string())
}

/// Characters of a prompt's end that tell it is the one in the box.
const TAIL: usize = 40;

/// Whether the input box holds `text`. Its start is enough, since a long
/// prompt wraps. One taller than the screen hides the top of its box, and
/// `input_box` sees none: then the text's end must sit right on the rule that
/// closes the box, which no dialog has there.
pub fn box_holds(screen: &str, text: &str) -> bool {
    if let Some(boxed) = input_box(screen) {
        let head: String = text.chars().take(24).collect();
        return !boxed.is_empty() && boxed.starts_with(head.trim());
    }
    let lines: Vec<&str> = screen.lines().collect();
    let Some(rule) = lines
        .iter()
        .rposition(|l| l.starts_with("\u{2500}\u{2500}\u{2500}"))
    else {
        return false;
    };
    // Where a line wraps, its spaces are lost: compare without any.
    let solid = |t: &str| {
        t.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<Vec<char>>()
    };
    let (shown, text) = (solid(&lines[..rule].concat()), solid(text));
    text.len() > TAIL && shown.ends_with(&text[text.len() - TAIL..])
}

#[cfg(test)]
mod tests {
    use super::{box_holds, input_box, read_new_lines, run_now, runtime_dir};
    use relay_core::engine::{Action, Key};
    use std::cell::RefCell;

    const BOX: &str = "\u{2500}\u{2500}\u{2500}\n\u{276f}\n\u{2500}\u{2500}\u{2500}\n";
    const DIALOG: &str = " Do you want to proceed?\n \u{276f} 1. Yes";

    /// Runs `actions` on a screen that turns into a dialog after `reads` looks.
    fn typed(actions: Vec<Action>, reads: usize) -> (String, Vec<Action>) {
        let out = RefCell::new(Vec::new());
        let seen = RefCell::new(0);
        let screen = || {
            *seen.borrow_mut() += 1;
            if *seen.borrow() > reads { DIALOG } else { BOX }.to_string()
        };
        let left = run_now(
            &|b: &[u8]| out.borrow_mut().extend_from_slice(b),
            &screen,
            &|_| false,
            actions,
        );
        (String::from_utf8(out.into_inner()).unwrap(), left)
    }

    #[test]
    fn a_dialog_never_gets_the_enter_of_a_prompt() {
        let send = || vec![Action::Send("fix it".into())];
        assert_eq!(typed(send(), usize::MAX), ("fix it\r".into(), vec![]));
        // Open from the start: everything comes back.
        assert_eq!(typed(send(), 0), (String::new(), send()));
        // Opened at every later moment: no Enter.
        for reads in 1..4 {
            let (out, left) = typed(send(), reads);
            assert!(!out.contains('\r'), "after {reads} reads: {out:?}");
            // Either it is in the box, for `resend_stuck`, or it comes back.
            assert_eq!(out.is_empty(), left == send(), "after {reads} reads");
        }
        // Stopping a leg still reaches the dialog.
        let halt = vec![Action::Key(Key::Esc), Action::Send("/goal clear".into())];
        assert_eq!(
            typed(halt, 0),
            ("\u{1b}".into(), vec![Action::Send("/goal clear".into())])
        );
    }

    #[test]
    fn a_stopped_prompt_is_not_typed_but_its_clear_is() {
        let out = RefCell::new(Vec::new());
        let write = |b: &[u8]| out.borrow_mut().extend_from_slice(b);
        let actions = ["/goal x", "/goal clear"].map(|t| Action::Send(t.into()));
        run_now(&write, &|| BOX.into(), &|t| t == "/goal x", actions.into());
        assert_eq!(out.into_inner(), b"/goal clear\r");
    }

    #[test]
    fn a_prompt_taller_than_the_screen_still_gets_its_enter() {
        let text = format!(
            "/goal {}and the very end of a long text (with proof.)",
            "word ".repeat(300)
        );
        let rule = "\u{2500}".repeat(20);
        let tall = format!(
            "  word word word\n  word and the very end of\n  a long text (with\n  proof.)\n{rule}\n  manual mode on"
        );
        assert!(input_box(&tall).is_none() && box_holds(&tall, &text));
        assert!(!box_holds(
            &tall,
            "/goal something else that is long enough to compare"
        ));
        // A dialog that quotes the prompt has its answers below it.
        let dialog = tall.replace(&rule, &format!("  \u{276f} 1. Yes\n{rule}"));
        assert!(!box_holds(&dialog, &text) && !box_holds(DIALOG, &text));
        assert!(!box_holds(&tall, "proof.)"), "too short to be sure");
        let out = RefCell::new(Vec::new());
        let screen = || {
            if out.borrow().is_empty() {
                BOX.to_string()
            } else {
                tall.clone()
            }
        };
        let write = |b: &[u8]| out.borrow_mut().extend_from_slice(b);
        let left = run_now(&write, &screen, &|_| false, vec![Action::Send(text)]);
        assert!(left.is_empty() && out.borrow().ends_with(b"proof.)\r"));
    }

    #[test]
    fn a_long_prompt_is_typed_in_pieces() {
        for (start, last) in [("/goal ", 206), ("", 200)] {
            let text = format!("{start}{}", "ñ".repeat(1000));
            assert_eq!(pieces(&text), [400, 400, last], "{start:?}");
        }
    }

    /// Characters of each write `type_line` makes for `text`.
    fn pieces(text: &str) -> Vec<usize> {
        let sizes = RefCell::new(Vec::new());
        let all = RefCell::new(Vec::new());
        super::type_line(
            &|b: &[u8]| {
                sizes
                    .borrow_mut()
                    .push(String::from_utf8_lossy(b).chars().count());
                all.borrow_mut().extend_from_slice(b);
            },
            text,
        );
        assert_eq!(all.into_inner(), text.as_bytes());
        sizes.into_inner()
    }

    #[test]
    fn a_line_cut_inside_a_character_is_read_whole_later() {
        let file = std::env::temp_dir().join(format!("relay-cut-{}", std::process::id()));
        let text = "uno\nmañana\n".as_bytes();
        let cut = 7; // Inside the "ñ".
        assert!(std::str::from_utf8(&text[..cut]).is_err());
        let (mut offset, mut pending) = (0, Vec::new());
        std::fs::write(&file, &text[..cut]).unwrap();
        assert_eq!(read_new_lines(&file, &mut offset, &mut pending), ["uno"]);
        std::fs::write(&file, text).unwrap();
        assert_eq!(read_new_lines(&file, &mut offset, &mut pending), ["mañana"]);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn tests_never_use_the_folder_of_the_running_relay() {
        let dir = runtime_dir();
        assert_ne!(
            Some(dir.clone()),
            dirs::runtime_dir().map(|d| d.join("relay"))
        );
        let other = std::thread::spawn(runtime_dir).join().unwrap();
        assert_ne!(dir, other, "two tests share a folder");
    }

    #[test]
    fn reads_the_input_box_and_sees_a_dialog_as_none() {
        let idle = "done\n\u{2500}\u{2500}\u{2500}\u{2500}\n\u{276f} /goal fix the\n  footer\n\u{2500}\u{2500}\u{2500}\u{2500}\n  mode";
        assert_eq!(input_box(idle).as_deref(), Some("/goal fix the footer"));
        let empty = "\u{2500}\u{2500}\u{2500}\n\u{276f}\n\u{2500}\u{2500}\u{2500}\n";
        assert_eq!(input_box(empty).as_deref(), Some(""));
        let dialog = "\u{2500}\u{2500}\u{2500}\n Bash command\n Do you want to proceed?\n \u{276f} 1. Yes\n esc to cancel";
        assert_eq!(input_box(dialog), None);
    }

    #[test]
    fn the_tailer_follows_the_terminal_to_a_new_conversation() {
        use super::{Incoming, Tail, spawn_tailer};
        use relay_core::transcript::TranscriptEvent;
        let dir = runtime_dir();
        let (inbox, transcript) = (dir.join("inbox-tail"), dir.join("new.jsonl"));
        let prompt =
            |t: &str| format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{t}\"}}}}\n");
        let old = prompt("before");
        std::fs::write(&transcript, old.clone() + &prompt("after")).unwrap();
        let moved = |parent: u32, id: &str| {
            let v = serde_json::json!({
                "id": id, "transcript": transcript, "length": old.len(), "parents": [parent],
            });
            format!("{}{v}\n", crate::hook::CONVERSATION_MARK)
        };
        // A nested Claude's hook comes first and must not be followed.
        std::fs::write(&inbox, moved(8, "nested") + &moved(7, "new")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tail = Tail {
            session_id: 1,
            uuid: "no-such-uuid".into(),
            inbox,
            pid: 7,
        };
        spawn_tailer(tail, tx, Default::default(), stop.clone());
        let next = || {
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .event
        };
        assert!(matches!(next(), Incoming::Conversation(id) if id == "new"));
        assert!(matches!(
            next(),
            Incoming::Transcript(TranscriptEvent::UserPrompt(p)) if p == "after"
        ));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Sent to the background, Claude goes on in a new transcript that starts
    /// with a copy of the old one.
    #[test]
    fn the_tailer_follows_a_conversation_continued_in_another() {
        use super::{Incoming, Tail, spawn_tailer};
        use relay_core::transcript::TranscriptEvent;
        let projects = runtime_dir().join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        let (old, new) = (projects.join("old.jsonl"), projects.join("new.jsonl"));
        let line = |second: u32, rest: &str| {
            format!("{{\"timestamp\":\"2026-12-29T12:41:{second:02}.000Z\",{rest}}}\n")
        };
        let prompt = |second: u32, t: &str| {
            let rest = format!("\"type\":\"user\",\"message\":{{\"content\":\"{t}\"}}");
            line(second, &rest)
        };
        std::fs::write(&old, "").unwrap();
        let mark = serde_json::json!({
            "id": "old", "transcript": old, "length": 0, "parents": [7],
        });
        let mark = format!("{}{mark}\n", crate::hook::CONVERSATION_MARK);
        std::fs::write(projects.join("inbox"), mark).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tail = Tail {
            session_id: 1,
            uuid: "no-such-uuid".into(),
            inbox: projects.join("inbox"),
            pid: 7,
        };
        spawn_tailer(tail, tx, Default::default(), stop.clone());
        std::thread::sleep(super::POLL * 3);
        let turn_end = line(9, r#""type":"system","subtype":"stop_hook_summary""#);
        std::fs::write(&new, prompt(1, "copied") + &prompt(6, "after") + &turn_end).unwrap();
        let moved = line(5, r#""type":"continued-in","continuedInSessionId":"new""#);
        std::fs::write(&old, prompt(1, "copied") + &moved).unwrap();
        let next = || {
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .event
        };
        let is_prompt = |event: Incoming, text: &str| matches!(event, Incoming::Transcript(TranscriptEvent::UserPrompt(p)) if p == text);
        assert!(matches!(next(), Incoming::Conversation(id) if id == "old"));
        assert!(is_prompt(next(), "copied"));
        assert!(matches!(next(), Incoming::Conversation(id) if id == "new"));
        assert!(is_prompt(next(), "after"), "the copy is not replayed");
        assert!(matches!(
            next(),
            Incoming::Transcript(TranscriptEvent::TurnEnd)
        ));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
