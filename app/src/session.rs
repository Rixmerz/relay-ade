//! Glue between a live terminal and the goal engine: a transcript tailer thread
//! and an action runner that types into the PTY.

use crate::term::PtyWriter;
use relay_core::engine::{Action, Key};
use relay_core::transcript::{TranscriptEvent, parse_line};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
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
    /// A milestone gate finished on its worker thread.
    Gate {
        milestone: i64,
        code: Option<i32>,
        via_hk_verify: bool,
        check: String,
        output: String,
    },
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
fn read_new_lines(path: &PathBuf, offset: &mut u64, pending: &mut String) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    if f.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut buf = String::new();
    let Ok(n) = f.read_to_string(&mut buf) else {
        return Vec::new();
    };
    *offset += n as u64;
    pending.push_str(&buf);
    let complete = pending.rfind('\n').map(|i| i + 1).unwrap_or(0);
    pending
        .drain(..complete)
        .collect::<String>()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Finds `~/.claude/projects/<any>/<uuid>.jsonl`. Claude mangles the cwd into
/// the folder name; searching avoids depending on that mangling.
pub fn find_transcript(uuid: &str) -> Option<PathBuf> {
    let root = dirs::home_dir()?.join(".claude/projects");
    let name = format!("{uuid}.jsonl");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|d| d.path().join(&name))
        .find(|p| p.is_file())
}

/// Tails the session transcript from its current end (history is ignored, so a
/// resumed session does not replay old goals) and forwards parsed events.
pub fn spawn_tailer(
    session_id: i64,
    uuid: String,
    inbox: PathBuf,
    tx: Sender<SessionEvent>,
    ctx: eframe::egui::Context,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut offset: u64 = find_transcript(&uuid)
            .and_then(|p| p.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let mut path: Option<PathBuf> = None;
        let mut pending = String::new();
        let (mut inbox_offset, mut inbox_pending) = (0u64, String::new());
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(POLL);
            let mut events: Vec<Incoming> =
                read_new_lines(&inbox, &mut inbox_offset, &mut inbox_pending)
                    .into_iter()
                    .map(|l| match l.strip_prefix(crate::hook::NEEDS_MARK) {
                        Some(msg) => Incoming::NeedsYou(msg.to_string()),
                        None => Incoming::Stacked(l),
                    })
                    .collect();
            if path.is_none() {
                path = find_transcript(&uuid);
            }
            if let Some(p) = &path {
                for line in read_new_lines(p, &mut offset, &mut pending) {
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
    Actions(Vec<Action>),
    /// Empty Claude's input box.
    Clear,
    Raw(Vec<u8>),
}

/// Writes to one terminal strictly in order on its own thread. Separate
/// threads per write let a Ctrl+U land inside a `/goal` being typed (between
/// its text and its Enter), wiping it and leaving the leg running forever.
pub struct InputQueue(std::sync::mpsc::Sender<Job>);

impl InputQueue {
    /// `screen` reads the terminal's visible text, to see Claude's input box.
    pub fn new(writer: PtyWriter, screen: impl Fn() -> String + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        // Ends when the queue (its session) is dropped.
        thread::spawn(move || {
            for job in rx {
                match job {
                    Job::Actions(actions) => run_now(&writer, &screen, actions),
                    // The text Claude put back is the prompt just queued: clear at once.
                    Job::Clear => clear_box(&writer, &screen, false),
                    Job::Raw(bytes) => writer.write(&bytes),
                }
            }
        });
        Self(tx)
    }

    pub fn actions(&self, actions: Vec<Action>) {
        if !actions.is_empty() {
            let _ = self.0.send(Job::Actions(actions));
        }
    }

    pub fn clear(&self) {
        let _ = self.0.send(Job::Clear);
    }

    pub fn raw(&self, bytes: &[u8]) {
        let _ = self.0.send(Job::Raw(bytes.to_vec()));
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
fn clear_box(writer: &PtyWriter, screen: &impl Fn() -> String, draft_wait: bool) {
    let has_text = || input_box(&screen()).is_some_and(|t| !t.is_empty());
    let start = std::time::Instant::now();
    while draft_wait && has_text() && start.elapsed() < DRAFT_WAIT {
        thread::sleep(DRAFT_POLL);
    }
    for _ in 0..CLEAR_MAX {
        if input_box(&screen()).is_none_or(|t| t.is_empty()) {
            return;
        }
        writer.write(&[CLEAR_LINE]);
        thread::sleep(CLEAR_GAP);
    }
}

fn run_now(writer: &PtyWriter, screen: &impl Fn() -> String, actions: Vec<Action>) {
    for a in actions {
        // Leftover text in the input box would be glued to the prompt:
        // "y e/goal ..." no longer starts with `/`, so the hook stacks it and
        // the leg never runs. Claude Code keeps cleared text for Ctrl+Y.
        if matches!(a, Action::Send(_)) {
            clear_box(writer, screen, true);
        }
        match a {
            Action::Send(text) if text.contains('\n') => {
                // Bracketed paste keeps newlines from submitting early.
                writer.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
                thread::sleep(ENTER_DELAY);
                writer.write(b"\r");
            }
            Action::Send(text) => {
                writer.write(text.as_bytes());
                thread::sleep(ENTER_DELAY);
                writer.write(b"\r");
            }
            Action::Key(Key::CtrlB) => writer.write(&[0x02]),
            Action::Key(Key::Esc) => writer.write(&[0x1b]),
            Action::WaitMs(ms) => thread::sleep(Duration::from_millis(ms)),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::{input_box, runtime_dir};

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
}
